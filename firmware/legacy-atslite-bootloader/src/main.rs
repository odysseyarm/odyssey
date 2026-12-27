//! Stage2 bootloader for the legacy ATSlite: runs pending net core updates, picks the
//! application bank to boot, and serves USB DFU when asked to or when no application can boot.
//!
//! DFU writes an application image to the bank that is not active, and a net core or bootloader
//! image to the shared DFU region. Stage1 swaps a staged bootloader in on the next boot.

#![expect(
    unsafe_code,
    reason = "bootloader accesses linker-defined flash/SRAM and hardware registers"
)]
#![no_std]
#![no_main]

use core::cell::RefCell;
use core::sync::atomic::Ordering;

use better_boot::{BootState, BootStateManager, NetcoreVersionRecord, netcore_install};
use better_dfu::consts::DfuAttributes;
use better_dfu::{Control, DfuTarget, FirmwareWriter, ResetDeferred, usb_dfu};
use cortex_m_rt::exception;
#[cfg(feature = "defmt")]
use defmt_rtt as _;
use embassy_executor::Spawner;
use embassy_nrf::nvmc::{Nvmc, PAGE_SIZE};
use embassy_nrf::peripherals;
use embassy_nrf::usb::Driver;
use embassy_nrf::usb::vbus_detect::HardwareVbusDetect;
use embassy_sync::blocking_mutex::Mutex;
use embassy_time::{Duration, Timer};
use embassy_usb::{Builder, msos};
use embedded_storage::nor_flash::NorFlash;
use nrf5340_pcd::{PcdRegion, PcdStatusCode};
use odyssey_protocol::bootloader_diagnostics::{self, DfuReason};
use panic_probe as _;

embassy_nrf::bind_interrupts!(struct Irqs {
    USBD => embassy_nrf::usb::InterruptHandler<peripherals::USBD>;
    USBREGULATOR => embassy_nrf::usb::vbus_detect::InterruptHandler;
});

// App core DFU request flag in high RAM.
#[repr(C)]
struct AppDfuFlag {
    magic: u32,
    dfu_requested: u32,
}

const DEVICE_INTERFACE_GUIDS: &[&str] = &["{9B7AD93A-0A2C-43BF-A0D9-B2C071C30F9F}"];

const VERSION: [u32; 3] = odyssey_version::parse_cargo_version(env!("CARGO_PKG_VERSION"));

// The linker script maps this section to the last bytes of the stage2 flash region,
// where the application reads the installed bootloader version.
#[used]
#[unsafe(link_section = ".bootloader_info")]
static BOOTLOADER_INFO: bootloader_info::BootloaderInfo =
    bootloader_info::BootloaderInfo::new(env!("ODYSSEY_COMPONENT_VERSION"));
const BOOTLOADER_BCD_DEVICE: u16 = odyssey_version::firmware_bcd_device(VERSION[0]);
const SLOT_A: u8 = 0;
const SLOT_B: u8 = 1;
const APP_DFU_FLAG_MAGIC: u32 = 0xDF00B071;
const ERASED_WORD: u32 = 0xFFFF_FFFF;

include!(concat!(env!("OUT_DIR"), "/layout.rs"));

// PCD region for net core DFU, in the ICMSG shared SRAM (the app core's RX region).
const PCD_REGION_ADDR: u32 = ICMSG_RX.start;

// App DFU flag in high RAM, outside the PCD region.
const APP_DFU_FLAG_ADDR: u32 = LOCKED_RAM_START;

fn get_pcd_region() -> &'static PcdRegion {
    // SAFETY: this aligned SRAM range is reserved for PCD by both core layouts.
    unsafe { PcdRegion::at(PCD_REGION_ADDR as usize) }
}

/// Returns `false` while stage1 waits for the application to confirm a stage2 trial. The DFU
/// region then holds the stage2 that a revert copies back, so net-core and bootloader writes must
/// not touch it.
fn stage1_is_confirmed() -> bool {
    unsafe extern "C" {
        static __stage1_state_start: u32;
    }
    // SAFETY: Linker symbol points to aligned, readable stage-one state flash.
    let word = unsafe { core::ptr::read_volatile(&raw const __stage1_state_start) };
    better_boot::stage1_confirmed(word)
}

fn get_app_dfu_flag() -> &'static mut AppDfuFlag {
    // SAFETY: linker-reserved high SRAM is aligned and remains exclusively owned by app DFU flag
    // until reset.
    unsafe { &mut *(APP_DFU_FLAG_ADDR as *mut AppDfuFlag) }
}

/// Writes application banks and shared net-core/bootloader staging flash.
struct DualBankFlashWriter<'d> {
    flash: &'d Mutex<embassy_sync::blocking_mutex::raw::NoopRawMutex, RefCell<Nvmc<'d>>>,
    netcore_dfu_size: usize,
    app_stack_pointer: [u8; 4],
}

impl<'d> DualBankFlashWriter<'d> {
    fn new(
        flash: &'d Mutex<embassy_sync::blocking_mutex::raw::NoopRawMutex, RefCell<Nvmc<'d>>>,
    ) -> Self {
        Self {
            flash,
            netcore_dfu_size: 0,
            app_stack_pointer: [0xff; 4],
        }
    }

    /// Maps a DFU target to the flash bank to write. Identity: the DFU handler
    /// already picks the inactive bank.
    fn map_target(&self, target: DfuTarget) -> DfuTarget {
        match target {
            DfuTarget::NetCore => DfuTarget::NetCore,
            _ => target,
        }
    }

