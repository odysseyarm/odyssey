//! Flash state shared by a single-slot stage and its application.

use embedded_storage::nor_flash::{MultiwriteNorFlash, NorFlashError, NorFlashErrorKind};

/// Retained-register value an application writes before resetting into the stage's DFU.
pub const DFU_REQUEST: u8 = 0x44;
/// Consecutive application crashes after which the stage stays in DFU.
pub const CRASH_LIMIT: u8 = 3;
// SDK 15 clears GPREGRET2 bits in 0xA9 when any are set; bits 1 and 2 survive.
const LAST_CRASH: u8 = (CRASH_LIMIT - 1) << 1;
pub const WATCHDOG_TICKS: u32 = 60 * 32_768;

/// Whether the retained register holds a DFU request or a crash loop.
///
/// Other values, such as Nordic's skip-CRC marker `0xA8`, do not request DFU.
pub const fn requests_dfu(retained: u8) -> bool {
    retained == DFU_REQUEST
}

/// The retained register after one more application crash.
///
/// A pending DFU request stays, and a value this scheme did not write restarts the count.
pub const fn after_crash(retained: u8) -> u8 {
    match retained {
        DFU_REQUEST | LAST_CRASH => DFU_REQUEST,
        count if count < LAST_CRASH && count & 1 == 0 => count + 2,
        _ => 2,
    }
}

const ERASED: u32 = u32::MAX;
pub const VALID: u32 = 0x4F44_5931;
pub const CONFIRMED: u32 = 0x434F_4E46;
pub const VALID_OFFSET: u32 = 0;
pub const CONFIRMED_OFFSET: u32 = 16;
const ATTEMPT_WORDS: [usize; 3] = [1, 2, 3];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Decision {
    Dfu,
    Boot,
    Trial { attempt_offset: u32 },
}

#[repr(align(4))]
#[derive(Debug)]
pub struct Word([u8; 4]);

impl Word {
    pub const fn new(value: u32) -> Self {
        Self(value.to_le_bytes())
    }

    pub const fn bytes(&self) -> &[u8; 4] {
        &self.0
    }
}

#[repr(align(4))]
#[derive(Debug)]
pub struct State([u8; 20]);

impl Default for State {
    fn default() -> Self {
        Self([0xff; 20])
    }
}

impl State {
    pub fn bytes_mut(&mut self) -> &mut [u8; 20] {
        &mut self.0
    }

    fn word(&self, index: usize) -> u32 {
        u32::from_le_bytes(self.0.as_chunks::<4>().0[index])
    }

    pub fn decision(&self, valid_vectors: bool) -> Decision {
        if !valid_vectors || self.word(0) != VALID {
            return Decision::Dfu;
        }
        if self.word(4) == CONFIRMED {
            return Decision::Boot;
        }
        ATTEMPT_WORDS
            .into_iter()
            .find(|&i| self.word(i) == ERASED)
            .map_or(Decision::Dfu, |i| Decision::Trial {
                attempt_offset: (i * size_of::<u32>()) as u32,
            })
    }

    /// Reports a running trial, including its third and final attempt.
    pub fn is_trial(&self) -> bool {
        self.word(0) == VALID
            && self.word(4) != CONFIRMED
            && ATTEMPT_WORDS.into_iter().any(|i| self.word(i) != ERASED)
    }
}

