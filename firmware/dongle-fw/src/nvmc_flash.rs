//! Internal flash shared through the radio scheduler (MPSL), so writes and erases run between
//! radio events.
//!
//! On a dongle stage build it also reads the stage boot state and confirms a trial image.

#[cfg(dongle_stage)]
use better_boot::single_slot::{self, State, Word};
use embassy_embedded_hal::flash::partition::Partition;
use embassy_nrf::Peri;
use embassy_nrf::peripherals::NVMC;
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::mutex::Mutex;
use static_cell::StaticCell;

pub(crate) type SharedFlash = Partition<'static, CriticalSectionRawMutex, nrf_mpsl::Flash<'static>>;
pub(crate) type FlashMutex = Mutex<CriticalSectionRawMutex, nrf_mpsl::Flash<'static>>;

static FLASH: StaticCell<FlashMutex> = StaticCell::new();

#[cfg(dongle_stage)]
unsafe extern "C" {
    static __stage_state_start: u32;
}

pub(crate) fn init(
    mpsl: &'static nrf_mpsl::MultiprotocolServiceLayer<'static>,
    nvmc: Peri<'static, NVMC>,
) -> &'static FlashMutex {
    FLASH.init(Mutex::new(nrf_mpsl::Flash::take(mpsl, nvmc)))
}

pub(crate) fn whole_flash(flash: &'static FlashMutex) -> SharedFlash {
    Partition::new(flash, 0, 0x10_0000)
}

#[cfg(dongle_stage)]
fn state_start() -> u32 {
    core::ptr::addr_of!(__stage_state_start) as u32
}

#[cfg(dongle_stage)]
pub(crate) async fn boot_state(flash: &FlashMutex) -> Result<State, nrf_mpsl::FlashError> {
    let mut state = State::default();
    flash.lock().await.read(state_start(), state.bytes_mut())?;
    Ok(state)
}

#[cfg(dongle_stage)]
pub(crate) async fn confirm_pending(
    flash: &FlashMutex,
    state: &State,
) -> Result<(), nrf_mpsl::FlashError> {
    if state.is_trial() {
        flash
            .lock()
            .await
            .write(
                state_start() + single_slot::CONFIRMED_OFFSET,
                Word::new(single_slot::CONFIRMED).bytes(),
            )
            .await?;
    }
    Ok(())
}
