//! The OTA state machine. `lib.rs` describes how it fits into the update flow.

use firmware_image::{Component, DFU_HEADER_LEN, Sha256, dfu_header};
use odyssey_protocol::ota::{Code, Crc32, Image, MAX_FRAME, Request, Status, nrf_dfu};

mod nrf_dfu_transfer;
use nrf_dfu_transfer::NrfDfuTransfer;

/// Flash word size. Every write starts on, and (except for an image's tail) covers whole words.
const WRITE_ALIGNMENT: usize = 4;
/// Stack buffer for reading an image back to verify its CRC-32.
const VERIFY_CHUNK: usize = 64;
/// Smallest image the receiver accepts: the stack pointer and reset vector the validity check
/// reads.
const MIN_IMAGE_SIZE: u32 = 8;
/// Largest data payload (`MAX_FRAME` minus opcode and offset) rounded up to a whole flash word.
const MAX_WRITE: usize = (MAX_FRAME - 5).next_multiple_of(WRITE_ALIGNMENT);

/// Data payload copied here so the backend sees a word-aligned buffer, since a frame sits at an
/// arbitrary offset inside the packet it arrived in.
#[repr(align(4))]
struct AlignedWrite<const N: usize>([u8; N]);

/// Flash slot operations used by the receiver. One implementation per board owns the flash
/// layout and is the only code that touches boot metadata.
pub trait Slots {
    /// Usable image capacity after backend reservations.
    fn capacity(&self, image: Image) -> u32;
    /// Whether a transfer of `image` may start. A backend refuses with [`Code::Starting`] while
    /// the flash it would overwrite still backs a pending revert.
    fn begin_allowed(&mut self, _image: Image) -> Result<(), Code> {
        Ok(())
    }
    /// Writes bytes at aligned image offset. `offset` and `data.len()` are multiples of 4 and
    /// `data` is word aligned; an image's last write is padded with `0xff`. A write at offset 0
    /// starts a new image, so the backend erases what it needs there.
    fn write(
        &mut self,
        image: Image,
        offset: u32,
        data: &[u8],
    ) -> impl core::future::Future<Output = Result<(), Code>>;
    /// Reads actual image bytes for checksum verification.
    fn read(
        &mut self,
        image: Image,
        offset: u32,
        data: &mut [u8],
    ) -> impl core::future::Future<Output = Result<(), Code>>;
    /// Component id recorded in image metadata for this board and image.
    fn component(&self, image: Image) -> Component;
    /// Writes the integrity header the slot verifier checks at boot. Runs on `Commit`, after the
    /// image passed the CRC-32 and validity checks and before the activation metadata is written.
    /// Single-slot backends may ignore it.
    fn write_header(
        &mut self,
        _image: Image,
        _header: &[u8; DFU_HEADER_LEN],
    ) -> impl core::future::Future<Output = Result<(), Code>> {
        async { Ok(()) }
    }
    /// Checks image vectors and target-specific constraints. Runs after the CRC-32 matched.
    fn valid(
        &mut self,
        image: Image,
        size: u32,
    ) -> impl core::future::Future<Output = Result<(), Code>>;
    /// Writes durable activation metadata so the bootloader runs the staged images on the next
    /// reset. An `Ok` return commits the update.
    fn commit(&mut self, staged: Staged) -> impl core::future::Future<Output = Result<(), Code>>;
}

/// Sizes from `Begin` of the images staged for a commit. `None` means that image was not staged.
/// The net core and the bootloader share one staging area, so at most one of them is `Some`.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Staged {
    pub app: Option<u32>,
    pub netcore: Option<u32>,
    pub bootloader: Option<u32>,
}

/// What the transport does after sending the status reply.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Action {
    Continue,
    /// An update was committed. Reset the device after the reply is out, so the host sees the
    /// acknowledgement.
    Reset,
}

#[derive(Clone, Copy, Debug)]
struct Transfer {
    image: Image,
    size: u32,
    checksum: u32,
    offset: u32,
}

/// Stages images and activates them only after explicit commit.
///
/// One receiver serves one session. The transport must feed it one frame at a time and call
/// [`Receiver::abort`] when the link drops.
#[derive(Clone, Copy, Debug)]
pub struct Receiver {
    error: Code,
    transfer: Option<Transfer>,
    dfu: NrfDfuTransfer,
    staged: Staged,
    /// SHA-256 of each staged image as read back from flash, indexed by `Image as usize`.
    digests: [[u8; 32]; 3],
}

