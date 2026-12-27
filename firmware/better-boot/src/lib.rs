//! Boot state for single-slot applications and Embassy direct-XIP images.

#![no_std]
#![cfg_attr(
    feature = "direct-xip",
    expect(
        unsafe_code,
        reason = "Boot state lives in memory-mapped flash, which requires volatile pointer access."
    )
)]

#[cfg(feature = "direct-xip")]
use core::ptr;

#[cfg(any(feature = "direct-xip", test))]
use embedded_storage::nor_flash::NorFlash;

#[cfg(feature = "direct-xip")]
mod journal;
#[cfg(feature = "direct-xip")]
pub use embassy_boot::DirectXipError;

pub mod single_slot;

#[cfg(any(feature = "direct-xip", test))]
mod netcore_version;
#[cfg(any(feature = "direct-xip", test))]
pub use netcore_version::{
    LEN as NETCORE_VERSION_LEN, NetcoreVersionRecord, OFFSET as NETCORE_VERSION_OFFSET,
    store_netcore_version,
};

/// Value of [`BootState::magic`] once the state has been written. Specific to
/// this crate, since embassy-boot has no equivalent.
pub const STATE_MAGIC: u32 = 0xB007_10AD;
/// Partition magic word for a normal boot. Same value as embassy-boot.
pub const BOOT_MAGIC: u32 = 0xD0D0_D0D0;
/// Partition magic word that requests DFU mode. Same value as embassy-boot's
/// swap magic.
pub const SWAP_MAGIC: u32 = 0xF0F0_F0F0;

/// The net core install record in the stage2 state page, right after the partition magic word and
/// the [`BootState`]: which net core image the bootloader still has to install.
pub mod netcore_install {
    /// First word of a record.
    pub const TAG: u32 = 0x4E45_5444; // "NETD"

    // Offsets in the state page. Every field is a 32-bit little-endian word.
    pub const TAG_OFFSET: usize = 12;
    /// Address of the image in application core flash.
    pub const ADDRESS_OFFSET: usize = 16;
    /// Size of the image in bytes.
    pub const SIZE_OFFSET: usize = 20;
    /// How often the bootloader has started to install the image. Erased before the first time.
    pub const ATTEMPTS_OFFSET: usize = 24;
}

#[cfg(any(feature = "direct-xip", test))]
#[repr(align(4))]
struct AlignedMagic([u8; 4]);

/// Boot state stored in flash right after the 4-byte partition magic word.
#[repr(C)]
#[derive(Clone, Copy, Debug, bytemuck::Pod, bytemuck::Zeroable)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct BootState {
    /// [`STATE_MAGIC`] if the state was written by this crate. Anything else
    /// means erased or corrupt flash.
    pub magic: u32,
    /// Active slot (0 = Bank A, 1 = Bank B).
    pub active_slot: u8,
    /// Slot to boot next, if different from the active slot.
    pub pending_slot: u8,
    /// Incremented by the bootloader each time it boots the pending slot.
    pub boot_counter: u8,
    /// Unused, always written as 0.
    pub reserved: u8,
}

const _: () = assert!(size_of::<u32>() + size_of::<BootState>() == netcore_install::TAG_OFFSET);

impl BootState {
    /// Both slots on Bank A, boot counter at zero.
    pub fn new() -> Self {
        Self {
            magic: STATE_MAGIC,
            active_slot: 0,
            pending_slot: 0,
            boot_counter: 0,
            reserved: 0,
        }
    }

    /// True if the magic matches [`STATE_MAGIC`] and both bank slots are 0 or 1.
    /// A matching magic alone does not make corrupted slot bytes safe to boot.
    pub fn is_valid(&self) -> bool {
        self.magic == STATE_MAGIC && self.active_slot <= 1 && self.pending_slot <= 1
    }

    /// The eight bytes written to flash after the partition magic word, in field order.
    pub fn as_bytes(&self) -> &[u8] {
        bytemuck::bytes_of(self)
    }
}

impl Default for BootState {
    fn default() -> Self {
        Self::new()
    }
}
/// Validates initial stack pointer and Thumb reset vector against one app bank.
///
/// The stack pointer must lie in the nRF5340 application core RAM (`0x2000_0000` to `0x2008_0000`,
/// 512 KiB) and be 8-byte aligned as the Arm procedure call standard requires. The reset vector
/// needs the Thumb bit and must point into `bank`.
pub fn valid_vectors(bank: core::ops::Range<usize>, sp: u32, reset: u32) -> bool {
    (0x2000_0000..=0x2008_0000).contains(&sp)
        && sp.is_multiple_of(8)
        && reset & 1 == 1
        && bank.contains(&((reset & !1) as usize))
}