    fn get_bank_range(&self, target: DfuTarget) -> (usize, usize) {
        unsafe extern "C" {
            static __bootloader_app_a_start: u32;
            static __bootloader_app_a_end: u32;
            static __bootloader_app_b_start: u32;
            static __bootloader_app_b_end: u32;
            static __bootloader_dfu_region_start: u32;
            static __stage2_bootloader_start: u32;
            static __stage2_bootloader_end: u32;
            static __netcore_primary_start: u32;
            static __netcore_primary_end: u32;
        }

        // SAFETY: linker symbols mark valid flash bank and DFU region boundaries.
        unsafe {
            match target {
                DfuTarget::AppBankA => (
                    &__bootloader_app_a_start as *const u32 as usize,
                    &__bootloader_app_a_end as *const u32 as usize,
                ),
                DfuTarget::AppBankB => (
                    &__bootloader_app_b_start as *const u32 as usize,
                    &__bootloader_app_b_end as *const u32 as usize,
                ),
                DfuTarget::NetCore => {
                    // Net core DFU writes to the shared DFU region.
                    let start = &__bootloader_dfu_region_start as *const u32 as usize;
                    let end = start
                        + (&raw const __netcore_primary_end as usize
                            - &raw const __netcore_primary_start as usize);
                    (start, end)
                }
                DfuTarget::Bootloader => {
                    // Bootloader DFU writes to the shared DFU region, which stage1 swaps in.
                    let start = &__bootloader_dfu_region_start as *const u32 as usize;
                    let end = start
                        + (&raw const __stage2_bootloader_end as usize
                            - &raw const __stage2_bootloader_start as usize);
                    (start, end)
                }
            }
        }
    }
}

impl<'d> FirmwareWriter for DualBankFlashWriter<'d> {
    const WRITE_SIZE: usize = Nvmc::WRITE_SIZE;
    type Error = ();

    fn component_for_target(&self, target: DfuTarget) -> Option<firmware_image::Component> {
        Some(match target {
            DfuTarget::AppBankA | DfuTarget::AppBankB => {
                firmware_image::Component::LegacyAtsliteApp
            }
            DfuTarget::NetCore => firmware_image::Component::LegacyAtsliteNetCore,
            DfuTarget::Bootloader => firmware_image::Component::LegacyAtsliteBootloader,
        })
    }

    fn write_for_target(
        &mut self,
        target: DfuTarget,
        offset: usize,
        data: &[u8],
    ) -> Result<(), ()> {
        let actual_target = self.map_target(target);
        defmt::debug!(
            "DFU write: interface={:?}, actual_target={:?}",
            target,
            actual_target
        );

        if !matches!(actual_target, DfuTarget::AppBankA | DfuTarget::AppBankB)
            && !stage1_is_confirmed()
        {
            defmt::warn!(
                "Refusing write to {:?}: stage1 is not confirmed",
                actual_target
            );
            return Err(());
        }

        let (bank_start, bank_end) = self.get_bank_range(actual_target);

        if bank_start == 0 {
            defmt::error!("Invalid target for dual-bank write: {:?}", target);
            return Err(());
        }

        // Check relative lengths before adding the host-controlled offset, so a
        // wrapped address can never escape into another flash partition.
        let bank_len = bank_end - bank_start;
        if offset > bank_len || data.len() > bank_len - offset {
            defmt::error!(
                "Write would exceed bank boundary: offset={:#x}, len={}, end={:#x}",
                offset,
                data.len(),
                bank_end
            );
            return Err(());
        }
        let write_addr = bank_start + offset;

        defmt::debug!(
            "Writing {} bytes to {:?} at offset {:#x}",
            data.len(),
            target,
            write_addr
        );

        if target == DfuTarget::NetCore && offset == 0 {
            self.netcore_dfu_size = 0;
        }
        let is_app = matches!(actual_target, DfuTarget::AppBankA | DfuTarget::AppBankB);
        if offset == 0 && !is_app {
            clear_netcore_dfu_info(self.flash)?;
            let pcd = get_pcd_region();
            pcd.cmd.clear();
            pcd.status.clear();
        }
        let (write_addr, data) = if is_app && offset == 0 {
            self.app_stack_pointer
                .copy_from_slice(data.get(..4).ok_or(())?);
            // Keep partial banks unbootable across reset until the image hash is authenticated.
            (write_addr + 4, &data[4..])
        } else {
            (write_addr, data)
        };

        self.flash.lock(|flash_cell| {
            let mut flash = flash_cell.borrow_mut();
            if matches!(actual_target, DfuTarget::AppBankA | DfuTarget::AppBankB) {
                let requested_slot = if actual_target == DfuTarget::AppBankA {
                    SLOT_A
                } else {
                    SLOT_B
                };
                if get_boot_state_manager()
                    .update_slot(&mut *flash)
                    .map_err(|_| ())?
                    != requested_slot
                {
                    return Err(());
                }
            }

            // better-dfu appends chunks sequentially. A continuation inside a
            // page must preserve the bytes already written by earlier chunks.
            let page_start = (bank_start + offset).div_ceil(PAGE_SIZE) * PAGE_SIZE;
            let page_end = (write_addr + data.len()).div_ceil(PAGE_SIZE) * PAGE_SIZE;

            for page_addr in (page_start..page_end).step_by(PAGE_SIZE) {
                if let Err(_) = flash.erase(page_addr as u32, (page_addr + PAGE_SIZE) as u32) {
                    defmt::error!("Failed to erase page at {:#x}", page_addr);
                    return Err(());
                }
            }

            if let Err(_) = flash.write(write_addr as u32, data) {
                defmt::error!("Failed to write at {:#x}", write_addr);
                return Err(());
            }

            Ok(())
        })?;

        if target == DfuTarget::NetCore {
            self.netcore_dfu_size = offset + data.len();

            // Emit coarse progress into the shared diagnostic words.
            let pcd = get_pcd_region();
            pcd.status.reserved[0].store(self.netcore_dfu_size as u32, Ordering::Release);
            pcd.status.reserved[1].store(0x4E_5450, Ordering::Release); // 'NTP'
        }
        Ok(())
    }

