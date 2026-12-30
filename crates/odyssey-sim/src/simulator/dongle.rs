//! A simulated dongle: its USB state, bonds, pairing window and the units connected to it.
//!
//! [`Dongle`] answers requests addressed to the dongle itself. The model routes `Relay`
//! messages between the host and units.

use odyssey_protocol::control::{BondEntry, ble_address};
use odyssey_protocol::v1::{
    BondedDevice, Capabilities, Channel, DONGLE_RX, DONGLE_TX, DeviceKind, DongleRequest,
    DongleResponse, DongleToHost, Error, Hello, HostHello, MAX_DEVICES, PairingError,
    PairingResult, rpc,
};
use odyssey_protocol::{
    DeviceName, FirmwareVersion, List, OTA_PROTOCOL_REVISION, ProductId, USB_INTERFACE_PROTOCOL,
};
use tokio::sync::mpsc;

use super::accessory::{Accessories, HostSession};
use super::model::{Errors, send};
use super::transfer::{ToHost, encode};
use super::unit::Unit;
use super::{DongleState, Uuid};

const FIRMWARE: FirmwareVersion = FirmwareVersion::Stable { core: [0, 1, 15] };

/// What a dongle does for the host since the host said hello.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Access {
    #[default]
    None,
    /// The host has another protocol version, so only updates get through.
    Updates,
    Full,
}

impl Access {
    fn after(hello: &Hello, host: HostHello) -> Self {
        if hello.accepts(&host) {
            Self::Full
        } else if hello.ota_revision == OTA_PROTOCOL_REVISION {
            Self::Updates
        } else {
            Self::None
        }
    }

    fn allows(self, request: &DongleRequest) -> bool {
        match self {
            _ if matches!(request, DongleRequest::Hello(_)) => true,
            Self::None => false,
            Self::Updates => request.allowed_for_update(),
            Self::Full => true,
        }
    }

    /// Whether it passes `transfer` on to a unit.
    pub(crate) fn relays(self, transfer: &[u8]) -> bool {
        match self {
            Self::None => false,
            Self::Updates => rpc::is_update_transfer(transfer),
            Self::Full => true,
        }
    }
}

/// The unit that a dongle is paired with.
pub(crate) struct Bond {
    pub(crate) entry: BondEntry,
    pub(crate) name: DeviceName,
}