impl Default for Receiver {
    fn default() -> Self {
        Self::new()
    }
}

impl Receiver {
    /// Creates an empty transfer session.
    pub const fn new() -> Self {
        Self {
            error: Code::Ok,
            dfu: NrfDfuTransfer::new(),
            transfer: None,
            staged: Staged {
                app: None,
                netcore: None,
                bootloader: None,
            },
            digests: [[0; 32]; 3],
        }
    }

    /// Processes one exact OTA frame.
    pub async fn handle(&mut self, slots: &mut impl Slots, frame: &[u8]) -> Result<Action, Code> {
        let request = match Request::decode(frame) {
            Ok(request) => request,
            Err(error) => return self.fail(error),
        };
        let result = match request {
            Request::Query => {
                self.error = Code::Ok;
                return Ok(Action::Continue);
            }
            Request::Begin { image, size, crc32 } => {
                // The slot must hold the size rounded up to a flash word, which is what gets written.
                let Some(write_size) = size.checked_add(3).map(|value| value & !3) else {
                    return self.fail(Code::Size);
                };
                let mut capacity = slots.capacity(image);
                if image == Image::Application {
                    capacity = capacity.saturating_sub(4);
                }
                if self.transfer.is_some() || self.dfu.open() {
                    Err(Code::Busy)
                } else if let Err(code) = slots.begin_allowed(image) {
                    Err(code)
                } else if size < MIN_IMAGE_SIZE || write_size > capacity {
                    Err(Code::Size)
                } else if self.staged_size(image).is_some() || self.staging_area_taken(image) {
                    Err(Code::Busy)
                } else {
                    self.dfu = NrfDfuTransfer::new();
                    self.transfer = Some(Transfer {
                        image,
                        size,
                        checksum: crc32,
                        offset: 0,
                    });
                    Ok(Action::Continue)
                }
            }
            Request::Data { .. } if self.dfu.started() => Err(Code::State),
            Request::Data { offset, data } => self.data(slots, offset, data).await,
            Request::Commit => self.commit(slots).await,
            Request::Confirm => Err(Code::State),
            Request::Abort => {
                self.abort();
                self.error = Code::Ok;
                Ok(Action::Continue)
            }
        };
        match result {
            Ok(action) => {
                self.error = Code::Ok;
                Ok(action)
            }
            Err(error) => self.fail(error),
        }
    }

    /// Reports receiver and device state.
    pub fn status(&self, app_slot: u8, supported: u8) -> Status {
        Status {
            error: self.error,
            app_slot,
            supported,
            staged: self.staged_mask(),
            receiving: self.transfer.map(|transfer| transfer.image),
            offset: self.transfer.map_or(0, |transfer| transfer.offset),
        }
    }

    /// Drops in-memory partial and staged state without changing boot metadata.
    pub fn abort(&mut self) {
        self.transfer = None;
        self.dfu = NrfDfuTransfer::new();
        self.staged = Staged::default();
    }

