//! nRF5340 OTA flash backend for lite1 and legacy-atslite.
//!
//! [`ota_channel`] owns the transport-independent receiver task and request/reply channels.
//!
//! [`FlashSlots`] implements `better_ota::Slots`. The application goes into the bank that is not
//! running, the net core or the stage2 bootloader into the shared DFU staging region. `commit`
//! writes the boot-state page through `better_boot::write_ota_state`; `firmware/lite1-bootloader`
//! and `firmware/legacy-atslite-bootloader` read it on the next reset.
//! `firmware/better-ota/src/lib.rs` describes the whole flow.

use better_ota::{Slots, Staged};
use embassy_futures::select::{Either, select};
use embassy_nrf::nvmc::Nvmc;
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::signal::Signal;
use embassy_time::{Duration, Timer};
use firmware_image::Component;
use odyssey_protocol::ota::{Code, Image};
use ota_channel::Boot;

/// The flash driver, which boot confirmation and DFU use too.
type SharedNvmc = embassy_sync::blocking_mutex::Mutex<
    embassy_sync::blocking_mutex::raw::NoopRawMutex,
    core::cell::RefCell<Nvmc<'static>>,
>;

/// nRF5340 flash page, the erase unit.
const PAGE_SIZE: u32 = 4096;
/// Board the firmware runs on. Selects the image role recorded in integrity metadata.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Product {
    Lite1,
    LegacyAtslite,
}
const fn image_prefix(product: Product) -> u32 {
    if matches!(product, Product::Lite1) {
        512
    } else {
        0
    }
}

/// Flash and memory map the update works on, from the board's linker symbols.
struct Layout {
    flash: &'static SharedNvmc,
    /// Flash ranges of application bank A and bank B.
    app_banks: [core::ops::Range<u32>; 2],
    /// Index into `app_banks` of the bank this firmware executes from.
    running_app: u8,
    /// RAM a valid application initial stack pointer points into.
    app_ram: core::ops::Range<u32>,
    /// Flash region the net core image is written to before the bootloader installs it.
    netcore_stage: core::ops::Range<u32>,
    /// Flash range the net core executes from, after installation. Bounds its reset vector.
    netcore_active: core::ops::Range<u32>,
    /// RAM a valid net core initial stack pointer points into.
    netcore_ram: core::ops::Range<u32>,
    /// Flash the stage2 bootloader executes from, header included. Its length bounds a staged
    /// bootloader and its vectors are checked against it.
    stage2: core::ops::Range<u32>,
    /// Address of the stage1 state page that `better_boot::request_stage1_swap` rewrites.
    stage1_state: u32,
    /// Address of the boot-state page that `better_boot::write_ota_state` rewrites.
    boot_state: u32,
    /// Start of the separate two-page Embassy direct-XIP journal.
    boot_journal: u32,
    /// Product this firmware is built for.
    product: Product,
}

#[expect(
    missing_debug_implementations,
    reason = "Owns the OTA flash slot writer"
)]
pub struct FlashSlots {
    layout: Layout,
    target_app: u8,
    erased_until: [u32; 3],
}

impl FlashSlots {
    /// Finds the running bank by its own address, so an image works in the bank it was linked for.
    pub fn new(flash: &'static SharedNvmc, product: Product) -> Self {
        unsafe extern "C" {
            static __bootloader_app_a_start: u32;
            static __bootloader_app_a_end: u32;
            static __bootloader_app_b_start: u32;
            static __bootloader_app_b_end: u32;
            static __bootloader_dfu_start: u32;
            static __bootloader_dfu_end: u32;
            static __bootloader_state_start: u32;
            static __bootloader_journal_start: u32;
            static __stage2_bootloader_start: u32;
            static __stage2_bootloader_end: u32;
            static __stage1_state_start: u32;
            static __netcore_primary_start: u32;
            static __netcore_primary_end: u32;
            static __ota_app_ram_start: u32;
            static __ota_app_ram_end: u32;
            static __ota_netcore_ram_start: u32;
            static __ota_netcore_ram_end: u32;
        }
        let addr = |symbol: *const u32| symbol as u32;
        let app_a =
            addr(&raw const __bootloader_app_a_start)..addr(&raw const __bootloader_app_a_end);
        let app_b =
            addr(&raw const __bootloader_app_b_start)..addr(&raw const __bootloader_app_b_end);
        let current = Self::new as *const () as usize as u32;
        let running_app = if app_a.contains(&current) {
            0
        } else if app_b.contains(&current) {
            1
        } else {
            unreachable!("app code address must belong to one linked bank")
        };
        Self {
            target_app: 1 - running_app,
            layout: Layout {
                flash,
                app_banks: [app_a, app_b],
                running_app,
                app_ram: addr(&raw const __ota_app_ram_start)..addr(&raw const __ota_app_ram_end),
                netcore_stage: addr(&raw const __bootloader_dfu_start)
                    ..addr(&raw const __bootloader_dfu_end),
                netcore_active: addr(&raw const __netcore_primary_start)
                    ..addr(&raw const __netcore_primary_end),
                netcore_ram: addr(&raw const __ota_netcore_ram_start)
                    ..addr(&raw const __ota_netcore_ram_end),
                stage2: addr(&raw const __stage2_bootloader_start)
                    ..addr(&raw const __stage2_bootloader_end),
                stage1_state: addr(&raw const __stage1_state_start),
                boot_state: addr(&raw const __bootloader_state_start),
                boot_journal: addr(&raw const __bootloader_journal_start),
                product,
            },
            erased_until: [0; 3],
        }
    }