/// Invalidates and verifies the state page before the caller touches the application.
///
/// # Errors
/// Returns a flash error or `Other` if a readback did not match.
pub fn prepare_download<F: MultiwriteNorFlash>(
    flash: &mut F,
    start: u32,
) -> Result<(), NorFlashErrorKind> {
    let end = start
        .checked_add(F::ERASE_SIZE as u32)
        .ok_or(NorFlashErrorKind::OutOfBounds)?;
    flash
        .write(start + VALID_OFFSET, Word::new(0).bytes())
        .map_err(|e| e.kind())?;
    let mut word = Word::new(ERASED);
    flash
        .read(start + VALID_OFFSET, &mut word.0)
        .map_err(|e| e.kind())?;
    if word.0 != [0; 4] {
        return Err(NorFlashErrorKind::Other);
    }
    // A torn erase can revive old markers, so verify the page before allowing app writes.
    flash.erase(start, end).map_err(|e| e.kind())?;
    #[repr(align(4))]
    struct EraseCheck([u8; 64]);
    let mut check = EraseCheck([0; 64]);
    let mut address = start;
    while address < end {
        let len = ((end - address) as usize).min(check.0.len());
        let bytes = &mut check.0[..len];
        flash.read(address, bytes).map_err(|e| e.kind())?;
        if bytes.iter().any(|&byte| byte != 0xff) {
            return Err(NorFlashErrorKind::Other);
        }
        address += len as u32;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use embedded_storage::nor_flash::{ErrorType, NorFlash, ReadNorFlash};

    use super::*;

    fn state(words: [u32; 5]) -> State {
        let mut state = State::default();
        for (dst, word) in state.0.as_chunks_mut::<4>().0.iter_mut().zip(words) {
            *dst = word.to_le_bytes();
        }
        state
    }

    #[test]
    fn third_consecutive_crash_requests_dfu() {
        let mut retained = 0;
        for expected in [false, false, true, true] {
            retained = after_crash(retained);
            // Clear the bits the vendor bootloader clears for its skip-CRC flag before this stage
            // runs.
            retained &= !0xA9;
            assert_eq!(requests_dfu(retained), expected, "{retained}");
        }
        assert!(requests_dfu(DFU_REQUEST));
        assert_eq!(after_crash(DFU_REQUEST), DFU_REQUEST);
        assert_eq!(DFU_REQUEST & !0xA9, DFU_REQUEST);
        assert!(!requests_dfu(0));
        for foreign in [1, 3, 7, 0xA8, 0xB1, u8::MAX] {
            assert!(!requests_dfu(foreign), "{foreign:#x}");
            assert_eq!(after_crash(foreign), 2, "{foreign:#x}");
        }
    }

    #[test]
    fn only_valid_images_with_good_vectors_can_boot() {
        use Decision::{Boot, Dfu, Trial};

        for (words, vectors, expected, running_trial) in [
            ([0, 0, ERASED, ERASED, CONFIRMED], true, Dfu, false),
            ([ERASED; 5], true, Dfu, false),
            ([VALID ^ 1, 0, 0, 0, CONFIRMED], true, Dfu, false),
            ([VALID, 0, 0, 0, CONFIRMED], false, Dfu, false),
            ([VALID, 0, 0, 0, CONFIRMED], true, Boot, false),
            (
                [VALID, ERASED, ERASED, ERASED, 1],
                true,
                Trial { attempt_offset: 4 },
                false,
            ),
            (
                [VALID, 0, ERASED, ERASED, ERASED],
                true,
                Trial { attempt_offset: 8 },
                true,
            ),
            (
                [VALID, 0, 0, ERASED, ERASED],
                true,
                Trial { attempt_offset: 12 },
                true,
            ),
            ([VALID, 0, 0, 0, ERASED], true, Dfu, true),
        ] {
            let state = state(words);
            assert_eq!(state.decision(vectors), expected, "{words:?}");
            assert_eq!(state.is_trial(), running_trial, "{words:?}");
        }
    }

    struct Flash {
        bytes: [u8; 256],
        operations_left: usize,
        torn_erase: bool,
    }

    impl Flash {
        fn operation(&mut self) -> Result<(), NorFlashErrorKind> {
            self.operations_left = self
                .operations_left
                .checked_sub(1)
                .ok_or(NorFlashErrorKind::Other)?;
            Ok(())
        }
    }

    impl ErrorType for Flash {
        type Error = NorFlashErrorKind;
    }

    impl ReadNorFlash for Flash {
        const READ_SIZE: usize = 1;

        fn read(&mut self, offset: u32, bytes: &mut [u8]) -> Result<(), Self::Error> {
            self.operation()?;
            let start = offset as usize;
            bytes.copy_from_slice(&self.bytes[start..start + bytes.len()]);
            Ok(())
        }

        fn capacity(&self) -> usize {
            self.bytes.len()
        }
    }

    impl MultiwriteNorFlash for Flash {}

    impl NorFlash for Flash {
        const WRITE_SIZE: usize = 4;
        const ERASE_SIZE: usize = 128;

        fn write(&mut self, offset: u32, bytes: &[u8]) -> Result<(), Self::Error> {
            self.operation()?;
            let start = offset as usize;
            for (dst, data) in self.bytes[start..start + bytes.len()].iter_mut().zip(bytes) {
                *dst &= *data;
            }
            Ok(())
        }

        fn erase(&mut self, from: u32, to: u32) -> Result<(), Self::Error> {
            self.operation()?;
            if self.torn_erase && from == 0 {
                self.bytes[..4].copy_from_slice(Word::new(VALID).bytes());
            } else {
                self.bytes[from as usize..to as usize].fill(0xff);
            }
            Ok(())
        }
    }

    #[test]
    fn interrupted_invalidation_never_allows_boot_of_an_erased_app() {
        let old = state([VALID, 0, ERASED, ERASED, CONFIRMED]);
        for torn_erase in [false, true] {
            for operations_left in 0..=6 {
                let mut flash = Flash {
                    bytes: [0x77; 256],
                    operations_left,
                    torn_erase,
                };
                flash.bytes[..20].copy_from_slice(&old.0);
                let result = prepare_download(&mut flash, 0).and_then(|()| flash.erase(128, 256));
                assert_eq!(result.is_ok(), !torn_erase && operations_left == 6);
                let mut state = State::default();
                state.0.copy_from_slice(&flash.bytes[..20]);
                assert!(
                    state.decision(true) == Decision::Dfu
                        || flash.bytes[128..].iter().all(|&byte| byte == 0x77),
                    "{torn_erase:?}, {operations_left:?}"
                );
            }
        }
    }
}