    async fn data(
        &mut self,
        slots: &mut impl Slots,
        offset: u32,
        data: &[u8],
    ) -> Result<Action, Code> {
        let Some(mut transfer) = self.transfer else {
            return Err(Code::State);
        };
        if offset != transfer.offset {
            return Err(Code::Offset);
        }
        if !(offset as usize).is_multiple_of(WRITE_ALIGNMENT) {
            return Err(Code::Alignment);
        }
        let length = u32::try_from(data.len()).map_err(|_| Code::Size)?;
        let end = offset.checked_add(length).ok_or(Code::Size)?;
        if end > transfer.size {
            return Err(Code::Size);
        }
        if end < transfer.size && !data.len().is_multiple_of(WRITE_ALIGNMENT) {
            return Err(Code::Alignment);
        }

        let mut padded = AlignedWrite([0xff; MAX_WRITE]);
        let write_len = (data.len() + 3) & !3;
        if write_len > padded.0.len() {
            return Err(Code::Size);
        }
        padded.0[..data.len()].copy_from_slice(data);
        if slots
            .write(transfer.image, offset, &padded.0[..write_len])
            .await
            .is_err()
        {
            self.abort();
            return Err(Code::Flash);
        }
        transfer.offset = end;
        self.transfer = Some(transfer);
        if end != transfer.size {
            return Ok(Action::Continue);
        }

        let mut crc = Crc32::new();
        let mut hash = Sha256::new();
        let mut read_offset = 0;
        let mut bytes = [0; VERIFY_CHUNK];
        while read_offset < transfer.size {
            let count = (transfer.size - read_offset).min(VERIFY_CHUNK as u32) as usize;
            if slots
                .read(transfer.image, read_offset, &mut bytes[..count])
                .await
                .is_err()
            {
                self.abort();
                return Err(Code::Flash);
            }
            crc.update(&bytes[..count]);
            hash.update(&bytes[..count]);
            read_offset += count as u32;
        }
        if crc.finish() != transfer.checksum {
            self.abort();
            return Err(Code::Checksum);
        }
        if (transfer.image == Image::Application
            && (transfer.size % 8 != 4 || !data.ends_with(b"OTA5")))
            || slots.valid(transfer.image, transfer.size).await.is_err()
        {
            self.abort();
            return Err(Code::Image);
        }
        self.digests[transfer.image as usize] = hash.finalize();
        self.transfer = None;
        let slot = match transfer.image {
            Image::Application => &mut self.staged.app,
            Image::NetCore => &mut self.staged.netcore,
            Image::Bootloader => &mut self.staged.bootloader,
        };
        *slot = Some(transfer.size);
        Ok(Action::Continue)
    }

    async fn commit(&mut self, slots: &mut impl Slots) -> Result<Action, Code> {
        if self.transfer.is_some() || self.dfu.open() {
            return Err(Code::Busy);
        }
        if self.staged_mask() == 0 {
            return Err(Code::State);
        }
        if let Some(size) = self.staged.app {
            // Keep the tag outside the verified image and persist it before activation.
            let offset = size;
            let tag = crate::TRIAL_TAG.to_le_bytes();
            let word = AlignedWrite(tag);
            let mut readback = AlignedWrite([0; 4]);
            if slots
                .write(Image::Application, offset, &word.0)
                .await
                .is_err()
                || slots
                    .read(Image::Application, offset, &mut readback.0)
                    .await
                    .is_err()
                || readback.0 != tag
            {
                self.abort();
                return Err(Code::Flash);
            }
        }
        if let Err(error) = self.write_headers(slots).await {
            self.abort();
            return Err(error);
        }
        if slots.commit(self.staged).await.is_err() {
            self.abort();
            return Err(Code::Flash);
        }
        self.staged = Staged::default();
        Ok(Action::Reset)
    }

    /// Writes each staged image's integrity header: the board's component, the size from `Begin`
    /// and the SHA-256 taken over the flash read-back that passed the CRC-32 check.
    async fn write_headers(&self, slots: &mut impl Slots) -> Result<(), Code> {
        for image in [Image::Application, Image::NetCore, Image::Bootloader] {
            let Some(size) = self.staged_size(image) else {
                continue;
            };
            let header = dfu_header(slots.component(image), size, &self.digests[image as usize]);
            slots.write_header(image, &header).await?;
        }
        Ok(())
    }

    fn staged_size(&self, image: Image) -> Option<u32> {
        match image {
            Image::Application => self.staged.app,
            Image::NetCore => self.staged.netcore,
            Image::Bootloader => self.staged.bootloader,
        }
    }

    fn staged_mask(&self) -> u8 {
        [Image::Application, Image::NetCore, Image::Bootloader]
            .into_iter()
            .filter(|image| self.staged_size(*image).is_some())
            .fold(0, |mask, image| mask | image.bit())
    }

    /// The net core and the bootloader stage into the same flash area.
    fn staging_area_taken(&self, image: Image) -> bool {
        match image {
            Image::Application => false,
            Image::NetCore => self.staged.bootloader.is_some(),
            Image::Bootloader => self.staged.netcore.is_some(),
        }
    }

    fn fail<T>(&mut self, error: Code) -> Result<T, Code> {
        self.error = error;
        Err(error)
    }
}

#[cfg(test)]
mod tests;
