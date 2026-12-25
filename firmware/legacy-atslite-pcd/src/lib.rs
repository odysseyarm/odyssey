#![expect(
    unsafe_code,
    reason = "shared-memory accessors form references to the cross-core PCD SRAM region"
)]
#![no_std]

//! Peripheral CPU DFU (PCD) for nRF5340 network core firmware updates.
//!
//! The application core uses it to hand network core firmware update
//! instructions to the network core bootloader through shared SRAM (ICMSG region).
//!
//! Protocol flow:
//! 1. The app core writes the netcore image to the DFU partition in app flash.
//! 2. The app core writes a [`PcdCmd`] to shared SRAM.
//! 3. The app core resets the network core.
//! 4. The netcore bootloader reads the [`PcdCmd`] from shared SRAM.
//! 5. If an update is pending, the netcore copies the image and writes a [`PcdStatus`].
//! 6. The netcore boots its application.
//! 7. The netcore application confirms its boot by writing a [`PcdStatus`].
//!
//! Shared access uses atomics, including diagnostic words. Neither core creates
//! an exclusive Rust reference to SRAM that the other core may still access.

use core::sync::atomic::{AtomicU32, Ordering};

/// Marks a valid PCD command structure.
pub const PCD_CMD_MAGIC: u32 = 0x50434431; // "PCD1"

/// Marks a valid PCD status structure.
pub const PCD_STATUS_MAGIC: u32 = 0x50434453; // "PCDS"

/// How many times the application core starts the network core bootloader for
/// one update before it gives up and lets the unit back into DFU. A copy takes
/// seconds, so a command still unanswered after a few tries is not going to be.
pub const MAX_COPY_ATTEMPTS: u32 = 3;

/// The attempt count to persist for this start, given the count stored in
/// flash (erased flash means none yet), or `None` once the attempts are spent.
pub fn next_copy_attempt(stored: u32) -> Option<u32> {
    let used = if stored == u32::MAX { 0 } else { stored };
    (used < MAX_COPY_ATTEMPTS).then_some(used + 1)
}

/// Update command, written by the application core.
#[repr(C)]
#[derive(Debug)]
pub struct PcdCmd {
    /// [`PCD_CMD_MAGIC`] when the command is valid.
    pub magic: AtomicU32,

    /// Image address in app core flash.
    pub image_addr: AtomicU32,

    /// Image size in bytes.
    pub image_size: AtomicU32,

    /// Optional SHA-256 of the image.
    pub image_sha: [u8; 32],
}

/// Update status, written by the network core.
#[repr(C)]
#[derive(Debug)]
pub struct PcdStatus {
    /// [`PCD_STATUS_MAGIC`] when the status is valid.
    pub magic: AtomicU32,

    /// A [`PcdStatusCode`].
    pub status: AtomicU32,

    /// Not part of the protocol. The app core bootloader stores the page-padded
    /// image size in `[0]` and a progress marker ('NTP'/'NTD') in `[1]`, for
    /// debugging without RTT.
    pub reserved: [AtomicU32; 2],
}

/// Status codes for [`PcdStatus`].
#[repr(u32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PcdStatusCode {
    /// No update performed.
    Idle = 0,

    /// Copy in progress.
    Updating = 1,

    /// Copy finished and verified.
    Success = 2,

    /// The copy failed.
    FailedCopy = 3,

    /// The copied image did not match the source.
    FailedVerify = 4,

    /// The netcore application booted and confirmed itself.
    AppConfirmed = 5,
}

impl PcdCmd {
    /// Returns the command at `addr`.
    ///
    /// # Safety
    ///
    /// `addr` must be aligned for `Self` and point to initialized, readable and
    /// writable SRAM that remains mapped for `'static`. Concurrent access must
    /// use atomics.
    /// The non-atomic `image_sha` must not be mutated while this reference lives.
    pub unsafe fn at(addr: usize) -> &'static Self {
        unsafe { &*(addr as *const Self) }
    }

    /// Returns whether the command carries [`PCD_CMD_MAGIC`].
    pub fn is_valid(&self) -> bool {
        self.magic.load(Ordering::Acquire) == PCD_CMD_MAGIC
    }

    /// Returns the image address in app core flash.
    pub fn get_image_addr(&self) -> u32 {
        self.image_addr.load(Ordering::Acquire)
    }

    /// Returns the image size in bytes.
    pub fn get_image_size(&self) -> u32 {
        self.image_size.load(Ordering::Acquire)
    }

    /// Records an update of `size` bytes at `addr`. Called by the app core.
    pub fn set_update(&self, addr: u32, size: u32) {
        self.image_addr.store(addr, Ordering::Release);
        self.image_size.store(size, Ordering::Release);
        // Magic goes last so the netcore never sees a valid but half-written command.
        self.magic.store(PCD_CMD_MAGIC, Ordering::Release);
    }

    /// Invalidates the command. Called by the netcore once it has handled it.
    pub fn clear(&self) {
        self.magic.store(0, Ordering::Release);
    }
}

