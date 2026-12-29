//! USB DFU requests the update code needs on top of `dfu_nusb`: opening an interface from a
//! clean state, detach, and a download that tolerates the reset during manifestation.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use dfu_core::DfuProtocol;
use dfu_core::asynchronous::{DfuAsync, DfuAsyncIo};
use dfu_core::functional_descriptor::FunctionalDescriptor;
use firmware_image::{Component, dfu_header};
use futures::io::{AsyncRead, AsyncReadExt as _, Cursor};
use nusb::transfer::TransferError;
use sha2::{Digest as _, Sha256};

use super::DfuError;

const CLASS_INTERFACE_OUT: u8 = 0x21;
const DFU_DNLOAD: u8 = 1;
const DFU_DETACH: u8 = 0;
const DFU_CLRSTATUS: u8 = 4;
const DFU_GETSTATE: u8 = 5;
const DFU_ABORT: u8 = 6;

// `DfuNusb::open` holds descriptor iterators across awaits, so its future is not `Send`.
// Drive it to completion on a blocking thread instead.
pub(super) async fn open_dfu(
    device: nusb::Device,
    interface: nusb::Interface,
    alt: u8,
) -> Result<dfu_nusb::DfuNusb, dfu_nusb::Error> {
    let runtime = tokio::runtime::Handle::current();
    tokio::task::spawn_blocking(move || {
        runtime.block_on(dfu_nusb::DfuNusb::open(device, interface, alt))
    })
    .await
    .map_err(std::io::Error::other)?
}

/// What came of asking an application to restart in its bootloader.
pub(super) enum Detach {
    Acknowledged,
    /// The transfer broke off the way it also does when a device restarts at once. Only the
    /// bootloader turning up shows that it did.
    Interrupted(dfu_nusb::Error),
}

/// Asks the application that serves `interface` to restart in its bootloader.
pub(super) async fn detach(
    device: nusb::Device,
    interface: nusb::Interface,
) -> Result<Detach, dfu_nusb::Error> {
    // The alt setting does not matter for detach.
    let dfu = open_dfu(device, interface, 0).await?;
    let will_detach = dfu.functional_descriptor().will_detach;
    // `DfuAsync` holds a non-`Sync` progress callback, so borrowing it across an await is not
    // `Send`.
    match dfu
        .write_control(CLASS_INTERFACE_OUT, DFU_DETACH, 1000, &[])
        .await
    {
        Ok(_) => {
            if !will_detach {
                // Host-reset devices acknowledge DETACH before the USB reset starts DFU.
                let _ = dfu.usb_reset().await;
            }
            Ok(Detach::Acknowledged)
        }
        Err(
            error @ dfu_nusb::Error::Transfer(
                TransferError::Stall | TransferError::Fault | TransferError::Disconnected,
            ),
        ) if will_detach => Ok(Detach::Interrupted(error)),
        Err(error) => Err(error),
    }
}

/// A DFU interface with no unfinished download. [`download`] needs one, because a device refuses
/// a new download until the interrupted one before it is aborted.
#[derive(Debug)]
pub(super) struct ReadyDfu<IO>(IO);

/// Opens a device in its bootloader for a download, clearing one that was interrupted.
pub(super) async fn open(
    device: nusb::Device,
    interface: nusb::Interface,
    alt: u8,
) -> Result<ReadyDfu<dfu_nusb::DfuNusb>, dfu_nusb::Error> {
    let dfu = open_dfu(device, interface.clone(), alt).await?;
    if clear_unfinished_download(&dfu).await? {
        // Older bootloaders go back to the application on both ABORT and CLRSTATUS.
        interface.set_alt_setting(alt).await?;
    }
    Ok(ReadyDfu(dfu))
}

/// Returns the device to dfuIDLE if a download was interrupted or failed. True when it had to.
async fn clear_unfinished_download<IO>(dfu: &IO) -> Result<bool, dfu_nusb::Error>
where
    IO: DfuAsyncIo<Read = usize, Write = usize, Reset = (), Error = dfu_nusb::Error>,
{
    let mut state = [0];
    let got = dfu.read_control(0xa1, DFU_GETSTATE, 0, &mut state).await?;
    if got != state.len() {
        return Err(dfu_core::Error::ResponseTooShort { got, expected: 1 }.into());
    }
    let request = match dfu_core::State::from(state[0]) {
        dfu_core::State::DfuDnloadSync | dfu_core::State::DfuDnloadIdle => DFU_ABORT,
        dfu_core::State::DfuError => DFU_CLRSTATUS,
        _ => return Ok(false),
    };
    dfu.write_control(CLASS_INTERFACE_OUT, request, 0, &[])
        .await?;
    Ok(true)
}

struct ManifestationIo<'a, IO> {
    inner: IO,
    end_accepted: &'a AtomicBool,
}