pub(crate) struct Dongle {
    pub(crate) uuid: Uuid,
    pub(crate) plugged: bool,
    pub(crate) usb_generation: u64,
    /// The `bInterfaceProtocol` of the vendor interface descriptor. 0 is fielded firmware, which
    /// reads no `v1` transfer.
    pub(crate) interface_protocol: u8,
    /// The protocol version of its firmware.
    pub(crate) protocol: [u16; 3],
    pub(crate) mux: Option<mpsc::Sender<ToHost>>,
    /// A dongle is paired with one unit at a time.
    pub(crate) bond: Option<Bond>,
    /// Marker boards the dongle is paired with, the oldest pairing first.
    pub(crate) boards: Vec<Uuid>,
    pub(crate) pairing_deadline: Option<u64>,
    /// Units connected over BLE, by their Bluetooth address.
    pub(crate) connected: Vec<Uuid>,
    pub(crate) list_subscribed: bool,
    pub(crate) access: Access,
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
            protocol: HostHello::TO_DONGLE.protocol,
            mux: None,
            bond: None,
            boards: Vec::new(),
            pairing_deadline: None,
            connected: Vec::new(),
            list_subscribed: false,
            access: Access::None,
            next_advertisement: None,
            host_epoch: 0,
        }
    }

    /// The Bluetooth address, which is how a unit knows the dongle.
    pub(crate) const fn address(&self) -> Uuid {
        ble_address(self.uuid)
    }

    /// Whether the dongle and `unit` hold the same key for each other.
    pub(crate) fn is_bonded_with(&self, unit: &Unit) -> bool {
        let of = |entry: &BondEntry, address| entry.is_bonded && entry.bd_addr == address;
        self.bond.as_ref().is_some_and(|bond| {
            let theirs = &bond.entry;
            of(theirs, unit.address())
                && unit
                    .bonds
                    .iter()
                    .any(|ours| of(ours, self.address()) && ours.ltk == theirs.ltk)
        })
    }

    pub(crate) fn write(&self, state: &mut DongleState) {
        state.uuid = self.uuid;
        state.usb = self.plugged;
        state.usb_generation = self.usb_generation;
        state.interface_protocol = self.interface_protocol;
        state.pairing = self.pairing_deadline.is_some();
        state.bonds = usize::from(self.bond.is_some());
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
            self.plugged = plugged;
            self.reenumerate();
        }
        if !plugged {
            self.pairing_deadline = None;
        }
    }

    /// Ends the USB connection, so the host has to open the dongle again.
    fn reenumerate(&mut self) {
        self.usb_generation = self.usb_generation.wrapping_add(1);
        self.access = Access::None;
        self.disconnect_mux();
    }

    /// A dongle with another descriptor is another firmware, so the host must reopen it.
    pub(crate) fn set_interface_protocol(&mut self, protocol: u8) {
        if self.interface_protocol != protocol {
            self.interface_protocol = protocol;
            self.reenumerate();
        }
    }

    /// A dongle with another protocol version is another firmware, so the host must reopen it.
    pub(crate) fn set_protocol(&mut self, protocol: [u16; 3]) {
        if self.protocol != protocol {
            self.protocol = protocol;
            self.reenumerate();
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

    pub(crate) fn clear_bonds(&mut self, errors: &mut Errors) {
        self.cancel_pairing(PairingError::Cancelled, errors);
        self.bond = None;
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
    pub(crate) fn set_connected(
        &mut self,
        units: impl Iterator<Item = Uuid> + Clone,
        errors: &mut Errors,
    ) {
        if self.connected.iter().copied().eq(units.clone()) {
            return;
        }
        self.connected.clear();
        self.connected.extend(units);
        if self.list_subscribed {
            self.emit(&DongleToHost::DevicesChanged(self.devices()), errors);
        }
    }

    fn hello(&self) -> Hello {
        let mut hello = Hello::new(
            DeviceKind::Dongle,
            ProductId::Mux as u16,
            self.uuid,
            FIRMWARE,
            Capabilities::BOND_MANAGEMENT | Capabilities::FIRMWARE_IDENTITY,
            DONGLE_RX as u16,
        );
        hello.protocol = self.protocol;
        hello.ota_revision = OTA_PROTOCOL_REVISION;
        hello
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
        if !self.access.allows(&request) {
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
                let endpoints = if self.access == Access::Updates {
                    rpc::DONGLE_UPDATE_ENDPOINT_KEYS
                } else {
                    rpc::DONGLE_ENDPOINT_KEYS
                };
                let mut supported = List::default();
                for endpoint in endpoints {
                    let _ = supported.0.push(*endpoint);
                }
                Ok(DongleResponse::SupportedEndpoints(supported))
            }
            DongleRequest::Hello(host) => {
                let hello = self.hello();
                self.access = Access::after(&hello, host);
                Ok(DongleResponse::Hello(hello))
            }
            DongleRequest::ListDevices => Ok(DongleResponse::Devices(self.devices())),
            DongleRequest::SubscribeDevices => {
                self.list_subscribed = true;
                Ok(DongleResponse::Ok)
            }
            DongleRequest::UnsubscribeDevices => {
                self.list_subscribed = false;
                Ok(DongleResponse::Ok)
            }
            DongleRequest::ListBonds => {
                let mut bonds = List::default();
                if let Some(bond) = &self.bond {
                    let _ = bonds.0.push(BondedDevice {
                        addr: bond.entry.bd_addr,
                        name: bond.name.clone(),
                    });
                }
                Ok(DongleResponse::Bonds(bonds))
            }
            DongleRequest::ClearBonds => {
                self.clear_bonds(errors);
                Ok(DongleResponse::Ok)
            }
            DongleRequest::AddBond(record) => {
                let entry = BondEntry::from(record);
                // A new key for the same unit doesn't change its name.
                let known = self
                    .bond
                    .take()
                    .filter(|bond| bond.entry.bd_addr == entry.bd_addr);
                let name = known.map_or_default(|bond| bond.name);
                self.bond = Some(Bond { entry, name });
                Ok(DongleResponse::Ok)
            }
            DongleRequest::UpdateBondName(update) => match &mut self.bond {
                Some(bond) if bond.entry.bd_addr == update.unit => {
                    bond.name = update.name;
                    Ok(DongleResponse::Ok)
                }
                _ => Err(Error::InvalidArgument),
            },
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
