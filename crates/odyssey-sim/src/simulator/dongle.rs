//! A simulated dongle: its USB state, bonds, pairing window and the units connected to it.
//!
//! [`Dongle`] answers requests addressed to the dongle itself. The model routes `Relay`
//! messages between the host and units.

use std::collections::BTreeMap;

use odyssey_protocol::control::BondEntry;
use odyssey_protocol::v1::{
    BondedDevice, Capabilities, Channel, DONGLE_RX, DONGLE_TX, DeviceKind, DongleRequest,
    DongleResponse, DongleToHost, Error, Hello, MAX_DEVICES, PairingError, PairingResult, rpc,
};
use odyssey_protocol::{DeviceName, FirmwareVersion, List, ProductId, USB_INTERFACE_PROTOCOL};
use tokio::sync::mpsc;

use super::accessory::{Accessories, HostSession};
use super::model::{Errors, send};
use super::transfer::{ToHost, encode};
use super::{DongleState, Uuid};

const FIRMWARE: FirmwareVersion = FirmwareVersion::Stable { core: [0, 1, 15] };

pub(crate) struct Dongle {
    pub(crate) uuid: Uuid,
    pub(crate) plugged: bool,
    pub(crate) usb_generation: u64,
    /// The `bInterfaceProtocol` of the vendor interface descriptor. 0 is fielded firmware, which
    /// reads no `v1` transfer.
    pub(crate) interface_protocol: u8,
    pub(crate) mux: Option<mpsc::Sender<ToHost>>,
    pub(crate) bonds: BTreeMap<Uuid, BondEntry>,
    pub(crate) bond_names: BTreeMap<Uuid, DeviceName>,
    /// Marker boards the dongle is paired with, the oldest pairing first.
    pub(crate) boards: Vec<Uuid>,
    pub(crate) pairing_deadline: Option<u64>,
    /// Units connected over BLE, by address.
    pub(crate) connected: Vec<Uuid>,
    pub(crate) list_subscribed: bool,
    pub(crate) negotiated: bool,
    /// When the dongle next reports the accessories it hears. `None` while it is not scanning.
    pub(crate) next_advertisement: Option<u64>,
    /// Counts host endpoints, so accessory links close with the one that opened them.
    host_epoch: u64,
}

impl Dongle {
    pub(crate) fn new(uuid: Uuid) -> Self {
        Self {
            uuid,
            plugged: false,
            usb_generation: 0,
            interface_protocol: USB_INTERFACE_PROTOCOL,
            mux: None,
            bonds: BTreeMap::new(),
            bond_names: BTreeMap::new(),
            boards: Vec::new(),
            pairing_deadline: None,
            connected: Vec::new(),
            list_subscribed: false,
            negotiated: false,
            next_advertisement: None,
            host_epoch: 0,
        }
    }

    pub(crate) fn write(&self, state: &mut DongleState) {
        state.uuid = self.uuid;
        state.usb = self.plugged;
        state.usb_generation = self.usb_generation;
        state.interface_protocol = self.interface_protocol;
        state.pairing = self.pairing_deadline.is_some();
        state.bonds = self.bonds.len();
    }

    pub(crate) fn disconnect_mux(&mut self) {
        self.mux = None;
        self.list_subscribed = false;
        self.next_advertisement = None;
        self.host_epoch = self.host_epoch.wrapping_add(1);
    }

    pub(crate) const fn session(&self) -> HostSession {
        (self.uuid, self.host_epoch)
    }

    pub(crate) fn set_plugged(&mut self, plugged: bool) {
        if self.plugged != plugged {
            self.usb_generation = self.usb_generation.wrapping_add(1);
            self.negotiated = false;
        }
        self.plugged = plugged;
        if !plugged {
            self.disconnect_mux();
            self.pairing_deadline = None;
        }
    }

    /// A dongle with another descriptor is another firmware, so the host must reopen it.
    pub(crate) fn set_interface_protocol(&mut self, protocol: u8) {
        if self.interface_protocol != protocol {
            self.interface_protocol = protocol;
            self.usb_generation = self.usb_generation.wrapping_add(1);
            self.negotiated = false;
            self.disconnect_mux();
        }
    }

    pub(crate) fn emit(&self, message: &DongleToHost, errors: &mut Errors) {
        if self.interface_protocol == 0 {
            return;
        }
        let channel = match message {
            DongleToHost::Relay { channel, .. } => *channel,
            _ => Channel::Control,
        };
        let sent = encode(message, DONGLE_TX)
            .and_then(|transfer| send(self.mux.as_ref(), (channel, transfer)));
        if let Err(error) = sent {
            errors.report(error);
        }
    }

    /// Ends the pairing window, if one is open, and builds the failure to report.
    fn end_pairing(&mut self, error: PairingError) -> Option<DongleToHost> {
        self.pairing_deadline
            .take()
            .map(|_deadline| DongleToHost::PairingResult(PairingResult { result: Err(error) }))
    }

    pub(crate) fn cancel_pairing(&mut self, error: PairingError, errors: &mut Errors) {
        if let Some(result) = self.end_pairing(error) {
            self.emit(&result, errors);
        }
    }