#[cfg(feature = "direct-xip")]
/// Reads and writes the boot state partition at `state_addr`: a 4-byte magic
/// word ([`BOOT_MAGIC`] or [`SWAP_MAGIC`]) followed by a [`BootState`].
#[derive(Debug)]
pub struct BootStateManager {
    state_addr: u32,
    journal_addr: u32,
}

#[cfg(feature = "direct-xip")]
impl BootStateManager {
    /// `state_addr` must be aligned and identify the start of readable,
    /// memory-mapped flash containing the magic word and [`BootState`].
    pub const fn new(state_addr: u32, journal_addr: u32) -> Self {
        Self {
            state_addr,
            journal_addr,
        }
    }

    /// Reads the state stored after the magic word, or [`BootState::new`] if
    /// its magic or bank slots are invalid.
    pub fn read(&self) -> BootState {
        let state_ptr = (self.state_addr as usize + size_of::<u32>()) as *const BootState;
        // SAFETY: Constructor contract guarantees memory-mapped flash. Adding
        // the 4-byte magic offset preserves BootState alignment. Integer fields
        // accept every bit pattern read from flash.
        let state = unsafe { ptr::read_volatile(state_ptr) };

        if state.is_valid() {
            state
        } else {
            BootState::new()
        }
    }

    /// Reads the magic word at the start of the state partition.
    pub fn read_magic(&self) -> u32 {
        // SAFETY: Constructor guarantees an aligned, readable flash address.
        unsafe { ptr::read_volatile(self.state_addr as *const u32) }
    }

    /// Erases the flash page holding the state, then writes [`BOOT_MAGIC`] and
    /// `state`. `page_size` must be a power of two.
    ///
    /// # Errors
    ///
    /// Returns the flash driver's error if the erase or a write fails.
    pub fn write_boot_state<F: NorFlash>(
        &self,
        flash: &mut F,
        state: &BootState,
        page_size: u32,
    ) -> Result<(), F::Error> {
        self.write_page(flash, BOOT_MAGIC, state, page_size)
    }

    /// Like [`Self::write_boot_state`], but writes [`SWAP_MAGIC`] so the next
    /// boot enters DFU mode.
    ///
    /// # Errors
    ///
    /// Returns the flash driver's error if the erase or a write fails.
    pub fn request_dfu<F: NorFlash>(
        &self,
        flash: &mut F,
        state: &BootState,
        page_size: u32,
    ) -> Result<(), F::Error> {
        self.write_page(flash, SWAP_MAGIC, state, page_size)
    }

    fn write_page<F: NorFlash>(
        &self,
        flash: &mut F,
        magic: u32,
        state: &BootState,
        page_size: u32,
    ) -> Result<(), F::Error> {
        let base = self.state_addr;
        let page_start = base & !(page_size - 1);
        let page_end = page_start + page_size;

        let version = NetcoreVersionRecord::load(flash, base)?;
        flash.erase(page_start, page_end)?;
        flash.write(base, &magic.to_le_bytes())?;

        let bytes = state.as_bytes();
        let dst = base + size_of::<u32>() as u32;
        flash.write(dst, bytes)?;
        version.restore(flash, base)?;

        Ok(())
    }

    /// True if the partition magic word is [`SWAP_MAGIC`].
    pub fn is_dfu_requested(&self) -> bool {
        self.read_magic() == SWAP_MAGIC
    }
}

