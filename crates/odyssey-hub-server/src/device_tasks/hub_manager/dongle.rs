//! What a dongle is, and which units it has bonded.

use odyssey_hub_common::firmware_version::FirmwareVersion;
use odyssey_protocol::v1::BondedDevice;
use odyssey_usb::device::MuxDevice;
use tracing::info;

use super::HubManager;
use crate::device_tasks::context::DeviceAddress;
use crate::device_tasks::messages::{DongleInfo, DongleState};

/// A dongle as it identifies itself.
pub(super) struct DongleIdentity {
    /// USB serial number
    pub(super) id: String,
    /// Newest protocol version the dongle speaks
    protocol_version: [u16; 3],
    firmware_version: [u32; 3],
    firmware_identity: FirmwareVersion,
    state: DongleState,
}

impl DongleIdentity {
    /// The identity from the dongle's `Hello`, which every connected dongle has answered.
    pub(super) fn from_hello(hub: &MuxDevice, serial: &str) -> Self {
        let hello = hub.hello();
        let selected_protocol = hello.selected_protocol.unwrap_or(hello.protocol.max);
        info!(
            "Dongle protocol {:?} firmware {:?}",
            selected_protocol, hello.firmware_semver
        );
        Self {
            id: serial.to_owned(),
            protocol_version: selected_protocol,
            firmware_version: hello.firmware_semver,
            firmware_identity: hello.firmware_version.parse().unwrap_or_default(),
            state: if hello.selected_protocol.is_some() {
                DongleState::Ready
            } else {
                DongleState::UpdateRequired
            },
        }
    }

    pub(super) fn info(
        &self,
        connected_devices: Vec<DeviceAddress>,
        bonded_devices: Vec<DeviceAddress>,
    ) -> DongleInfo {
        DongleInfo {
            id: self.id.clone(),
            protocol_version: self.protocol_version,
            firmware_version: self.firmware_version,
            firmware_identity: self.firmware_identity,
            connected_devices,
            bonded_devices,
            state: self.state,
        }
    }
}

impl HubManager {
    /// List the dongle's bonds on startup and adopt their names, overwriting what is known.
    pub(super) async fn list_bonds_at_startup(&self) -> Vec<DeviceAddress> {
        let bonds = match self.hub.list_bonds().await {
            Ok(bonds) => bonds,
            Err(e) => {
                tracing::warn!("Failed to list dongle bonds: {}", e);
                return Vec::new();
            }
        };
        tracing::info!("list_bonds (startup): {} bonds returned", bonds.len());
        for bond in &bonds {
            tracing::info!(
                "  bond: addr={:02x?} name={:?}",
                bond.addr,
                bond.name.as_str()
            );
        }
        let mut bond_names = self.context.bond_names.lock().await;
        for bond in bonds.iter().filter(|bond| !bond.name.is_empty()) {
            bond_names.insert(bond.addr, bond.name.to_string());
        }
        tracing::info!(
            "bond_names after startup list_bonds: {:?}",
            bond_names.keys().collect::<Vec<_>>()
        );
        bonds.iter().map(|bond| bond.addr).collect()
    }

    /// List the dongle's bonds for a dongle-list update. Empty if the dongle fails to.
    pub(super) async fn refresh_bonded_devices(&self) -> Vec<DeviceAddress> {
        match self.hub.list_bonds().await {
            Ok(bonds) => {
                self.remember_missing_bond_names(&bonds).await;
                bonds.iter().map(|bond| bond.addr).collect()
            }
            Err(e) => {
                tracing::warn!("Failed to refresh dongle bonds: {}", e);
                Vec::new()
            }
        }
    }

    /// Adopt the names the dongle has stored for units that have no name yet. Names set
    /// in this session (e.g. by a USB rename) win over the dongle's possibly stale flash
    /// copy.
    pub(super) async fn remember_missing_bond_names(&self, bonds: &[BondedDevice]) {
        let mut bond_names = self.context.bond_names.lock().await;
        for bond in bonds.iter().filter(|bond| !bond.name.is_empty()) {
            bond_names
                .entry(bond.addr)
                .or_insert_with(|| bond.name.to_string());
        }
    }
}