    fn mark_updated_for_target(&mut self, target: DfuTarget) -> Result<(), ()> {
        defmt::info!(
            "Marking {:?} as updated (direct XIP, no swap needed)",
            target
        );

        // The bank written last is preferred on the next boot.
        let actual_target = self.map_target(target);
        let target_slot = match actual_target {
            DfuTarget::AppBankA => SLOT_A,
            DfuTarget::AppBankB => SLOT_B,
            DfuTarget::NetCore => {
                defmt::info!(
                    "Setting netcore DFU pending via PCD, size: {}",
                    self.netcore_dfu_size
                );

                unsafe extern "C" {
                    static __bootloader_dfu_region_start: u32;
                }
                // SAFETY: linker symbol identifies start of DFU flash partition.
                let dfu_addr = unsafe { &__bootloader_dfu_region_start as *const u32 as u32 };

                // The RAM copy covers a soft reset.
                let pcd = get_pcd_region();
                pcd.status.clear();
                pcd.cmd.set_update(dfu_addr, self.netcore_dfu_size as u32);
                // Round the size up to a whole page for the net core copy.
                let padded = (self.netcore_dfu_size + PAGE_SIZE - 1) & !(PAGE_SIZE - 1);
                pcd.status.reserved[0].store(padded as u32, Ordering::Release);
                pcd.status.reserved[1].store(0x4E_54_44, Ordering::Release); // 'NTD'
                defmt::info!(
                    "PCD command set in RAM: addr={:#x}, size={} (padded {})",
                    dfu_addr,
                    self.netcore_dfu_size,
                    padded
                );

                // The flash copy survives the USB reset the host issues next.
                if let Err(_) =
                    persist_netcore_dfu_info(self.flash, dfu_addr, self.netcore_dfu_size as u32)
                {
                    defmt::warn!("Failed to persist netcore DFU info to flash");
                } else {
                    defmt::info!("Netcore DFU info written to flash for persistence across reset");
                }

                return Ok(());
            }
            DfuTarget::Bootloader => {
                defmt::info!("Bootloader DFU completed, marking for swap via stage1");
                // The DFU region already holds the new bootloader. SWAP_MAGIC in
                // stage1_state makes stage1 swap it in on the next boot.

                unsafe extern "C" {
                    static __stage1_state_start: u32;
                    static __bootloader_state_start: u32;
                }

                self.flash.lock(|flash_cell| {
                    better_boot::request_stage1_swap(
                        &raw const __stage1_state_start as u32,
                        &raw const __bootloader_state_start as u32,
                        &mut *flash_cell.borrow_mut(),
                        PAGE_SIZE as u32,
                    )
                    .map_err(|_| defmt::error!("Failed to mark stage1 state for bootloader swap"))
                })?;

                return Ok(());
            }
        };

        self.flash.lock(|flash_cell| {
            let mut flash = flash_cell.borrow_mut();
            let (bank_start, bank_end) = self.get_bank_range(actual_target);
            // SAFETY: the reset vector lies inside the linker-defined application bank.
            let reset = unsafe { ((bank_start + 4) as *const u32).read_volatile() };
            if !better_boot::valid_vectors(
                bank_start..bank_end,
                u32::from_le_bytes(self.app_stack_pointer),
                reset,
            ) {
                return Err(());
            }
            flash
                .write(bank_start as u32, &self.app_stack_pointer)
                .map_err(|_| ())?;
            get_boot_state_manager()
                .mark_bank_updated(&mut *flash, target_slot, PAGE_SIZE as u32)
                .map_err(|_| ())
        })
    }
}

/// Selects a valid application bank and persists its boot decision.
///
/// Returns DFU recovery when no bank is bootable or journal persistence fails.
fn select_boot_bank(
    flash: &Mutex<embassy_sync::blocking_mutex::raw::NoopRawMutex, RefCell<Nvmc<'_>>>,
) -> (Option<usize>, &'static str, BootState, Option<DfuReason>) {
    unsafe extern "C" {
        static __bootloader_app_a_start: u32;
        static __bootloader_app_a_end: u32;
        static __bootloader_app_b_start: u32;
        static __bootloader_app_b_end: u32;
    }

    let bank_a_start = &raw const __bootloader_app_a_start as usize;
    let bank_a_end = &raw const __bootloader_app_a_end as usize;
    let bank_b_start = &raw const __bootloader_app_b_start as usize;
    let bank_b_end = &raw const __bootloader_app_b_end as usize;
    // SAFETY: Linker symbols delimit readable, aligned application vector tables.
    let bank_a_sp = unsafe { core::ptr::read_volatile(bank_a_start as *const u32) };
    // SAFETY: Reset vector is second aligned word inside bank A.
    let bank_a_reset = unsafe { core::ptr::read_volatile((bank_a_start + 4) as *const u32) };
    // SAFETY: Linker symbols delimit readable, aligned application vector tables.
    let bank_b_sp = unsafe { core::ptr::read_volatile(bank_b_start as *const u32) };
    // SAFETY: Reset vector is second aligned word inside bank B.
    let bank_b_reset = unsafe { core::ptr::read_volatile((bank_b_start + 4) as *const u32) };
    let bank_a_valid =
        better_boot::valid_vectors(bank_a_start..bank_a_end, bank_a_sp, bank_a_reset);
    let bank_b_valid =
        better_boot::valid_vectors(bank_b_start..bank_b_end, bank_b_sp, bank_b_reset);

    defmt::info!(
        "Bank A: addr={:#x}, sp={:#x}, reset={:#x}, valid={}",
        bank_a_start,
        bank_a_sp,
        bank_a_reset,
        bank_a_valid
    );
    defmt::info!(
        "Bank B: addr={:#x}, sp={:#x}, reset={:#x}, valid={}",
        bank_b_start,
        bank_b_sp,
        bank_b_reset,
        bank_b_valid
    );

    let result = flash.lock(|flash_cell| {
        let mut flash = flash_cell.borrow_mut();
        get_boot_state_manager().prepare_boot(
            &mut *flash,
            [bank_a_valid, bank_b_valid],
            PAGE_SIZE as u32,
        )
    });
    let mut failure = None;
    let slot = match result {
        Ok(slot) => Some(slot),
        Err(error) => {
            defmt::error!("Failed to prepare boot; entering DFU recovery");
            failure = Some(match error {
                better_boot::DirectXipError::NoValidImage => DfuReason::NoApp,
                _ => DfuReason::BootState,
            });
            None
        }
    };
    let state = read_boot_state(flash);
    let (offset, name) = match slot {
        Some(SLOT_A) => (Some(bank_a_start), "Bank A"),
        Some(SLOT_B) => (Some(bank_b_start), "Bank B"),
        Some(_) => unreachable!(),
        None => {
            defmt::warn!("No bootable bank; entering DFU recovery");
            if state.active_slot == SLOT_B {
                (None, "Bank B (DFU)")
            } else {
                (None, "Bank A (DFU)")
            }
        }
    };
    (offset, name, state, failure)
}

