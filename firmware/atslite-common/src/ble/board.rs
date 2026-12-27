//! What `tracker-link` needs from the ATS Lite boards.

use better_boot::NetcoreVersionRecord;
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::signal::Signal;
use tracker_link::peripheral::{self, Board, BondsFull, HostBonds};
use trouble_host::prelude::BondInformation;

use super::host::BleController;
use crate::settings::with_settings;

/// The net core's version for the boot state, once it has answered.
pub(crate) static NETCORE_VERSION_RECORD: Signal<CriticalSectionRawMutex, NetcoreVersionRecord> =
    Signal::new();

struct AtsLite;

impl Board for AtsLite {
    fn bonds(&self) -> HostBonds {
        with_settings(|settings| settings.bond_infos().collect())
    }

    fn store_bond(&self, bond: &BondInformation) -> Result<(), BondsFull> {
        with_settings(|settings| settings.bond_store_info(bond))
    }

    fn learn_bond_address(&self, bond: &BondInformation) {
        with_settings(|settings| settings.learn_bond_address(bond));
    }

    fn started(&self) {
        crate::ota::BLE_STARTED.signal(());
    }

    fn netcore_answered(&self, version: &str) {
        if let Some(record) = NetcoreVersionRecord::new(version) {
            NETCORE_VERSION_RECORD.signal(record);
        }
    }

    fn connection_changed(&self) {
        crate::power_state::update_led_for_ble_state();
    }
}

/// Runs Bluetooth with the bonds from the settings. Never returns.
pub async fn run(
    controller: BleController,
    seed: [u8; 32],
    device_name: &'static str,
    prod_prefix: &'static [u8],
) {
    let [a, b, c, d, e, f, ..] = crate::utils::device_id();
    let serial = [a, b, c, d, e, f];
    peripheral::run(controller, seed, serial, device_name, prod_prefix, &AtsLite).await;
}