    /// Slot number reported in the OTA status: 1 for bank A, 2 for bank B.
    pub const fn app_slot(&self) -> u8 {
        self.target_app + 1
    }

    fn region(&self, image: Image) -> (u32, u32) {
        match image {
            Image::Application => {
                let region = &self.layout.app_banks[self.target_app as usize];
                (region.start, region.end)
            }
            Image::NetCore => {
                // One page of each region is held back; the image must fit both the staging
                // region it is written to and the active region it is installed into.
                let staging_capacity = self
                    .layout
                    .netcore_stage
                    .end
                    .saturating_sub(self.layout.netcore_stage.start)
                    .saturating_sub(PAGE_SIZE);
                let active_capacity = self
                    .layout
                    .netcore_active
                    .end
                    .saturating_sub(self.layout.netcore_active.start)
                    .saturating_sub(PAGE_SIZE);
                (
                    self.layout.netcore_stage.start,
                    self.layout.netcore_stage.start + staging_capacity.min(active_capacity),
                )
            }
            // Stage1 swaps the DFU area into the stage2 region page for page, so the staged image
            // has the stage2 region's size and layout.
            Image::Bootloader => (
                self.layout.netcore_stage.start,
                self.layout.netcore_stage.start
                    + (self.layout.stage2.end - self.layout.stage2.start),
            ),
        }
    }
    fn prefix(&self) -> u32 {
        image_prefix(self.layout.product)
    }
}

/// Net-core and bootloader images share the DFU region with stage1's revert copy of stage2, so
/// every write there rereads the stage1 state word from flash.
fn dfu_region_writable(flash: &mut Nvmc<'static>, stage1_state: u32) -> Result<(), Code> {
    match better_boot::stage1_state_confirmed(flash, stage1_state) {
        Ok(true) => Ok(()),
        _ => Err(Code::Starting),
    }
}

impl Slots for FlashSlots {
    fn capacity(&self, image: Image) -> u32 {
        let (start, end) = self.region(image);
        end.saturating_sub(start).saturating_sub(self.prefix())
    }

    fn begin_allowed(&mut self, image: Image) -> Result<(), Code> {
        if image == Image::Application {
            return Ok(());
        }
        self.layout
            .flash
            .lock(|cell| dfu_region_writable(&mut *cell.borrow_mut(), self.layout.stage1_state))
    }

    async fn write(&mut self, image: Image, offset: u32, data: &[u8]) -> Result<(), Code> {
        use embedded_storage::nor_flash::NorFlash;

        let index = image as usize;
        let (base, end) = self.region(image);
        let prefix = self.prefix();
        let len = u32::try_from(data.len()).map_err(|_| Code::Size)?;
        let limit = end.checked_sub(base).ok_or(Code::Size)?;
        let write_end = offset.checked_add(len).ok_or(Code::Size)?;
        if write_end > limit.saturating_sub(prefix) {
            return Err(Code::Size);
        }
        if offset == 0 {
            self.erased_until[index] = 0;
        }
        let physical_end = prefix.checked_add(write_end).ok_or(Code::Size)?;
        let erase_end =
            physical_end.checked_add(PAGE_SIZE - 1).ok_or(Code::Size)? & !(PAGE_SIZE - 1);
        let erase_start = self.erased_until[index];
        self.layout.flash.lock(|cell| {
            let mut flash = cell.borrow_mut();
            if let Image::Application = image {
                let manager = better_boot::BootStateManager::new(
                    self.layout.boot_state,
                    self.layout.boot_journal,
                );
                if manager.update_slot(&mut *flash).map_err(|_| Code::Busy)? != self.target_app {
                    return Err(Code::Busy);
                }
            } else {
                dfu_region_writable(&mut *flash, self.layout.stage1_state)?;
            }
            if erase_start < erase_end {
                flash
                    .erase(base + erase_start, base + erase_end)
                    .map_err(|_| Code::Flash)?;
            }
            flash
                .write(base + prefix + offset, data)
                .map_err(|_| Code::Flash)
        })?;
        self.erased_until[index] = self.erased_until[index].max(erase_end);
        Ok(())
    }