/// Writes app and network-core update commands into the shared boot-state page.
///
/// `pending_slot` is `Some` only when an application image was staged. Network
/// core commands remain in the metadata page; application trials use the
/// separate Embassy journal.
///
/// Page layout after the call (little endian):
///
/// | Offset | Content |
/// |--------|---------|
/// | 0      | [`BOOT_MAGIC`], written last |
/// | 4      | [`BootState`], 8 bytes |
/// | 12     | NETD record, only if `netcore` is `Some`: tag `"NETD"`, image address, image size, and an attempts word left erased for the bootloader to count with |
///
/// `netcore` is `(address, size)` of the staged net core image.
///
/// # Errors
///
/// Returns the flash driver's error if the erase or a write fails. The page is then
/// left partially written.
#[cfg(feature = "direct-xip")]
pub fn write_ota_state<F: NorFlash>(
    state_addr: u32,
    journal_addr: u32,
    flash: &mut F,
    pending_slot: Option<u8>,
    netcore: Option<(u32, u32)>,
    page_size: u32,
) -> Result<(), DirectXipError> {
    let manager = BootStateManager::new(state_addr, journal_addr);
    let state = manager.read();
    write_ota_state_page(state_addr, flash, state, pending_slot, netcore, page_size)?;
    if let Some(pending) = pending_slot {
        manager.mark_updated_journal(flash, pending)?;
    }
    Ok(())
}

/// Writes [`SWAP_MAGIC`] into the stage1 state page so stage1 swaps the image staged in the DFU
/// area into the stage2 region on the next reset, and reverts it if stage2 never confirms. The
/// stage2 state page at `state_addr` keeps its content.
///
/// # Errors
///
/// Returns the flash driver's error if a read, an erase or a write fails.
#[cfg(any(feature = "direct-xip", test))]
pub fn request_stage1_swap<F: NorFlash>(
    stage1_state: u32,
    state_addr: u32,
    flash: &mut F,
    page_size: u32,
) -> Result<(), F::Error> {
    write_stage1_state(stage1_state, SWAP_MAGIC, state_addr, flash, page_size)
}

/// True if the stage1 state word means stage1 has no trial pending: [`BOOT_MAGIC`] or erased.
///
/// While it is false, the DFU region still holds the stage2 that a stage1 revert copies back, so
/// nothing may write a net-core or bootloader image there.
pub const fn stage1_confirmed(state_word: u32) -> bool {
    matches!(state_word, BOOT_MAGIC | u32::MAX)
}

/// Reads the stage1 state word from flash and applies [`stage1_confirmed`]. Writers of the DFU
/// region call this on every write, never a value cached at boot.
///
/// # Errors
///
/// Returns the flash driver's error if the read fails.
#[cfg(any(feature = "direct-xip", test))]
pub fn stage1_state_confirmed<F: NorFlash>(
    flash: &mut F,
    stage1_state: u32,
) -> Result<bool, F::Error> {
    let mut word = AlignedMagic([0; 4]);
    flash.read(stage1_state, &mut word.0)?;
    Ok(stage1_confirmed(u32::from_le_bytes(word.0)))
}

/// Confirms the running stage2 bootloader to stage1 by writing [`BOOT_MAGIC`] into the stage1
/// state page, unless that page already holds [`BOOT_MAGIC`] or is erased.
///
/// A freshly swapped stage2 leaves stage1 at [`SWAP_MAGIC`] plus its swap progress until this
/// runs. Without it, stage1 reverts the swap at the next reset. The application calls this once
/// per boot, before it accepts any OTA frame (which could queue a new swap), so a stage2 that
/// cannot get an application running is reverted by stage1 at the next reset. Returns whether it
/// wrote. The stage2 state page at `state_addr` keeps its content.
///
/// # Errors
///
/// Returns the flash driver's error if a read, an erase or a write fails.
#[cfg(any(feature = "direct-xip", test))]
pub fn confirm_stage1<F: NorFlash>(
    stage1_state: u32,
    state_addr: u32,
    flash: &mut F,
    page_size: u32,
) -> Result<bool, F::Error> {
    let mut word = AlignedMagic([0; 4]);
    flash.read(stage1_state, &mut word.0)?;
    let word = u32::from_le_bytes(word.0);
    if stage1_confirmed(word) {
        return Ok(false);
    }
    write_stage1_state(stage1_state, BOOT_MAGIC, state_addr, flash, page_size).map(|()| true)
}