/// Returns whether the state partition requests DFU.
fn check_dfu_state(
    flash: &Mutex<embassy_sync::blocking_mutex::raw::NoopRawMutex, RefCell<Nvmc<'_>>>,
) -> bool {
    unsafe extern "C" {
        static __bootloader_state_start: u32;
    }

    // SAFETY: linker symbol points to reserved boot-state flash page.
    let state_addr = unsafe { &__bootloader_state_start as *const u32 as usize };

    // Read the state partition to check for DFU detach marker
    // Embassy-boot state format:
    // - 0xFFFFFFFF = Erased (no state) - boot normally
    // - 0xD0D0D0D0 = BOOT_MAGIC - boot normally
    // - 0xF0F0F0F0 = SWAP_MAGIC - enter DFU mode
    flash.lock(|flash_cell| {
        let _flash = flash_cell.borrow();
        // SAFETY: linker-reserved state word is readable flash and remains mapped.
        let state_word = unsafe { core::ptr::read_volatile(state_addr as *const u32) };
        // SAFETY: boot state was written in fixed layout immediately after its marker word.
        let state_struct = unsafe {
            core::ptr::read_volatile((state_addr + size_of::<u32>()) as *const BootState)
        };

        defmt::info!(
            "Boot state word: {:#010x}, active={}, pending={}, attempts={}",
            state_word,
            state_struct.active_slot,
            state_struct.pending_slot,
            state_struct.boot_counter
        );

        // Enter DFU only if explicitly requested.
        state_word == better_boot::SWAP_MAGIC
    })
}

fn get_boot_state_manager() -> BootStateManager {
    unsafe extern "C" {
        static __bootloader_state_start: u32;
        static __bootloader_journal_start: u32;
    }
    // SAFETY: Linker symbols identify aligned state and journal flash regions.
    let state_addr = unsafe { &__bootloader_state_start as *const u32 as u32 };
    let journal_addr = unsafe { &__bootloader_journal_start as *const u32 as u32 };
    BootStateManager::new(state_addr, journal_addr)
}

fn read_boot_state(
    _flash: &Mutex<embassy_sync::blocking_mutex::raw::NoopRawMutex, RefCell<Nvmc<'_>>>,
) -> BootState {
    get_boot_state_manager().read()
}

fn write_boot_state(
    flash: &Mutex<embassy_sync::blocking_mutex::raw::NoopRawMutex, RefCell<Nvmc<'_>>>,
    state: &BootState,
) -> Result<(), ()> {
    let manager = get_boot_state_manager();
    flash.lock(|flash_cell| {
        let mut flash = flash_cell.borrow_mut();
        manager
            .write_boot_state(&mut *flash, state, PAGE_SIZE as u32)
            .map_err(|_| ())
    })
}

fn snapshot_state_words() -> (u32, BootState) {
    let manager = get_boot_state_manager();
    let flag_word = manager.read_magic();
    let state = manager.read();
    (flag_word, state)
}

fn rewrite_state_page_with_netcore(
    flash: &Mutex<embassy_sync::blocking_mutex::raw::NoopRawMutex, RefCell<Nvmc<'_>>>,
    flag_word: u32,
    state: BootState,
    netcore_info: Option<(u32, u32)>,
    attempts: u32,
    keep_netcore_version: bool,
) -> Result<(), ()> {
    unsafe extern "C" {
        static __bootloader_state_start: u32;
    }

    // SAFETY: linker symbol points to reserved writable boot-state flash page.
    let state_addr = unsafe { &__bootloader_state_start as *const u32 as usize };

    flash.lock(|flash_cell| {
        let mut flash = flash_cell.borrow_mut();
        let page_start = state_addr & !(PAGE_SIZE - 1);
        let page_end = page_start + PAGE_SIZE;

        // Only a copy of a new net core makes the recorded version stale.
        let netcore_version = if keep_netcore_version {
            NetcoreVersionRecord::load(&mut *flash, state_addr as u32).map_err(|_| ())?
        } else {
            NetcoreVersionRecord::unknown()
        };
        flash
            .erase(page_start as u32, page_end as u32)
            .map_err(|_| ())?;

        let flag_bytes = flag_word.to_le_bytes();
        flash
            .write(state_addr as u32, &flag_bytes)
            .map_err(|_| ())?;

        let state_bytes = state.as_bytes();
        flash
            .write((state_addr + size_of::<u32>()) as u32, state_bytes)
            .map_err(|_| ())?;

        let (magic, addr, size) = if let Some((addr, size)) = netcore_info {
            (netcore_install::TAG, addr, size)
        } else {
            (ERASED_WORD, ERASED_WORD, ERASED_WORD)
        };

        flash
            .write(
                (state_addr + netcore_install::TAG_OFFSET) as u32,
                &magic.to_le_bytes(),
            )
            .map_err(|_| ())?;
        flash
            .write(
                (state_addr + netcore_install::ADDRESS_OFFSET) as u32,
                &addr.to_le_bytes(),
            )
            .map_err(|_| ())?;
        flash
            .write(
                (state_addr + netcore_install::SIZE_OFFSET) as u32,
                &size.to_le_bytes(),
            )
            .map_err(|_| ())?;
        flash
            .write(
                (state_addr + netcore_install::ATTEMPTS_OFFSET) as u32,
                &attempts.to_le_bytes(),
            )
            .map_err(|_| ())?;
        netcore_version
            .restore(&mut *flash, state_addr as u32)
            .map_err(|_| ())?;

        Ok(())
    })
}

/// The net-core version the application last recorded, unknown when the record is erased or a
/// net core copy started since.
fn stored_netcore_version(
    flash: &Mutex<embassy_sync::blocking_mutex::raw::NoopRawMutex, RefCell<Nvmc<'_>>>,
) -> NetcoreVersionRecord {
    // SAFETY: Linker script defines the boot-state flash partition.
    unsafe extern "C" {
        static __bootloader_state_start: u32;
    }
    // SAFETY: The linker symbol points to the boot-state flash partition.
    let state_addr = unsafe { &__bootloader_state_start as *const u32 as u32 };
    flash
        .lock(|cell| NetcoreVersionRecord::load(&mut *cell.borrow_mut(), state_addr))
        .unwrap_or(NetcoreVersionRecord::unknown())
}