impl PcdStatus {
    /// Returns the status at `addr`.
    ///
    /// # Safety
    ///
    /// `addr` must be aligned for `Self` and point to initialized, readable and
    /// writable SRAM that remains mapped for `'static`. All concurrent access
    /// must use atomics.
    pub unsafe fn at(addr: usize) -> &'static Self {
        unsafe { &*(addr as *const Self) }
    }

    /// Returns whether the status carries [`PCD_STATUS_MAGIC`].
    pub fn is_valid(&self) -> bool {
        self.magic.load(Ordering::Acquire) == PCD_STATUS_MAGIC
    }

    /// Returns the status code, or `None` for a status without [`PCD_STATUS_MAGIC`] or a value
    /// outside [`PcdStatusCode`].
    ///
    /// The status word alone means nothing: [`clear`](Self::clear) leaves it behind, and the
    /// running application receives Bluetooth traffic in the same RAM, which survives a reset.
    pub fn get_status(&self) -> Option<PcdStatusCode> {
        if !self.is_valid() {
            return None;
        }
        let val = self.status.load(Ordering::Acquire);
        match val {
            0 => Some(PcdStatusCode::Idle),
            1 => Some(PcdStatusCode::Updating),
            2 => Some(PcdStatusCode::Success),
            3 => Some(PcdStatusCode::FailedCopy),
            4 => Some(PcdStatusCode::FailedVerify),
            5 => Some(PcdStatusCode::AppConfirmed),
            _ => None,
        }
    }

    /// Publishes `status`. Called by the netcore.
    pub fn set_status(&self, status: PcdStatusCode) {
        self.status.store(status as u32, Ordering::Release);
        // Magic goes last so the app core never sees a valid but half-written status.
        self.magic.store(PCD_STATUS_MAGIC, Ordering::Release);
    }

    /// Invalidates the status.
    pub fn clear(&self) {
        self.magic.store(0, Ordering::Release);
    }
}

/// Layout of the PCD region in shared SRAM.
#[repr(C)]
#[derive(Debug)]
pub struct PcdRegion {
    pub cmd: PcdCmd,
    pub status: PcdStatus,
}

impl PcdRegion {
    /// Returns the PCD region at `addr`.
    ///
    /// # Safety
    ///
    /// `addr` must satisfy the requirements of [`PcdCmd::at`] and
    /// [`PcdStatus::at`] for the corresponding fields.
    pub unsafe fn at(addr: usize) -> &'static Self {
        unsafe { &*(addr as *const Self) }
    }

    /// Whether the application core still has to run the network core
    /// bootloader: a command is waiting and no terminal status answers it.
    ///
    /// A freshly written command has no status at all (the bootloader clears it
    /// when it writes the command), so a missing status counts as pending. Only
    /// the status the network core bootloader writes after it finishes, or
    /// fails, settles a command.
    pub fn copy_pending(&self) -> bool {
        if !self.cmd.is_valid() {
            return false;
        }
        if !self.status.is_valid() {
            return true;
        }
        !matches!(
            self.status.get_status(),
            Some(
                PcdStatusCode::Success
                    | PcdStatusCode::FailedCopy
                    | PcdStatusCode::FailedVerify
                    | PcdStatusCode::AppConfirmed
            )
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn region(cmd: bool, status: Option<PcdStatusCode>) -> PcdRegion {
        // SAFETY: every field is plain integers or atomics, for which all-zero is valid.
        let r: PcdRegion = unsafe { core::mem::zeroed() };
        if cmd {
            r.cmd.set_update(0x1000, 4096);
        }
        if let Some(code) = status {
            r.status.magic.store(PCD_STATUS_MAGIC, Ordering::Release);
            r.status.status.store(code as u32, Ordering::Release);
        }
        r
    }

    #[test]
    fn a_fresh_command_without_status_is_pending() {
        assert!(region(true, None).copy_pending());
    }

    #[test]
    fn no_command_is_never_pending() {
        assert!(!region(false, None).copy_pending());
        assert!(!region(false, Some(PcdStatusCode::Updating)).copy_pending());
    }

    #[test]
    fn an_interrupted_copy_is_resumed() {
        assert!(region(true, Some(PcdStatusCode::Updating)).copy_pending());
        assert!(region(true, Some(PcdStatusCode::Idle)).copy_pending());
    }

    #[test]
    fn a_terminal_status_settles_the_command() {
        for code in [
            PcdStatusCode::Success,
            PcdStatusCode::FailedCopy,
            PcdStatusCode::FailedVerify,
            PcdStatusCode::AppConfirmed,
        ] {
            assert!(!region(true, Some(code)).copy_pending(), "{code:?}");
        }
    }

    #[test]
    fn a_status_without_its_magic_is_no_status() {
        // An abandoned copy leaves its status word behind.
        let abandoned = region(false, Some(PcdStatusCode::Updating));
        assert_eq!(abandoned.status.get_status(), Some(PcdStatusCode::Updating));
        abandoned.status.clear();
        assert_eq!(abandoned.status.get_status(), None);

        // So does Bluetooth traffic, which uses the same RAM once the application runs.
        let traffic = region(false, None);
        traffic.status.magic.store(0x0001_2002, Ordering::Release);
        traffic
            .status
            .status
            .store(PcdStatusCode::Updating as u32, Ordering::Release);
        assert_eq!(traffic.status.get_status(), None);
    }

    #[test]
    fn the_copy_is_attempted_a_bounded_number_of_times() {
        // Erased flash means nothing was tried yet.
        assert_eq!(next_copy_attempt(u32::MAX), Some(1));
        assert_eq!(next_copy_attempt(0), Some(1));
        assert_eq!(next_copy_attempt(1), Some(2));
        assert_eq!(
            next_copy_attempt(MAX_COPY_ATTEMPTS - 1),
            Some(MAX_COPY_ATTEMPTS)
        );
        assert_eq!(next_copy_attempt(MAX_COPY_ATTEMPTS), None);
        // A value that is neither erased nor a plausible count is not retried.
        assert_eq!(next_copy_attempt(0xDEAD_BEEF), None);
    }
}