impl<IO> DfuAsyncIo for ManifestationIo<'_, IO>
where
    IO: DfuAsyncIo<Read = usize, Write = usize, Reset = (), Error = dfu_nusb::Error> + Send + Sync,
{
    type Read = usize;
    type Write = usize;
    type Reset = ();
    type Error = dfu_nusb::Error;
    type MemoryLayout = IO::MemoryLayout;

    async fn read_control(
        &self,
        request_type: u8,
        request: u8,
        value: u16,
        buffer: &mut [u8],
    ) -> Result<usize, Self::Error> {
        self.inner
            .read_control(request_type, request, value, buffer)
            .await
    }

    async fn write_control(
        &self,
        request_type: u8,
        request: u8,
        value: u16,
        buffer: &[u8],
    ) -> Result<usize, Self::Error> {
        let written = self
            .inner
            .write_control(request_type, request, value, buffer)
            .await?;
        if request_type == CLASS_INTERFACE_OUT && request == DFU_DNLOAD && buffer.is_empty() {
            self.end_accepted.store(true, Ordering::Relaxed);
        }
        Ok(written)
    }

    async fn usb_reset(self) -> Result<(), Self::Error> {
        self.inner.usb_reset().await
    }

    async fn sleep(&self, duration: Duration) {
        self.inner.sleep(duration).await;
    }

    fn protocol(&self) -> &DfuProtocol<Self::MemoryLayout> {
        self.inner.protocol()
    }

    fn functional_descriptor(&self) -> &FunctionalDescriptor {
        self.inner.functional_descriptor()
    }
}

// Reader progress reaches 100% before the final data block is acknowledged, so it cannot
// mark the end of the download. Only after the zero-length DNLOAD is acknowledged does a
// transfer error count as the device resetting during manifestation.
async fn download<IO, R>(
    ReadyDfu(io): ReadyDfu<IO>,
    reader: R,
    length: u32,
) -> Result<(), dfu_nusb::Error>
where
    IO: DfuAsyncIo<Read = usize, Write = usize, Reset = (), Error = dfu_nusb::Error> + Send + Sync,
    IO::MemoryLayout: Send + Sync,
    R: AsyncRead + Unpin,
{
    let end_accepted = AtomicBool::new(false);
    let descriptor = *io.functional_descriptor();
    let result = DfuAsync::new(ManifestationIo {
        inner: io,
        end_accepted: &end_accepted,
    })
    .download(reader, length)
    .await
    .map(drop);
    match result {
        Ok(()) => {}
        Err(dfu_nusb::Error::Transfer(
            TransferError::Cancelled
            | TransferError::Stall
            | TransferError::Fault
            | TransferError::Disconnected,
        )) if end_accepted.load(Ordering::Relaxed)
            && descriptor.will_detach
            && !descriptor.manifestation_tolerant =>
        {
            tracing::info!(
                "Device reset during DFU manifestation; image still requires verification"
            );
        }
        Err(error) => return Err(error),
    }
    tracing::info!("DFU transfer finished; awaiting device verification");
    Ok(())
}

/// Reader that logs download progress every 10% and reports each read to `callback`.
struct ProgressReader<R, F> {
    inner: R,
    total_size: usize,
    bytes_read: usize,
    last_logged_percent: usize,
    callback: F,
}

impl<R, F> ProgressReader<R, F> {
    fn new(inner: R, total_size: usize, callback: F) -> Self {
        Self {
            inner,
            total_size,
            bytes_read: 0,
            last_logged_percent: 0,
            callback,
        }
    }
}

impl<R: AsyncRead + Unpin, F: FnMut(usize, usize) + Unpin> AsyncRead for ProgressReader<R, F> {
    fn poll_read(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &mut [u8],
    ) -> std::task::Poll<std::io::Result<usize>> {
        let inner = std::pin::Pin::new(&mut self.inner);
        match inner.poll_read(cx, buf) {
            std::task::Poll::Ready(Ok(n)) => {
                self.bytes_read += n;
                let percent = (self.bytes_read * 100)
                    .checked_div(self.total_size)
                    .unwrap_or(100);

                let bytes_read = self.bytes_read;
                let total_size = self.total_size;

                if percent >= self.last_logged_percent + 10 || percent == 100 {
                    tracing::info!(
                        "DFU progress: {}/{} bytes ({}%)",
                        bytes_read,
                        total_size,
                        percent
                    );
                    self.last_logged_percent = (percent / 10) * 10;
                }

                (self.callback)(bytes_read, total_size);

                std::task::Poll::Ready(Ok(n))
            }
            other => other,
        }
    }
}

/// Writes `image`, behind an integrity header for `component` if the bootloader expects one.
///
/// `progress` gets the written and total bytes of the image, without the header.
pub(super) async fn download_image<IO>(
    dfu: ReadyDfu<IO>,
    component: Option<Component>,
    image: &[u8],
    progress: impl FnMut(usize, usize) + Unpin,
) -> Result<(), DfuError>
where
    IO: DfuAsyncIo<Read = usize, Write = usize, Reset = (), Error = dfu_nusb::Error> + Send + Sync,
    IO::MemoryLayout: Send + Sync,
{
    let too_large = |_overflow| DfuError::DfuImageTooLarge;
    let size = u32::try_from(image.len()).map_err(too_large)?;
    let header = component.map_or_default(|component| {
        dfu_header(component, size, &Sha256::digest(image).into()).to_vec()
    });
    let length = u32::try_from(header.len() + image.len()).map_err(too_large)?;
    let image = ProgressReader::new(Cursor::new(image), image.len(), progress);
    download(dfu, Cursor::new(header).chain(image), length).await?;
    Ok(())
}

#[cfg(test)]
mod tests;