    async fn read(&mut self, image: Image, offset: u32, data: &mut [u8]) -> Result<(), Code> {
        use embedded_storage::nor_flash::ReadNorFlash;

        let (base, end) = self.region(image);
        let prefix = self.prefix();
        let len = u32::try_from(data.len()).map_err(|_| Code::Size)?;
        let limit = end.checked_sub(base).ok_or(Code::Size)?;
        if offset
            .checked_add(len)
            .is_none_or(|read_end| read_end > limit.saturating_sub(prefix))
        {
            return Err(Code::Size);
        }
        self.layout.flash.lock(|cell| {
            cell.borrow_mut()
                .read(base + prefix + offset, data)
                .map_err(|_| Code::Flash)
        })
    }

    fn component(&self, image: Image) -> Component {
        match (self.layout.product, image) {
            (Product::Lite1, Image::Application) => Component::Lite1SecureApp,
            (Product::Lite1, Image::NetCore) => Component::Lite1SecureNetCore,
            (Product::LegacyAtslite, Image::Application) => Component::LegacyAtsliteApp,
            (Product::LegacyAtslite, Image::NetCore) => Component::LegacyAtsliteNetCore,
            (Product::Lite1, Image::Bootloader) => Component::Lite1SecureBootloader,
            (Product::LegacyAtslite, Image::Bootloader) => Component::LegacyAtsliteBootloader,
        }
    }
    async fn write_header(
        &mut self,
        image: Image,
        header: &[u8; firmware_image::DFU_HEADER_LEN],
    ) -> Result<(), Code> {
        use embedded_storage::nor_flash::NorFlash;

        if self.layout.product == Product::LegacyAtslite {
            return Ok(());
        }
        let base = self.region(image).0;
        self.layout.flash.lock(|cell| {
            let mut flash = cell.borrow_mut();
            dfu_region_writable(&mut *flash, self.layout.stage1_state)?;
            flash.write(base, header).map_err(|_| Code::Flash)
        })
    }

    async fn valid(&mut self, image: Image, size: u32) -> Result<(), Code> {
        let mut vectors = [0; 8];
        self.read(image, 0, &mut vectors).await?;
        let sp = u32::from_le_bytes(vectors[..4].try_into().map_err(|_| Code::Image)?);
        let reset = u32::from_le_bytes(vectors[4..].try_into().map_err(|_| Code::Image)?);
        let (ram, execution) = match image {
            Image::Application => (
                &self.layout.app_ram,
                &self.layout.app_banks[self.target_app as usize],
            ),
            Image::NetCore => (&self.layout.netcore_ram, &self.layout.netcore_active),
            Image::Bootloader => (&self.layout.app_ram, &self.layout.stage2),
        };
        let payload_start = execution
            .start
            .checked_add(self.prefix())
            .ok_or(Code::Image)?;
        let execution_end = payload_start.checked_add(size).ok_or(Code::Image)?;
        if firmware_image::valid_vectors(sp, reset, payload_start..execution_end, ram.clone()) {
            Ok(())
        } else {
            Err(Code::Image)
        }
    }

    async fn commit(&mut self, staged: Staged) -> Result<(), Code> {
        let netcore = staged
            .netcore
            .map(|size| {
                size.checked_next_multiple_of(4)
                    .and_then(|len| len.checked_add(self.prefix()))
                    .map(|len| (self.layout.netcore_stage.start, len))
                    .ok_or(Code::Image)
            })
            .transpose()?;
        self.layout.flash.lock(|cell| {
            let mut flash = cell.borrow_mut();
            if staged.bootloader.is_some() {
                better_boot::request_stage1_swap(
                    self.layout.stage1_state,
                    self.layout.boot_state,
                    &mut *flash,
                    PAGE_SIZE,
                )
                .map_err(|_| Code::Flash)?;
            }
            better_boot::write_ota_state(
                self.layout.boot_state,
                self.layout.boot_journal,
                &mut *flash,
                staged.app.map(|_| self.target_app),
                netcore,
                PAGE_SIZE,
            )
            .map_err(|_| Code::Flash)
        })
    }
}

pub(crate) static BLE_STARTED: Signal<CriticalSectionRawMutex, ()> = Signal::new();