/// Rewrites the stage1 state page to hold only `magic`.
///
/// Erasing it has disturbed the neighbouring stage2 state page on nRF5340, so the stage2 page at
/// `state_addr` is read beforehand and rewritten afterwards, net-core version record included,
/// even when the stage1 write fails.
#[cfg(any(feature = "direct-xip", test))]
fn write_stage1_state<F: NorFlash>(
    stage1_state: u32,
    magic: u32,
    state_addr: u32,
    flash: &mut F,
    page_size: u32,
) -> Result<(), F::Error> {
    #[repr(align(4))]
    struct Head([u8; netcore_version::OFFSET as usize]);
    let mut head = Head([0xff; netcore_version::OFFSET as usize]);
    flash.read(state_addr, &mut head.0)?;
    let version = NetcoreVersionRecord::load(flash, state_addr)?;

    let stage1_page = stage1_state & !(page_size - 1);
    let written = flash
        .erase(stage1_page, stage1_page + page_size)
        .and_then(|()| flash.write(stage1_state, &AlignedMagic(magic.to_le_bytes()).0));

    // The magic goes last so a power cut mid-refresh leaves the page unreadable as a swap request.
    let stage2_page = state_addr & !(page_size - 1);
    let refreshed = flash
        .erase(stage2_page, stage2_page + page_size)
        .and_then(|()| flash.write(state_addr + 4, &head.0[4..]))
        .and_then(|()| version.restore(flash, state_addr))
        .and_then(|()| flash.write(state_addr, &head.0[..4]));
    written.and(refreshed)
}

