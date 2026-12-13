//! Version of the net core the stage2 bootloader last installed or last saw running, kept in the
//! stage2 state page after the boot state and the net-core install record.
//!
//! The application learns the version from the running net core over HCI and stores it with
//! [`store_netcore_version`]. Stage2 drops it before it starts copying a new net core, so an
//! erased record means unknown. Every routine that erases the state page carries the record
//! across.

use embedded_storage::nor_flash::NorFlash;

/// Offset of the record in the state page. Bytes 0 to 27 hold the partition magic, the
/// [`crate::BootState`] and the 16-byte net-core install record; 28 to 31 stay erased.
pub const OFFSET: u32 = 32;
/// Size of the record: magic, one length byte, the text, then `0xFF` padding to a flash word.
pub const LEN: usize = 60;
/// Longest version text a record holds, the firmware identity bound of the Odyssey protocol.
pub(crate) const MAX_VERSION: usize = 52;
const MAGIC: u32 = 0x5243_564E;

/// The record as stored in flash. Erased flash is the unknown state.
#[repr(C, align(4))]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct NetcoreVersionRecord([u8; LEN]);

impl NetcoreVersionRecord {
    /// The record for `version`, or `None` when it is empty, longer than [`MAX_VERSION`] or not
    /// ASCII.
    pub fn new(version: &str) -> Option<Self> {
        let text = version.as_bytes();
        if text.is_empty() || text.len() > MAX_VERSION || !text.is_ascii() {
            return None;
        }
        let mut bytes = [0xff; LEN];
        bytes[..4].copy_from_slice(&MAGIC.to_le_bytes());
        bytes[4] = u8::try_from(text.len()).ok()?;
        bytes[5..5 + text.len()].copy_from_slice(text);
        Some(Self(bytes))
    }

    /// The erased record.
    pub const fn unknown() -> Self {
        Self([0xff; LEN])
    }

    /// The stored version, `None` for an erased or damaged record.
    pub fn version(&self) -> Option<&str> {
        if self.0[..4] != MAGIC.to_le_bytes() {
            return None;
        }
        let len = usize::from(self.0[4]);
        if len == 0 || len > MAX_VERSION {
            return None;
        }
        let text = core::str::from_utf8(&self.0[5..5 + len]).ok()?;
        text.is_ascii().then_some(text)
    }

    /// Reads the record from the state page at `state_addr`.
    ///
    /// # Errors
    ///
    /// Returns the flash driver's error if the read fails.
    pub fn load<F: NorFlash>(flash: &mut F, state_addr: u32) -> Result<Self, F::Error> {
        let mut record = Self::unknown();
        flash.read(state_addr + OFFSET, &mut record.0)?;
        Ok(record)
    }

    /// Writes the record into an erased state page. An unknown record writes nothing.
    ///
    /// # Errors
    ///
    /// Returns the flash driver's error if the write fails.
    pub fn restore<F: NorFlash>(&self, flash: &mut F, state_addr: u32) -> Result<(), F::Error> {
        if self.version().is_none() {
            return Ok(());
        }
        flash.write(state_addr + OFFSET, &self.0)
    }
}

/// Stores `record` in the state page at `state_addr`, keeping everything else on the page.
/// Does nothing and returns `false` when the page already holds it.
///
/// The partition magic is written last, so a power loss leaves the page in a state the
/// bootloader reads as a normal boot.
///
/// # Errors
///
/// Returns the flash driver's error if a read, the erase or a write fails.
pub fn store_netcore_version<F: NorFlash>(
    state_addr: u32,
    flash: &mut F,
    record: &NetcoreVersionRecord,
    page_size: u32,
) -> Result<bool, F::Error> {
    if NetcoreVersionRecord::load(flash, state_addr)? == *record {
        return Ok(false);
    }
    #[repr(align(4))]
    struct Head([u8; OFFSET as usize]);
    let mut head = Head([0xff; OFFSET as usize]);
    flash.read(state_addr, &mut head.0)?;
    let page_start = state_addr & !(page_size - 1);
    flash.erase(page_start, page_start + page_size)?;
    flash.write(state_addr + 4, &head.0[4..])?;
    record.restore(flash, state_addr)?;
    flash.write(state_addr, &head.0[..4])?;
    Ok(true)
}