/// Both trackers signal entry into the tracking loop after sensor setup.
pub static TRACKING_STARTED: Signal<CriticalSectionRawMutex, ()> = Signal::new();

/// A sensor failure before confirmation cancels the trial, even during the grace period.
pub static BOOT_FAILED: Signal<CriticalSectionRawMutex, ()> = Signal::new();

// Leave time for startup crashes in USB, BLE, or tracking to roll back the trial image.
const TRIAL_GRACE: Duration = Duration::from_secs(10);
const ROLLBACK_DELAY: Duration = Duration::from_secs(2);
const HOST_CONFIRM_TIMEOUT: Duration = Duration::from_secs(better_ota::HOST_CONFIRM_TIMEOUT_SECS);

type MarkBooted = fn(&mut Nvmc<'_>) -> Result<(), ()>;

#[embassy_executor::task]
pub async fn task(slots: FlashSlots, mark_booted: MarkBooted) -> ! {
    let app_slot = slots.app_slot();
    let flash = slots.layout.flash;
    let boot_state = slots.layout.boot_state;
    let manager = better_boot::BootStateManager::new(boot_state, slots.layout.boot_journal);
    let stage1_state = slots.layout.stage1_state;
    let running = slots.layout.running_app;
    let trial_open = || {
        let stage1_open = flash.lock(|cell| {
            !matches!(
                better_boot::stage1_state_confirmed(&mut *cell.borrow_mut(), stage1_state),
                Ok(true)
            )
        });
        let state = manager.read();
        stage1_open || state.active_slot != running || state.pending_slot != running
    };
    let trial = trial_open();
    let host_trial = manager.read().active_slot != running && better_ota::host_trial();
    let boot = core::cell::Cell::new(Boot::Starting);
    let approval = Signal::new();
    let (never, ()) = embassy_futures::join::join(
        ota_channel::run(
            slots,
            app_slot,
            Image::Application.bit() | Image::NetCore.bit() | Image::Bootloader.bit(),
            &boot,
            &approval,
        ),
        async {
            let ready = async {
                TRACKING_STARTED.wait().await;
                BLE_STARTED.wait().await;
                if trial {
                    Timer::after(TRIAL_GRACE).await;
                }
                if host_trial {
                    boot.set(Boot::AwaitingConfirmation);
                    approval.wait().await;
                }
            };
            let timeout = async {
                if host_trial {
                    Timer::after(HOST_CONFIRM_TIMEOUT).await;
                } else {
                    core::future::pending::<()>().await;
                }
            };
            match select(BOOT_FAILED.wait(), select(ready, timeout)).await {
                Either::First(()) => {
                    boot.set(Boot::Failed);
                    if trial {
                        Timer::after(ROLLBACK_DELAY).await;
                        cortex_m::peripheral::SCB::sys_reset();
                    }
                }
                Either::Second(Either::Second(())) => {
                    defmt::error!("Host confirmation timed out");
                    cortex_m::peripheral::SCB::sys_reset();
                }
                Either::Second(Either::First(())) => {
                    // Confirmation would overwrite DETACH on the same page during its reset delay.
                    if manager.is_dfu_requested() {
                        return;
                    }
                    if trial {
                        let result = flash.lock(|cell| mark_booted(&mut cell.borrow_mut()));
                        if result.is_err() || trial_open() {
                            defmt::error!("Boot confirmation failed");
                            cortex_m::peripheral::SCB::sys_reset();
                        }
                    }
                    boot.set(Boot::Confirmed);
                    record_netcore_version(flash, boot_state).await;
                }
            }
        },
    )
    .await;
    never
}

/// Stores the version the running net core reports in the stage2 state page. The bootloader
/// shows it in DFU mode and forgets it before it installs a different net core.
async fn record_netcore_version(
    flash: &'static embassy_sync::blocking_mutex::Mutex<
        embassy_sync::blocking_mutex::raw::NoopRawMutex,
        core::cell::RefCell<Nvmc<'static>>,
    >,
    boot_state: u32,
) {
    loop {
        let record = crate::ble::netcore::VERSION_RECORD.wait().await;
        let stored = flash.lock(|cell| {
            better_boot::store_netcore_version(
                boot_state,
                &mut *cell.borrow_mut(),
                &record,
                PAGE_SIZE,
            )
        });
        if stored.is_err() {
            defmt::warn!("[ota] failed to record the net-core version");
        }
    }
}
#[cfg(test)]
mod tests {
    use super::{Product, image_prefix};

    #[test]
    fn slot_prefix_applies_only_to_lite1() {
        assert_eq!(image_prefix(Product::Lite1), 512);
        assert_eq!(image_prefix(Product::LegacyAtslite), 0);
    }
}