#[cfg(any(feature = "direct-xip", test))]
fn write_ota_state_page<F: NorFlash>(
    state_addr: u32,
    flash: &mut F,
    mut state: BootState,
    pending_slot: Option<u8>,
    netcore: Option<(u32, u32)>,
    page_size: u32,
) -> Result<(), F::Error> {
    state.pending_slot = pending_slot.unwrap_or(state.active_slot);
    state.boot_counter = 0;
    // The whole page is rewritten, so every field has to be written again after the erase.
    let page_start = state_addr & !(page_size - 1);
    let page_end = page_start + page_size;
    let version = NetcoreVersionRecord::load(flash, state_addr)?;
    flash.erase(page_start, page_end)?;

    let state_bytes = state.as_bytes();
    flash.write(state_addr + 4, state_bytes)?;

    if let Some((address, size)) = netcore {
        #[repr(align(4))]
        struct AlignedRecord([u8; 16]);
        // Bytes 12..16 are the attempts word and stay erased.
        let mut record = AlignedRecord([0xff; 16]);
        record.0[..4].copy_from_slice(&netcore_install::TAG.to_le_bytes());
        record.0[4..8].copy_from_slice(&address.to_le_bytes());
        record.0[8..12].copy_from_slice(&size.to_le_bytes());
        flash.write(state_addr + netcore_install::TAG_OFFSET as u32, &record.0)?;
    }

    version.restore(flash, state_addr)?;

    let magic = AlignedMagic(BOOT_MAGIC.to_le_bytes());
    flash.write(state_addr, &magic.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_corrupt_magic_and_out_of_range_banks() {
        for active_slot in 0..=1 {
            for pending_slot in 0..=1 {
                let state = BootState {
                    active_slot,
                    pending_slot,
                    ..BootState::new()
                };
                assert!(state.is_valid());
            }
        }
        for invalid_slot in [2, u8::MAX] {
            let mut state = BootState::new();
            state.active_slot = invalid_slot;
            assert!(!state.is_valid());
            state.active_slot = 0;
            state.pending_slot = invalid_slot;
            assert!(!state.is_valid());
        }
        let mut state = BootState::new();
        state.magic ^= 1;
        assert!(!state.is_valid());
    }

    #[test]
    fn boot_state_bytes_keep_flash_field_order() {
        let state = BootState {
            magic: STATE_MAGIC,
            active_slot: 1,
            pending_slot: 0,
            boot_counter: 3,
            reserved: 0,
        };
        assert_eq!(state.as_bytes(), [0xAD, 0x10, 0x07, 0xB0, 1, 0, 3, 0]);
    }

    #[test]
    fn validates_application_vectors() {
        for (sp, reset, expected) in [
            (0x2008_0000, 0x10001, true),
            (0x2000_0000, 0x1ffff, true),
            (0x1fff_fff8, 0x10001, false),
            (0x2008_0008, 0x10001, false),
            (0x2000_0004, 0x10001, false),
            (0x2008_0000, 0x10000, false),
            (0x2008_0000, 0x0ffff, false),
            (0x2008_0000, 0x20001, false),
            (u32::MAX, u32::MAX, false),
        ] {
            assert_eq!(
                valid_vectors(0x10000..0x20000, sp, reset),
                expected,
                "sp={sp:#x}, reset={reset:#x}"
            );
        }
    }
    struct OtaFlash {
        bytes: [u8; 4096],
        writes: [u32; 3],
        write_count: usize,
        fail_write: Option<usize>,
    }

    impl OtaFlash {
        fn new(fail_write: Option<usize>) -> Self {
            Self {
                bytes: [0xff; 4096],
                writes: [0; 3],
                write_count: 0,
                fail_write,
            }
        }
    }

    impl embedded_storage::nor_flash::ErrorType for OtaFlash {
        type Error = embedded_storage::nor_flash::NorFlashErrorKind;
    }

    impl embedded_storage::nor_flash::ReadNorFlash for OtaFlash {
        const READ_SIZE: usize = 1;

        fn read(&mut self, offset: u32, bytes: &mut [u8]) -> Result<(), Self::Error> {
            let start = offset
                .checked_sub(0x1000)
                .ok_or(embedded_storage::nor_flash::NorFlashErrorKind::OutOfBounds)?
                as usize;
            let end = start
                .checked_add(bytes.len())
                .filter(|end| *end <= self.bytes.len())
                .ok_or(embedded_storage::nor_flash::NorFlashErrorKind::OutOfBounds)?;
            bytes.copy_from_slice(&self.bytes[start..end]);
            Ok(())
        }

        fn capacity(&self) -> usize {
            self.bytes.len()
        }
    }

    impl NorFlash for OtaFlash {
        const WRITE_SIZE: usize = 4;
        const ERASE_SIZE: usize = 4096;

        fn erase(&mut self, from: u32, to: u32) -> Result<(), Self::Error> {
            if from != 0x1000 || to != 0x2000 {
                return Err(embedded_storage::nor_flash::NorFlashErrorKind::OutOfBounds);
            }
            self.bytes.fill(0xff);
            Ok(())
        }

        fn write(&mut self, offset: u32, bytes: &[u8]) -> Result<(), Self::Error> {
            let call = self.write_count;
            if bytes.as_ptr() as usize % 4 != 0 {
                return Err(embedded_storage::nor_flash::NorFlashErrorKind::NotAligned);
            }
            self.write_count += 1;
            self.writes[call] = offset;
            if self.fail_write == Some(call) {
                return Err(embedded_storage::nor_flash::NorFlashErrorKind::Other);
            }
            let start = offset
                .checked_sub(0x1000)
                .ok_or(embedded_storage::nor_flash::NorFlashErrorKind::OutOfBounds)?
                as usize;
            let end = start
                .checked_add(bytes.len())
                .filter(|end| *end <= self.bytes.len())
                .ok_or(embedded_storage::nor_flash::NorFlashErrorKind::OutOfBounds)?;
            self.bytes[start..end].copy_from_slice(bytes);
            Ok(())
        }
    }

    #[test]
    fn ota_state_page_handoff_commits_netd_before_activation_magic() {
        use embedded_storage::nor_flash::NorFlashErrorKind;

        let state = BootState {
            active_slot: 1,
            pending_slot: 0,
            boot_counter: 7,
            ..BootState::new()
        };
        let mut flash = OtaFlash::new(None);
        assert!(
            write_ota_state_page(
                0x1000,
                &mut flash,
                state,
                Some(0),
                Some((0x0100_f000, 0x1234)),
                4096,
            )
            .is_ok()
        );
        assert_eq!(flash.writes, [0x1004, 0x100c, 0x1000]);
        assert_eq!(&flash.bytes[..4], &BOOT_MAGIC.to_le_bytes());
        let mut expected_state = [0; 8];
        expected_state[..4].copy_from_slice(&STATE_MAGIC.to_le_bytes());
        expected_state[4..].copy_from_slice(&[1, 0, 0, 0]);
        assert_eq!(&flash.bytes[4..12], &expected_state);
        let mut expected_netcore = [0; 12];
        expected_netcore[..4].copy_from_slice(&0x4e45_5444_u32.to_le_bytes());
        expected_netcore[4..8].copy_from_slice(&0x0100_f000_u32.to_le_bytes());
        expected_netcore[8..].copy_from_slice(&0x1234_u32.to_le_bytes());
        assert_eq!(&flash.bytes[12..24], &expected_netcore);

        let mut flash = OtaFlash::new(None);
        assert!(write_ota_state_page(0x1000, &mut flash, state, None, None, 4096).is_ok());
        assert_eq!(flash.writes, [0x1004, 0x1000, 0]);
        assert_eq!(flash.bytes[9], 1);
        assert_eq!(&flash.bytes[..4], &BOOT_MAGIC.to_le_bytes());

        let mut flash = OtaFlash::new(Some(2));
        assert_eq!(
            write_ota_state_page(
                0x1000,
                &mut flash,
                state,
                Some(0),
                Some((0x0100_f000, 0x1234)),
                4096,
            ),
            Err(NorFlashErrorKind::Other)
        );
        assert_eq!(&flash.bytes[..4], &[0xff; 4]);
        assert_eq!(flash.writes[2], 0x1000);
    }

    #[test]
    fn netcore_version_survives_state_page_rewrites_and_store_keeps_the_rest() {
        let mut flash = OtaFlash::new(None);
        flash.bytes[4..12].copy_from_slice(&[0xAD, 0x10, 0x07, 0xB0, 1, 1, 0, 0]);
        let record = NetcoreVersionRecord::new("0.1.2+gabc").expect("fits");
        assert_eq!(
            store_netcore_version(0x1000, &mut flash, &record, 4096),
            Ok(true)
        );
        assert_eq!(&flash.bytes[..4], &[0xff; 4]);
        assert_eq!(&flash.bytes[4..12], &[0xAD, 0x10, 0x07, 0xB0, 1, 1, 0, 0]);
        let stored = NetcoreVersionRecord::load(&mut flash, 0x1000).expect("reads");
        assert_eq!(stored.version(), Some("0.1.2+gabc"));
        flash.write_count = 0;
        assert_eq!(
            store_netcore_version(0x1000, &mut flash, &record, 4096),
            Ok(false)
        );
        assert_eq!(flash.write_count, 0);

        assert!(
            write_ota_state_page(0x1000, &mut flash, BootState::new(), None, None, 4096).is_ok()
        );
        let kept = NetcoreVersionRecord::load(&mut flash, 0x1000).expect("reads");
        assert_eq!(kept.version(), Some("0.1.2+gabc"));
        assert_eq!(&flash.bytes[..4], &BOOT_MAGIC.to_le_bytes());
    }

    #[test]
    fn netcore_version_record_rejects_unstorable_text_and_reads_erased_as_unknown() {
        assert!(NetcoreVersionRecord::new("").is_none());
        assert!(NetcoreVersionRecord::new(&"x".repeat(53)).is_none());
        assert!(NetcoreVersionRecord::new("é").is_none());
        assert_eq!(NetcoreVersionRecord::unknown().version(), None);
        let longest = "y".repeat(52);
        let record = NetcoreVersionRecord::new(&longest).expect("fits");
        assert_eq!(record.version(), Some(longest.as_str()));
    }

    /// Stage1 state page at 0x1000, stage2 state page at 0x2000.
    struct TwoPages {
        bytes: [u8; 8192],
        erases: usize,
        /// Erasing the stage1 page changes a word of the stage2 page, as seen on nRF5340.
        disturbs: bool,
    }

    impl TwoPages {
        fn new() -> Self {
            Self {
                bytes: [0xff; 8192],
                erases: 0,
                disturbs: false,
            }
        }

        fn put(&mut self, addr: usize, data: &[u8]) {
            self.bytes[addr - 0x1000..addr - 0x1000 + data.len()].copy_from_slice(data);
        }
    }

    impl embedded_storage::nor_flash::ErrorType for TwoPages {
        type Error = embedded_storage::nor_flash::NorFlashErrorKind;
    }

    impl embedded_storage::nor_flash::ReadNorFlash for TwoPages {
        const READ_SIZE: usize = 1;

        fn read(&mut self, offset: u32, bytes: &mut [u8]) -> Result<(), Self::Error> {
            let start = offset as usize - 0x1000;
            bytes.copy_from_slice(&self.bytes[start..start + bytes.len()]);
            Ok(())
        }

        fn capacity(&self) -> usize {
            self.bytes.len()
        }
    }

    impl NorFlash for TwoPages {
        const WRITE_SIZE: usize = 4;
        const ERASE_SIZE: usize = 4096;

        fn erase(&mut self, from: u32, to: u32) -> Result<(), Self::Error> {
            self.erases += 1;
            self.bytes[from as usize - 0x1000..to as usize - 0x1000].fill(0xff);
            if self.disturbs && from == 0x1000 {
                self.bytes[0x1004] = 0;
            }
            Ok(())
        }

        fn write(&mut self, offset: u32, bytes: &[u8]) -> Result<(), Self::Error> {
            self.put(offset as usize, bytes);
            Ok(())
        }
    }

    #[test]
    fn stage1_state_writes_keep_the_stage2_page() {
        let mut flash = TwoPages::new();
        flash.put(0x1000, &0xC0C0_C0C0_u32.to_le_bytes());
        flash.put(0x2000, &SWAP_MAGIC.to_le_bytes());
        flash.put(0x2004, &[0xAD, 0x10, 0x07, 0xB0, 1, 1, 0, 0]);
        let record = NetcoreVersionRecord::new("1.2.3").expect("fits");
        let mut stored = TwoPages::new();
        record.restore(&mut stored, 0x2000).expect("restores");
        flash.put(0x2020, &stored.bytes[0x1020..0x1020 + NETCORE_VERSION_LEN]);
        let before = flash.bytes[0x1000..].to_vec();

        assert_eq!(confirm_stage1(0x1000, 0x2000, &mut flash, 4096), Ok(true));
        assert_eq!(&flash.bytes[..4], &BOOT_MAGIC.to_le_bytes());
        assert_eq!(&flash.bytes[4..4096], &[0xff; 4092][..]);
        assert_eq!(flash.bytes[4096..], before[..]);

        flash.disturbs = true;
        assert_eq!(
            request_stage1_swap(0x1000, 0x2000, &mut flash, 4096),
            Ok(())
        );
        assert_eq!(&flash.bytes[..4], &SWAP_MAGIC.to_le_bytes());
        assert_eq!(&flash.bytes[4..4096], &[0xff; 4092][..]);
        assert_eq!(flash.bytes[4096..], before[..]);
    }

    #[test]
    fn confirm_stage1_leaves_confirmed_and_erased_pages_alone() {
        for word in [BOOT_MAGIC, u32::MAX] {
            let mut flash = TwoPages::new();
            flash.put(0x1000, &word.to_le_bytes());
            assert_eq!(confirm_stage1(0x1000, 0x2000, &mut flash, 4096), Ok(false));
            assert_eq!(flash.erases, 0);
        }
    }

    #[test]
    fn stage1_confirmed_only_for_boot_magic_or_erased() {
        assert!(stage1_confirmed(BOOT_MAGIC));
        assert!(stage1_confirmed(u32::MAX));
        assert!(!stage1_confirmed(SWAP_MAGIC));
        assert!(!stage1_confirmed(0xC0C0_C0C0));
        assert!(!stage1_confirmed(0));
    }

    #[test]
    fn dfu_region_writes_follow_stage1_state_walk() {
        let mut flash = TwoPages::new();
        // Erased stage1 state: nothing pending.
        assert_eq!(stage1_state_confirmed(&mut flash, 0x1000), Ok(true));
        for unconfirmed in [SWAP_MAGIC, 0xC0C0_C0C0, 0x1234_5678] {
            flash.put(0x1000, &unconfirmed.to_le_bytes());
            assert_eq!(stage1_state_confirmed(&mut flash, 0x1000), Ok(false));
        }
        // Stage1 leaves SWAP_MAGIC with its swap progress words until the new stage2 confirms.
        flash.put(0x1000, &SWAP_MAGIC.to_le_bytes());
        flash.put(0x1004, &[0; 16]);
        assert_eq!(stage1_state_confirmed(&mut flash, 0x1000), Ok(false));
        assert_eq!(confirm_stage1(0x1000, 0x2000, &mut flash, 4096), Ok(true));
        assert_eq!(&flash.bytes[..4], &BOOT_MAGIC.to_le_bytes());
        assert_eq!(&flash.bytes[4..4096], &[0xff; 4092][..]);
        assert_eq!(stage1_state_confirmed(&mut flash, 0x1000), Ok(true));
        // A swap in progress or reverted is confirmed by the app's helper, then writes pass.
        flash.put(0x1000, &[0; 4]);
        assert_eq!(stage1_state_confirmed(&mut flash, 0x1000), Ok(false));
        assert_eq!(confirm_stage1(0x1000, 0x2000, &mut flash, 4096), Ok(true));
        assert_eq!(stage1_state_confirmed(&mut flash, 0x1000), Ok(true));
    }
}
