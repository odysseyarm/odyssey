#![expect(
    unsafe_code,
    reason = "boot state address comes from linker-defined flash symbols"
)]
#![no_std]

use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use better_boot::{BOOT_MAGIC, STATE_MAGIC};
/// Since: Odyssey Desktop 0.7.0.
pub use better_boot::{BootState, BootStateManager};
use embassy_nrf::nvmc::Nvmc;

const PAGE_SIZE: u32 = 4096;

// The command page can be corrupted while the app runs, so DFU uses a RAM snapshot.
static CACHED_BOOT_STATE: AtomicU32 = AtomicU32::new(0);
static DFU_REQUESTED: AtomicBool = AtomicBool::new(false);

fn boot_state_manager() -> BootStateManager {
    unsafe extern "C" {
        static __bootloader_state_start: u32;
        static __bootloader_journal_start: u32;
    }
    BootStateManager::new(
        &raw const __bootloader_state_start as u32,
        &raw const __bootloader_journal_start as u32,
    )
}

fn running_slot() -> u8 {
    unsafe extern "C" {
        static __bootloader_app_b_start: u32;
    }
    u8::from(running_slot as *const () as usize >= &raw const __bootloader_app_b_start as usize)
}

fn is_running_trial(state: &BootState, running: u8) -> bool {
    state.active_slot != running && state.pending_slot == running && state.boot_counter != 0
}

/// Since: Odyssey Desktop 0.7.0.
#[derive(Debug)]
pub struct BootConfirmation;

impl BootConfirmation {
    /// Reads the boot metadata for runtime DFU without changing flash. Call before serving DFU.
    ///
    /// Since: Unreleased.
    pub fn cache_boot_state() {
        let state = boot_state_manager().read();
        let slots = [state.active_slot, state.pending_slot, state.boot_counter, 0];
        CACHED_BOOT_STATE.store(u32::from_le_bytes(slots), Ordering::Release);
    }

    /// Confirms the running trial after startup checks pass. Leaves other boot commands intact.
    ///
    /// # Errors
    ///
    /// Returns an error if the journal or boot metadata cannot be written.
    ///
    /// Since: Odyssey Desktop 0.7.0.
    pub fn mark_booted(nvmc: &mut Nvmc<'_>) -> Result<(), ()> {
        let manager = boot_state_manager();
        let running = running_slot();
        let state = manager.read();
        if DFU_REQUESTED.load(Ordering::Acquire)
            || manager.read_magic() != BOOT_MAGIC
            || !is_running_trial(&state, running)
        {
            return Ok(());
        }

        #[cfg(feature = "defmt")]
        defmt::info!(
            "[boot-api] mark_booted: before - active={}, pending={}, boot_counter={}",
            state.active_slot,
            state.pending_slot,
            state.boot_counter
        );

        manager
            .mark_running_booted(nvmc, running, PAGE_SIZE)
            .map_err(|_error| ())?;
        Self::cache_boot_state();

        #[cfg(feature = "defmt")]
        defmt::info!("[boot-api] mark_booted: confirmed slot {}", running);

        Ok(())
    }

    /// Confirms the running image after its startup checks pass.
    pub fn confirm_boot_with(nvmc: &mut Nvmc<'_>) -> Result<(), ()> {
        Self::mark_booted(nvmc)
    }

    /// Requests DFU by writing SWAP_MAGIC and the cached boot metadata. The journal is not changed.
    ///
    /// Since: Odyssey Desktop 0.7.0.
    pub fn request_dfu_with(nvmc: &mut Nvmc<'_>) -> Result<(), ()> {
        // The USB reset is deferred even if the marker write fails.
        DFU_REQUESTED.store(true, Ordering::Release);
        let manager = boot_state_manager();

        let [active_slot, pending_slot, boot_counter, _reserved] =
            CACHED_BOOT_STATE.load(Ordering::Acquire).to_le_bytes();

        let state = BootState {
            magic: STATE_MAGIC,
            active_slot,
            pending_slot,
            boot_counter,
            reserved: 0,
        };

        #[cfg(feature = "defmt")]
        defmt::info!(
            "[boot-api] request_dfu_with: using cached state active={}, pending={}, boot_counter={}",
            state.active_slot,
            state.pending_slot,
            state.boot_counter
        );

        let result = manager
            .request_dfu(nvmc, &state, PAGE_SIZE)
            .map_err(|_error| ());

        #[cfg(feature = "defmt")]
        {
            let verification = manager.read();
            defmt::info!(
                "[boot-api] after request_dfu: active={}, pending={}, boot_counter={}",
                verification.active_slot,
                verification.pending_slot,
                verification.boot_counter
            );
        }

        result
    }
}

#[cfg(test)]
mod tests {
    use super::{BootState, is_running_trial};

    #[test]
    fn only_an_attempted_trial_of_the_running_slot_can_be_confirmed() {
        let mut state = BootState::new();
        assert!(!is_running_trial(&state, 0));
        state.pending_slot = 1;
        assert!(!is_running_trial(&state, 1));
        state.boot_counter = 1;
        assert!(!is_running_trial(&state, 0));
        assert!(is_running_trial(&state, 1));
    }
}