fn clear_netcore_dfu_info(
    flash: &Mutex<embassy_sync::blocking_mutex::raw::NoopRawMutex, RefCell<Nvmc<'_>>>,
) -> Result<(), ()> {
    let (flag_word, state) = snapshot_state_words();
    rewrite_state_page_with_netcore(flash, flag_word, state, None, ERASED_WORD, true)
}

fn persist_netcore_dfu_info(
    flash: &Mutex<embassy_sync::blocking_mutex::raw::NoopRawMutex, RefCell<Nvmc<'_>>>,
    dfu_addr: u32,
    dfu_size: u32,
) -> Result<(), ()> {
    let (flag_word, state) = snapshot_state_words();
    rewrite_state_page_with_netcore(
        flash,
        flag_word,
        state,
        Some((dfu_addr, dfu_size)),
        ERASED_WORD,
        true,
    )
}

/// Records how many times the copy has been started for the persisted command.
fn persist_netcore_copy_attempt(
    flash: &Mutex<embassy_sync::blocking_mutex::raw::NoopRawMutex, RefCell<Nvmc<'_>>>,
    dfu_addr: u32,
    dfu_size: u32,
    attempts: u32,
) -> Result<(), ()> {
    let (flag_word, state) = snapshot_state_words();
    rewrite_state_page_with_netcore(
        flash,
        flag_word,
        state,
        Some((dfu_addr, dfu_size)),
        attempts,
        false,
    )
}

/// Feeds the watchdog every 30 s.
#[embassy_executor::task]
async fn watchdog_feeder(mut wdt_handle: embassy_nrf::wdt::WatchdogHandle) {
    use embassy_time::{Duration, Timer};

    defmt::info!("Watchdog feeder task started (feeding every 30s)");

    loop {
        wdt_handle.feed();
        Timer::after(Duration::from_secs(30)).await;
    }
}