    /// Pairs with the unit of `entry` in place of the one before it.
    pub(crate) fn store_bond(&mut self, entry: BondEntry) {
        self.bonds.retain(|unit, _| *unit == entry.bd_addr);
        self.bond_names.retain(|unit, _| *unit == entry.bd_addr);
        self.bonds.insert(entry.bd_addr, entry);
    }

    fn devices(&self) -> List<[u8; 6], MAX_DEVICES> {
        let mut devices = List::default();
        for unit in &self.connected {
            // The dongle holds at most MAX_DEVICES links, so the push cannot overflow.
            let _ = devices.0.push(*unit);
        }
        devices
    }

    /// Records which units are connected, telling a subscribed host of a change.
    pub(crate) fn set_connected<'a>(
        &mut self,
        units: impl Iterator<Item = &'a Uuid> + Clone,
        errors: &mut Errors,
    ) {
        if self.connected.iter().eq(units.clone()) {
            return;
        }
        self.connected.clear();
        self.connected.extend(units);
        if self.list_subscribed {
            self.emit(&DongleToHost::DevicesChanged(self.devices()), errors);
        }
    }

    fn hello(&self) -> Hello {
        Hello::new(
            DeviceKind::Dongle,
            ProductId::Mux as u16,
            self.uuid,
            FIRMWARE,
            Capabilities::BOND_MANAGEMENT | Capabilities::FIRMWARE_IDENTITY,
            DONGLE_RX as u16,
        )
    }

    /// One request addressed to the dongle itself. `Relay` is the model's to route.
    pub(crate) fn request(
        &mut self,
        id: u16,
        request: DongleRequest,
        accessories: &mut Accessories,
        now_ms: u64,
        errors: &mut Errors,
    ) {
        let key = request.key();
        if !matches!(&request, DongleRequest::Hello(_)) && !self.negotiated {
            self.emit(
                &DongleToHost::Response {
                    id,
                    key,
                    result: Err(Error::Unsupported),
                },
                errors,
            );
            return;
        }
        let mut follow_up = Vec::new();
        let result = match request {
            DongleRequest::SupportedEndpoints => {
                let mut supported = List::default();
                for endpoint in rpc::DONGLE_ENDPOINT_KEYS {
                    let _ = supported.0.push(*endpoint);
                }
                Ok(DongleResponse::SupportedEndpoints(supported))
            }
            DongleRequest::Hello(host) => {
                self.negotiated = host.is_compatible();
                Ok(DongleResponse::Hello(self.hello()))
            }
            DongleRequest::ListDevices => Ok(DongleResponse::Devices(self.devices())),
            DongleRequest::SubscribeDevices => {
                self.list_subscribed = true;
                follow_up.push(DongleToHost::DevicesChanged(self.devices()));
                Ok(DongleResponse::Ok)
            }
            DongleRequest::UnsubscribeDevices => {
                self.list_subscribed = false;
                Ok(DongleResponse::Ok)
            }
            DongleRequest::ListBonds => {
                let mut bonds = List::default();
                for uuid in self.bonds.keys() {
                    // store_bond keeps one bond, so the push cannot overflow.
                    let _ = bonds.0.push(BondedDevice {
                        addr: *uuid,
                        name: self.bond_names.get(uuid).cloned().unwrap_or_default(),
                    });
                }
                Ok(DongleResponse::Bonds(bonds))
            }
            DongleRequest::ClearBonds => {
                self.pairing_deadline = None;
                self.bonds.clear();
                self.bond_names.clear();
                Ok(DongleResponse::Ok)
            }
            DongleRequest::AddBond(record) => {
                self.store_bond(BondEntry::from(record));
                Ok(DongleResponse::Ok)
            }
            DongleRequest::UpdateBondName(update) => {
                if self.bonds.contains_key(&update.unit) {
                    self.bond_names.insert(update.unit, update.name);
                    Ok(DongleResponse::Ok)
                } else {
                    Err(Error::InvalidArgument)
                }
            }
            DongleRequest::StartPairing(start) => {
                self.pairing_deadline = Some(now_ms.saturating_add(u64::from(start.timeout_ms)));
                Ok(DongleResponse::Ok)
            }
            DongleRequest::CancelPairing => {
                follow_up.extend(self.end_pairing(PairingError::Cancelled));
                Ok(DongleResponse::Ok)
            }
            DongleRequest::Accessory(request) => {
                follow_up = self.accessory(request, accessories, now_ms);
                Ok(DongleResponse::Ok)
            }
            DongleRequest::ListAccessoryBonds => {
                let mut boards = List::default();
                for board in &self.boards {
                    // `pair_board` keeps to the capacity, so the push cannot overflow.
                    let _ = boards.0.push(*board);
                }
                Ok(DongleResponse::AccessoryBonds(boards))
            }
            DongleRequest::RemoveAccessoryBond(address) => {
                let before = self.boards.len();
                self.boards.retain(|board| *board != address);
                if self.boards.len() < before {
                    Ok(DongleResponse::Ok)
                } else {
                    Err(Error::InvalidArgument)
                }
            }
            DongleRequest::MarkerOta(request) => self
                .marker_ota(&request, accessories)
                .map(DongleResponse::MarkerOta),
        };
        self.emit(&DongleToHost::Response { id, key, result }, errors);
        for message in follow_up {
            self.emit(&message, errors);
        }
    }
}