#[embassy_executor::main]
async fn main(spawner: Spawner) -> ! {
    let p = embassy_nrf::init(Default::default());

    defmt::info!("Starting bootloader");

    // 60 s watchdog for DFU operations. It keeps running in the app, which must feed it.
    let mut wdt_config = embassy_nrf::wdt::Config::default();
    wdt_config.timeout_ticks = 32768 * 60; // 60 second timeout
    wdt_config.action_during_sleep = embassy_nrf::wdt::SleepConfig::Run;
    wdt_config.action_during_debug_halt = embassy_nrf::wdt::HaltConfig::Pause;
    let (_wdt, [wdt_handle]) = match embassy_nrf::wdt::Watchdog::try_new(p.WDT0, wdt_config) {
        Ok(wdt) => wdt,
        Err(_) => {
            defmt::error!("Failed to initialize watchdog");
            cortex_m::peripheral::SCB::sys_reset();
        }
    };

    spawner.spawn(watchdog_feeder(wdt_handle).expect("Failed to spawn watchdog feeder"));

    let flash = Mutex::new(RefCell::new(Nvmc::new(p.NVMC)));

    // Debug aid: uncomment to always start the network core.
    // {
    //     defmt::info!("[DEBUG] Starting network core for debugging");
    //     use embassy_nrf::pac::reset::vals::Forceoff;
    //     use embassy_nrf::pac::spu::vals;

    //     unsafe {
    //         // Configure SPU to allow network core access
    //         let spu = embassy_nrf::pac::SPU_S;

    //         // Configure EXTDOMAIN[0] for network core access
    //         spu.extdomain(0).perm().write(|w| {
    //             w.set_securemapping(vals::ExtdomainPermSecuremapping::NON_SECURE);
    //         });

    //         // Erratum 161 workaround
    //         (0x50005618 as *mut u32).write_volatile(1);

    //         // Release network core reset
    //         embassy_nrf::pac::RESET_S
    //             .network()
    //             .forceoff()
    //             .write(|w| w.set_forceoff(Forceoff::RELEASE));

    //         // Delay 5us (at 64MHz)
    //         cortex_m::asm::delay(5 * 64);

    //         // Hold
    //         embassy_nrf::pac::RESET_S
    //             .network()
    //             .forceoff()
    //             .write(|w| w.set_forceoff(Forceoff::HOLD));

    //         // Delay 1us (at 64MHz)
    //         cortex_m::asm::delay(1 * 64);

    //         // Release again
    //         embassy_nrf::pac::RESET_S
    //             .network()
    //             .forceoff()
    //             .write(|w| w.set_forceoff(Forceoff::RELEASE));

    //         // Clear erratum workaround
    //         (0x50005618 as *mut u32).write_volatile(0);
    //     }
    //     defmt::info!("[DEBUG] Network core started for debugging");
    // }
    // embassy_time::Timer::after(embassy_time::Duration::from_millis(5000)).await;

    // Read any status the netcore bootloader left, then restore the RAM command from flash.
    let pcd = get_pcd_region();

    if pcd.status.is_valid() {
        if let Some(status) = pcd.status.get_status() {
            defmt::info!("PCD status from previous net DFU: {}", status as u32);
            if matches!(status, PcdStatusCode::Success | PcdStatusCode::AppConfirmed) {
                if let Err(_) = clear_netcore_dfu_info(&flash) {
                    defmt::warn!("Failed to clear persisted netcore DFU info after status");
                }
                pcd.cmd.clear();
                pcd.status.clear();
            } else if matches!(
                status,
                PcdStatusCode::FailedCopy | PcdStatusCode::FailedVerify
            ) {
                pcd.status.clear();
            }
        }
    }

    // The RAM command is lost on a hard reset. Flash keeps a copy.
    if !pcd.cmd.is_valid() {
        unsafe {
            unsafe extern "C" {
                static __bootloader_state_start: u32;
            }
            let state_addr = &__bootloader_state_start as *const u32 as usize;
            let netcore_magic =
                core::ptr::read_volatile((state_addr + netcore_install::TAG_OFFSET) as *const u32);

            if netcore_magic == netcore_install::TAG {
                let dfu_addr = core::ptr::read_volatile(
                    (state_addr + netcore_install::ADDRESS_OFFSET) as *const u32,
                );
                let dfu_size = core::ptr::read_volatile(
                    (state_addr + netcore_install::SIZE_OFFSET) as *const u32,
                );

                defmt::info!(
                    "Found netcore DFU in flash: addr={:#x}, size={}",
                    dfu_addr,
                    dfu_size
                );
                pcd.status.clear();
                pcd.cmd.set_update(dfu_addr, dfu_size);
            }
        }
    }

    defmt::info!(
        "PCD region: magic={:#x}, addr={:#x}, size={}",
        unsafe { core::ptr::read_volatile(&pcd.cmd.magic as *const _ as *const u32) },
        pcd.cmd.get_image_addr(),
        pcd.cmd.get_image_size()
    );

    // A command nothing has answered yet is pending, whether or not the net core
    // bootloader has written a status. Terminal statuses were settled above.
    let mut netcore_dfu_pending = pcd.copy_pending();
    // The staging area holds stage1's revert copy of stage2 until stage1 is confirmed, so the
    // command cannot point at a net core.
    if netcore_dfu_pending && !stage1_is_confirmed() {
        defmt::warn!("Dropping staged net core: stage1 is not confirmed");
        let _ = clear_netcore_dfu_info(&flash);
        pcd.cmd.clear();
        pcd.status.clear();
        netcore_dfu_pending = false;
    }

    if netcore_dfu_pending {
        defmt::info!("PCD command VALID - will start netcore bootloader");
    } else {
        defmt::info!("PCD command INVALID - skipping netcore DFU");
    }

    // A copy that never reports back is retried a few times, then abandoned: the
    // pending command survives power cycles, so an unbounded retry would trap the
    // unit before DFU. Giving up enters DFU so the update can be run again.
    let mut netcore_gave_up = false;
    let mut netcore_failure = None;
    if netcore_dfu_pending {
        let stored_attempts = unsafe {
            unsafe extern "C" {
                static __bootloader_state_start: u32;
            }
            let state_addr = &__bootloader_state_start as *const u32 as usize;
            core::ptr::read_volatile((state_addr + netcore_install::ATTEMPTS_OFFSET) as *const u32)
        };
        match nrf5340_pcd::next_copy_attempt(stored_attempts) {
            Some(attempt) => {
                defmt::info!(
                    "Net core copy attempt {}/{}",
                    attempt,
                    nrf5340_pcd::MAX_COPY_ATTEMPTS
                );
                if persist_netcore_copy_attempt(
                    &flash,
                    pcd.cmd.get_image_addr(),
                    pcd.cmd.get_image_size(),
                    attempt,
                )
                .is_err()
                {
                    defmt::warn!("Failed to persist the net core copy attempt count");
                }
            }
            None => {
                defmt::error!(
                    "Net core copy abandoned after {} attempts",
                    nrf5340_pcd::MAX_COPY_ATTEMPTS
                );
                if clear_netcore_dfu_info(&flash).is_err() {
                    defmt::warn!("Failed to clear persisted netcore DFU info");
                }
                pcd.cmd.clear();
                pcd.status.clear();
                netcore_dfu_pending = false;
                netcore_gave_up = true;
                netcore_failure = Some(DfuReason::NetcoreFailed);
            }
        }
    }

    // Run the netcore bootloader for a pending update.
    if netcore_dfu_pending && stage1_is_confirmed() {
        defmt::info!("Network core DFU pending, starting network core bootloader");
        use embassy_nrf::pac::reset::vals::Forceoff;
        use embassy_nrf::pac::spu::vals;

        unsafe {
            let spu = embassy_nrf::pac::SPU_S;

            // Open all flash to the net core (app + net)
            const NUM_FLASH_REGIONS: usize = 64;
            for i in 0..NUM_FLASH_REGIONS {
                spu.flashregion(i).perm().write(|w| {
                    w.set_read(true);
                    w.set_write(true);
                    w.set_execute(true);
                    w.set_secattr(false);
                    w.set_lock(false);
                });
            }

            // EXTDOMAIN for net core
            spu.extdomain(0).perm().write(|w| {
                w.set_securemapping(vals::ExtdomainPermSecuremapping::NonSecure);
                w.set_lock(false);
            });

            // Open ICMSG SRAM regions
            const RAM_REGION_SIZE: usize = 8 * 1024;
            const RAM_BASE: u32 = 0x20000000;
            let icmsg_rx_start_region = (ICMSG_RX.start - RAM_BASE) as usize / RAM_REGION_SIZE;
            let icmsg_rx_end_region = (ICMSG_RX.end - RAM_BASE) as usize / RAM_REGION_SIZE;
            let icmsg_tx_start_region = (ICMSG_TX.start - RAM_BASE) as usize / RAM_REGION_SIZE;
            let icmsg_tx_end_region = (ICMSG_TX.end - RAM_BASE) as usize / RAM_REGION_SIZE;

            for i in icmsg_rx_start_region..icmsg_rx_end_region {
                spu.ramregion(i).perm().write(|w| {
                    w.set_read(true);
                    w.set_write(true);
                    w.set_execute(false);
                    w.set_secattr(false);
                    w.set_lock(false);
                });
            }
            for i in icmsg_tx_start_region..icmsg_tx_end_region {
                spu.ramregion(i).perm().write(|w| {
                    w.set_read(true);
                    w.set_write(true);
                    w.set_execute(false);
                    w.set_secattr(false);
                    w.set_lock(false);
                });
            }

            cortex_m::asm::dsb();
            cortex_m::asm::isb();

            // Erratum 161
            (0x50005618 as *mut u32).write_volatile(1);
            embassy_nrf::pac::RESET_S
                .network()
                .forceoff()
                .write(|w| w.set_forceoff(Forceoff::Release));
            cortex_m::asm::delay(5 * 64);
            embassy_nrf::pac::RESET_S
                .network()
                .forceoff()
                .write(|w| w.set_forceoff(Forceoff::Hold));
            cortex_m::asm::delay(1 * 64);
            embassy_nrf::pac::RESET_S
                .network()
                .forceoff()
                .write(|w| w.set_forceoff(Forceoff::Release));
            (0x50005618 as *mut u32).write_volatile(0);
        }
        defmt::info!("Network core bootloader started");

        // The net core reports its own copy failures, so this only bounds a net
        // core that never answers. The 30 s limit assumes a copy of about 10 s, which is
        // estimated, not measured. Raise it if a good install is cut off.
        let poll = async {
            let mut ticks: u32 = 0;
            const MAX_TICKS: u32 = 300; // 30 s at 100 ms per tick
            loop {
                // The status word survives a reset while its magic does not, so a
                // stale terminal code from an earlier update must not end the wait.
                let status = if pcd.status.is_valid() {
                    pcd.status.get_status()
                } else {
                    None
                };
                if let Some(status) = status {
                    defmt::info!("Netcore DFU status from net bootloader: {}", status as u32);
                    if status == PcdStatusCode::Success {
                        if let Err(_) = clear_netcore_dfu_info(&flash) {
                            defmt::warn!("Failed to clear persisted netcore DFU info after status");
                        }
                        pcd.cmd.clear();
                        pcd.status.clear();
                        netcore_dfu_pending = false;
                        break;
                    }
                    if matches!(
                        status,
                        PcdStatusCode::FailedCopy | PcdStatusCode::FailedVerify
                    ) {
                        // The destination may be half-written. The staged image and command stay
                        // so the next boot retries; the attempt limit ends in DFU.
                        defmt::error!("Netcore copy failed - resetting to retry");
                        pcd.status.clear();
                        cortex_m::peripheral::SCB::sys_reset();
                    }
                }

                // No answer in time: reset and retry on the next boot.
                if ticks >= MAX_TICKS {
                    defmt::error!(
                        "Netcore DFU taking too long (>30 s) - resetting to retry on next boot"
                    );
                    cortex_m::peripheral::SCB::sys_reset();
                }

                if ticks % 10 == 0 {
                    let magic = unsafe {
                        core::ptr::read_volatile(&pcd.status.magic as *const _ as *const u32)
                    };
                    let raw_status = unsafe {
                        core::ptr::read_volatile(&pcd.status.status as *const _ as *const u32)
                    };
                    defmt::info!(
                        "Waiting for netcore DFU status... ticks={}/{} magic={:#x} raw_status={:#x}",
                        ticks,
                        MAX_TICKS,
                        magic,
                        raw_status
                    );
                }
                Timer::after(Duration::from_millis(100)).await;
                ticks += 1;
            }
        };
        poll.await;
    }

    // Check locked RAM flag set by runtime detach to force DFU entry.
    let mut ram_dfu_request = false;
    let app_dfu_flag = get_app_dfu_flag();
    if app_dfu_flag.magic == APP_DFU_FLAG_MAGIC && app_dfu_flag.dfu_requested != 0 {
        ram_dfu_request = true;
        app_dfu_flag.dfu_requested = 0;
        defmt::info!("DFU requested via RAM flag");
    }

    // If netcore DFU is pending via PCD, do not enter app DFU even if SWAP_MAGIC is set.
    let mut dfu_flagged = check_dfu_state(&flash);
    let mut should_enter_dfu = ram_dfu_request || dfu_flagged || netcore_gave_up;
    if netcore_dfu_pending && should_enter_dfu {
        defmt::info!("Clearing app DFU request because netcore DFU is pending");
        should_enter_dfu = false;
        ram_dfu_request = false;
        dfu_flagged = false;
        // Clear SWAP_MAGIC, otherwise every boot lands in DFU.
        let mut state = read_boot_state(&flash);
        state.boot_counter = 0;
        let _ = write_boot_state(&flash, &state);
    }
    defmt::info!(
        "DFU decision: should_enter_dfu={} netcore_dfu_pending={}",
        should_enter_dfu,
        netcore_dfu_pending
    );

    // A session that writes firmware starts from the confirmed application. An update still
    // waiting for its trial would use it up here, and its bank could not be written.
    if should_enter_dfu
        && flash
            .lock(|cell| {
                get_boot_state_manager().cancel_update(&mut *cell.borrow_mut(), PAGE_SIZE as u32)
            })
            .is_err()
    {
        defmt::warn!("Failed to cancel the pending application update");
    }
    let (boot_offset, boot_bank_name, _, boot_failure) = select_boot_bank(&flash);
    if boot_offset.is_none() {
        should_enter_dfu = true;
    }
    // Listed by what the host can act on first: a broken net core update, then a request
    // that was honoured, then why no application would boot.
    let dfu_reason = netcore_failure
        .or(ram_dfu_request.then_some(DfuReason::Detach))
        .or(dfu_flagged.then_some(DfuReason::Flagged))
        .or(boot_failure)
        .unwrap_or(DfuReason::NoApp);

    // The application confirms this bootloader to stage1 once it has booted
    // (`better_boot::confirm_stage1`), so a stage2 that cannot start one is reverted at the next
    // reset, and one sitting in DFU only then.

    if should_enter_dfu {
        defmt::info!("DFU mode");

        defmt::info!("Creating USB driver with VBUS detect");
        let driver = Driver::new(p.USBD, Irqs, HardwareVbusDetect::new(Irqs));
        defmt::info!("USB driver created");
        // Serial derived from FICR, so the host can tell two units apart while
        // in DFU.
        static SERIAL_BUF: static_cell::ConstStaticCell<[u8; 12]> =
            static_cell::ConstStaticCell::new([0; 12]);
        let serial_buf = SERIAL_BUF.take();
        let ficr = embassy_nrf::pac::FICR;
        let low = ficr.info().deviceid(0).read().to_le_bytes();
        let high = ficr.info().deviceid(1).read().to_le_bytes();
        let id_bytes = [low[0], low[1], low[2], low[3], high[0], high[1]];
        for (i, &b) in id_bytes.iter().enumerate() {
            const HEX: &[u8; 16] = b"0123456789abcdef";
            serial_buf[i * 2] = HEX[(b >> 4) as usize];
            serial_buf[i * 2 + 1] = HEX[(b & 0xf) as usize];
        }
        // SAFETY: serial_buf contains only ASCII hex digits.
        let serial = unsafe { core::str::from_utf8_unchecked(serial_buf) };

        // Own product id so the host can tell the bootloader from the
        // application without opening the device, which also frees bcdDevice to
        // carry this bootloader's version. The application's id plus 0x10.
        let mut config = embassy_usb::Config::new(0x1915, 0x5220);
        config.manufacturer = Some("Odyssey Arm");
        config.product = Some("USB-DFU Bootloader");
        config.serial_number = Some(serial);
        config.device_release = BOOTLOADER_BCD_DEVICE;

        let mut config_descriptor = [0; 256];
        let mut bos_descriptor = [0; 256];
        let mut msos_descriptor = [0; 512];
        let mut control_buf = [0; 4096];

        defmt::info!("Creating DFU control with dual-bank and network core support");

        // The active bank decides which download alt is offered: the inactive
        // one (Bank B when A is active, and the reverse).
        let active_bank_is_a = boot_bank_name.starts_with("Bank A");
        defmt::info!("Active bank for DFU: {}", boot_bank_name);

        let netcore_record = stored_netcore_version(&flash);
        let dual_bank_writer = DualBankFlashWriter::new(&flash);

        let mut state = Control::new(
            dual_bank_writer,
            DfuAttributes::CAN_DOWNLOAD | DfuAttributes::WILL_DETACH,
            ResetDeferred,
            active_bank_is_a,
        );
        state.set_firmware_version(env!("ODYSSEY_COMPONENT_VERSION"));
        state.set_bootloader_label(concat!("BOOTLOADER ", env!("ODYSSEY_COMPONENT_VERSION")));
        state.set_diagnostic_strings([
            (
                bootloader_diagnostics::NETCORE_VERSION_INDEX,
                netcore_record.version().unwrap_or(""),
            ),
            (
                bootloader_diagnostics::DFU_REASON_INDEX,
                dfu_reason.as_str(),
            ),
        ]);

        let mut builder = Builder::new(
            driver,
            config,
            &mut config_descriptor,
            &mut bos_descriptor,
            &mut msos_descriptor,
            &mut control_buf,
        );

        // MSOS headers make Windows assign the WinUSB driver automatically
        // instead of by hand with a tool like Zadig. They have to be at device
        // level, and for a composite device at function level too.
        builder.msos_descriptor(msos::windows_version::WIN8_1, 2);
        builder.msos_feature(msos::CompatibleIdFeatureDescriptor::new("WINUSB", ""));
        builder.msos_feature(msos::RegistryPropertyFeatureDescriptor::new(
            "DeviceInterfaceGUIDs",
            msos::PropertyData::RegMultiSz(DEVICE_INTERFACE_GUIDS),
        ));

        usb_dfu::<_, _, _, 4096>(&mut builder, &mut state, |func| {
            // Function-level headers matter only for a composite device.
            func.msos_feature(msos::CompatibleIdFeatureDescriptor::new("WINUSB", ""));
            func.msos_feature(msos::RegistryPropertyFeatureDescriptor::new(
                "DeviceInterfaceGUIDs",
                msos::PropertyData::RegMultiSz(DEVICE_INTERFACE_GUIDS),
            ));
        });

        let mut dev = builder.build();

        defmt::info!("USB device built, starting run loop");
        embassy_futures::join::join(dev.run(), better_dfu::run_reset()).await;
    }
    let Some(boot_offset) = boot_offset else {
        loop {
            cortex_m::asm::wfi();
        }
    };

    // Never boot the app while a net core DFU is still updating.
    {
        let pcd = get_pcd_region();
        if let Some(status) = pcd.status.get_status() {
            if status == PcdStatusCode::Updating {
                defmt::error!("CRITICAL: Netcore DFU still updating before app boot - resetting!");
                cortex_m::asm::dsb();
                cortex_m::peripheral::SCB::sys_reset();
            }
        }
    }

    // The app starts the network core itself. Leaving it running would initialize it twice.
    {
        use embassy_nrf::pac::reset::vals::Forceoff;

        defmt::info!("Stopping network core before booting app");
        embassy_nrf::pac::RESET_S
            .network()
            .forceoff()
            .write(|w| w.set_forceoff(Forceoff::Hold));
        defmt::info!("Network core stopped");
    }

    // Locked RAM is made read-only so the app cannot tamper with it.
    {
        unsafe extern "C" {
            static __locked_ram_start: u32;
            static __locked_ram_end: u32;
        }

        let spu = embassy_nrf::pac::SPU_S;
        let locked_ram_start = &raw const __locked_ram_start as usize;
        let locked_ram_end = &raw const __locked_ram_end as usize;

        defmt::info!(
            "Locking RAM region 0x{:08x}-0x{:08x}",
            locked_ram_start,
            locked_ram_end
        );

        // nRF5340 SPU RAM regions are 8 KiB.
        const REGION_SIZE: usize = 8192;
        let start_region = (locked_ram_start - 0x2000_0000) / REGION_SIZE;
        let end_region = (locked_ram_end - 0x2000_0000 + REGION_SIZE - 1) / REGION_SIZE;

        for region in start_region..end_region {
            spu.ramregion(region).perm().modify(|w| {
                w.set_write(false);
            });
            defmt::info!("Locked RAM region {}", region);
        }
    }

    defmt::info!(
        "Booting application from {} at 0x{:08x}",
        boot_bank_name,
        boot_offset
    );

    unsafe {
        let mut p = cortex_m::Peripherals::steal();
        cortex_m::interrupt::disable();
        cortex_m::interrupt::enable();
        p.SCB.invalidate_icache();
        p.SCB.vtor.write(boot_offset as u32);
        cortex_m::asm::bootload(boot_offset as *const u32)
    }
}

#[exception]
unsafe fn DefaultHandler(_: i16) -> ! {
    unsafe {
        const SCB_ICSR: *const u32 = 0xE000_ED04 as *const u32;
        let irqn = core::ptr::read_volatile(SCB_ICSR) as u8 as i16 - 16;
        defmt::panic!("DefaultHandler #{}", irqn);
    }
}
