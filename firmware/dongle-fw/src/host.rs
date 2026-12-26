//! Host requests. Bulk transfers and EP0 vendor requests carry the same `HostToDongle` messages.
//! Unnegotiated relay traffic is limited to tracker Hello and OTA messages.

use core::sync::atomic::{AtomicU32, Ordering};

use defmt::{info, warn};
use odyssey_protocol::List;
use odyssey_protocol::accessory::{
    Command as AccessoryCommand, Event as AccessoryEvent, Profile as AccessoryProfile,
    Request as AccessoryRequest,
};
use odyssey_protocol::v1::frame::{Item, Reader};
use odyssey_protocol::v1::rpc::{self, ERROR_KEY, HELLO_KEY, OTA_KEY, WireKey, control_headers};
use odyssey_protocol::v1::{
    BondRecord, BondedDevice, Capabilities, Channel, DONGLE_RX, DeviceKind, DongleRequest,
    DongleResponse, DongleToHost, EP0_TRANSFER, Error, Hello, HostToDongle, MAX_DEVICES,
    MAX_RELAYED_TRANSFER, PairingStart, UpdateBondName,
};
use trouble_host::prelude::BdAddr;

use crate::ble::central::{self, ActiveConnections, DeviceQueues};
use crate::ble::{Transfer, accessories, security};
use crate::storage::{BondData, Settings};
use crate::{control, pairing, usb};

static NORMAL_GENERATION: AtomicU32 = AtomicU32::new(u32::MAX);
static OTA_GENERATION: AtomicU32 = AtomicU32::new(u32::MAX);

pub(crate) fn update_only() -> bool {
    OTA_GENERATION.load(Ordering::Relaxed) == usb::generation()
}

pub(crate) fn update_only_response(response: &DongleToHost) -> bool {
    match response {
        DongleToHost::Response { .. } | DongleToHost::DevicesChanged(_) => true,
        DongleToHost::Relay {
            channel: Channel::Control,
            bytes,
            ..
        } => tracker_ota_response(&bytes.0),
        DongleToHost::AccessoryCompletion(_) => true,
        DongleToHost::AccessoryEvent(event) => update_only_accessory_event(event),
        _ => false,
    }
}

const ERROR: WireKey = ERROR_KEY;

fn tracker_ota_response(transfer: &[u8]) -> bool {
    let mut found = false;
    for header in control_headers(transfer) {
        match header {
            Some((HELLO_KEY | OTA_KEY | ERROR, id)) if id != 0 => found = true,
            _ => return false,
        }
    }
    found
}

fn update_only_accessory_event(event: &AccessoryEvent) -> bool {
    match event {
        AccessoryEvent::Discovered { profile, .. }
        | AccessoryEvent::Connected { profile, .. }
        | AccessoryEvent::Notification { profile, .. } => {
            *profile == AccessoryProfile::MarkerControlBoard
        }
        AccessoryEvent::Disconnected { .. }
        | AccessoryEvent::Error { .. }
        | AccessoryEvent::PairingWindow { .. } => true,
    }
}

fn tracker_ota_request(transfer: &[u8]) -> bool {
    let mut found = false;
    for header in control_headers(transfer) {
        match header {
            Some((HELLO_KEY | OTA_KEY, id)) if id != 0 => found = true,
            _ => return false,
        }
    }
    found
}

fn update_only_accessory_request(request: &AccessoryRequest) -> bool {
    matches!(
        request.command,
        AccessoryCommand::Capabilities()
            | AccessoryCommand::Scan { .. }
            | AccessoryCommand::Connect {
                profile: AccessoryProfile::MarkerControlBoard,
                enroll: false,
                ..
            }
            | AccessoryCommand::Disconnect { .. }
    )
}

/// Where a request arrived, and so where its response goes.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Link {
    Bulk,
    Ep0 { generation: u32 },
}

impl Link {
    pub(crate) fn reply(self, id: u16, key: WireKey, result: Result<DongleResponse, Error>) {
        let response = DongleToHost::Response { id, key, result };
        match self {
            Self::Bulk => {
                if crate::HOST_RESPONSES.try_send(response).is_err() {
                    warn!("HOST_RESPONSES full, dropped response {}", id);
                }
            }
            Self::Ep0 { generation } => control::send_response(response, generation),
        }
    }

    const fn max_message(self) -> usize {
        match self {
            Self::Bulk => DONGLE_RX,
            Self::Ep0 { .. } => EP0_TRANSFER,
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) struct Host {
    pub(crate) settings: &'static Settings,
    pub(crate) active_connections: &'static ActiveConnections,
    pub(crate) device_queues: &'static DeviceQueues,
}

impl Host {
    pub(crate) async fn handle_transfer(self, link: Link, transfer: &[u8]) {
        for item in Reader::<HostToDongle>::new(Channel::Control, transfer) {
            if let Link::Ep0 { generation } = link
                && generation != usb::generation()
            {
                return;
            }
            let generation = usb::generation();
            let negotiated = NORMAL_GENERATION.load(Ordering::Relaxed) == generation;
            let update_only = OTA_GENERATION.load(Ordering::Relaxed) == generation;
            match item {
                Item::Message(HostToDongle::Request { id: 0, .. }) => {
                    warn!("Host request with id 0 ignored");
                }
                Item::Message(HostToDongle::Request { id, body }) => {
                    self.request(link, id, body, negotiated, update_only).await;
                }
                Item::Message(HostToDongle::Relay {
                    unit,
                    channel: Channel::Control,
                    bytes,
                }) if negotiated || (update_only && tracker_ota_request(&bytes.0)) => {
                    self.relay(unit, Channel::Control, bytes).await;
                }
                Item::Message(HostToDongle::Relay { .. }) => {
                    warn!("Host relay before negotiation or outside OTA-only scope ignored");
                }
                Item::Undecodable(id) => link.reply(id, ERROR_KEY, Err(Error::Unsupported)),
                Item::Unknown(tag) => warn!("Unknown host message tag {}", tag),
                Item::Malformed(kind) => {
                    warn!("Malformed host message: {:?}", defmt::Debug2Format(&kind));
                }
            }
        }
    }

    async fn request(
        self,
        link: Link,
        id: u16,
        body: DongleRequest,
        negotiated: bool,
        update_only: bool,
    ) {
        let key = body.key();
        if !matches!(&body, DongleRequest::Hello(_))
            && !negotiated
            && !(update_only
                && match &body {
                    DongleRequest::SupportedEndpoints
                    | DongleRequest::ListDevices
                    | DongleRequest::SubscribeDevices
                    | DongleRequest::UnsubscribeDevices
                    | DongleRequest::MarkerOta(_) => true,
                    DongleRequest::Accessory(request) => update_only_accessory_request(request),
                    _ => false,
                })
        {
            link.reply(id, key, Err(Error::Unsupported));
            return;
        }
        let result = match body {
            DongleRequest::SupportedEndpoints => {
                let update_endpoints = [
                    rpc::endpoint_key::<rpc::dongle_endpoints::SupportedEndpointsEp>(),
                    rpc::endpoint_key::<rpc::dongle_endpoints::HelloEp>(),
                    rpc::endpoint_key::<rpc::dongle_endpoints::ListDevicesEp>(),
                    rpc::endpoint_key::<rpc::dongle_endpoints::SubscribeDevicesEp>(),
                    rpc::endpoint_key::<rpc::dongle_endpoints::UnsubscribeDevicesEp>(),
                    rpc::endpoint_key::<rpc::dongle_endpoints::AccessoryEp>(),
                    rpc::endpoint_key::<rpc::dongle_endpoints::MarkerOtaEp>(),
                ];
                let mut supported = List::default();
                for endpoint in rpc::DONGLE_ENDPOINT_KEYS {
                    if !update_only || update_endpoints.contains(endpoint) {
                        let _ = supported.0.push(*endpoint);
                    }
                }
                Ok(DongleResponse::SupportedEndpoints(supported))
            }
            DongleRequest::Hello(host) => {
                let hello = hello(link);
                let generation = usb::generation();
                if host.is_compatible() {
                    NORMAL_GENERATION.store(generation, Ordering::Relaxed);
                    OTA_GENERATION.store(u32::MAX, Ordering::Relaxed);
                } else if hello.ota_revision == odyssey_protocol::OTA_PROTOCOL_REVISION {
                    NORMAL_GENERATION.store(u32::MAX, Ordering::Relaxed);
                    OTA_GENERATION.store(generation, Ordering::Relaxed);
                } else {
                    NORMAL_GENERATION.store(u32::MAX, Ordering::Relaxed);
                    OTA_GENERATION.store(u32::MAX, Ordering::Relaxed);
                }
                Ok(DongleResponse::Hello(hello))
            }
            DongleRequest::ListDevices => Ok(DongleResponse::Devices(
                self.active_connections.get_all().await.into(),
            )),
            DongleRequest::SubscribeDevices => {
                info!("Subscribing to device list changes");
                crate::DEVICE_LIST_SUBSCRIBED.store(true, Ordering::Relaxed);
                Ok(DongleResponse::Ok)
            }
            DongleRequest::UnsubscribeDevices => {
                info!("Unsubscribing from device list changes");
                crate::DEVICE_LIST_SUBSCRIBED.store(false, Ordering::Relaxed);
                Ok(DongleResponse::Ok)
            }
            DongleRequest::ListBonds => Ok(DongleResponse::Bonds(self.bonds().await)),
            DongleRequest::ClearBonds => {
                info!("ClearBonds");
                // Stop pairing so its events cannot interleave with the clear.
                pairing::cancel().await;
                security::BOND_COMMANDS
                    .send(security::BondCommand::Clear)
                    .await;
                crate::BONDS_CLEARED.wait().await;
                crate::storage::commit_settings()
                    .await
                    .map(|()| DongleResponse::Ok)
                    .map_err(|()| Error::Failed)
            }
            DongleRequest::AddBond(record) => self.add_bond(record).await,
            DongleRequest::UpdateBondName(update) => self.update_bond_name(update).await,
            DongleRequest::StartPairing(start) => Ok(start_pairing(start)),
            DongleRequest::CancelPairing => {
                info!("CancelPairing");
                link.reply(id, key, Ok(DongleResponse::Ok));
                pairing::cancel().await;
                return;
            }
            DongleRequest::Accessory(request) => accessories::submit(request)
                .map(|()| DongleResponse::Ok)
                .map_err(|accessories::QueueFull| Error::Busy),
            DongleRequest::ListAccessoryBonds => {
                let mut boards = List::default();
                for bond in self
                    .settings
                    .get_accessory_bonds()
                    .await
                    .slots
                    .iter()
                    .flatten()
                {
                    let _ = boards
                        .0
                        .push(accessories::host_address(BdAddr::new(bond.bd_addr)));
                }
                Ok(DongleResponse::AccessoryBonds(boards))
            }
            DongleRequest::RemoveAccessoryBond(address) => {
                self.remove_accessory_bond(address).await
            }
            DongleRequest::MarkerOta(request) => {
                match accessories::submit_marker_ota(link, id, key, request) {
                    Ok(()) => return,
                    Err(error) => Err(error),
                }
            }
        };
        link.reply(id, key, result);
    }

    async fn bonds(self) -> List<BondedDevice, MAX_DEVICES> {
        let mut listed = heapless::Vec::new();
        if let Some(bond) = self.settings.tracker().await {
            // The advertised name is current even after a USB rename.
            let name = crate::tracker_name(self.settings, &bond.bd_addr).await;
            let _ = listed.push(BondedDevice {
                addr: bond.bd_addr,
                name: name.into(),
            });
        }
        listed.into()
    }

    async fn add_bond(self, record: BondRecord) -> Result<DongleResponse, Error> {
        let bond = BondData::from(record);
        info!("AddBond {:02x}", bond.bd_addr);
        let before = self.settings.get_bond(BdAddr::new(bond.bd_addr)).await;
        // The central connects to the stored bond at once, so the host stack needs its key first.
        register(bond).await;
        if crate::store_tracker(self.settings, bond).await.is_err() {
            match before {
                Some(before) => register(before).await,
                None => crate::forget_tracker(bond.bd_addr).await,
            }
            return Err(Error::Failed);
        }
        central::RESTART_CENTRAL.signal(());
        Ok(DongleResponse::Ok)
    }

    async fn update_bond_name(self, update: UpdateBondName) -> Result<DongleResponse, Error> {
        info!(
            "UpdateBondName {:02x} name={}",
            update.unit,
            update.name.as_str()
        );
        if self
            .settings
            .get_bond(BdAddr::new(update.unit))
            .await
            .is_none()
        {
            return Err(Error::InvalidArgument);
        }
        self.settings
            .set_tracker_name(update.unit, &update.name.0)
            .await;
        crate::storage::commit_settings()
            .await
            .map_err(|()| Error::Failed)?;
        central::update_device_name(update.unit, update.name.0);
        Ok(DongleResponse::Ok)
    }

    /// Forgets the marker board at `address`, which is in display order.
    async fn remove_accessory_bond(self, mut address: [u8; 6]) -> Result<DongleResponse, Error> {
        info!("RemoveAccessoryBond {:02x}", address);
        address.reverse();
        match self.settings.remove_accessory_bond(address).await {
            Ok(true) => {
                crate::HOST_MGMT_CH
                    .send(crate::HostMgmtCmd::RemoveBond(address))
                    .await;
                Ok(DongleResponse::Ok)
            }
            Ok(false) => Err(Error::InvalidArgument),
            Err(()) => Err(Error::Failed),
        }
    }

    async fn relay(self, unit: [u8; 6], channel: Channel, bytes: List<u8, MAX_RELAYED_TRANSFER>) {
        let Some(queue) = self.device_queues.get_queue(&unit).await else {
            warn!("Relay for {:02x} dropped: not connected", unit);
            return;
        };
        queue
            .send(Transfer {
                unit,
                channel,
                bytes: bytes.into(),
            })
            .await;
    }
}

fn hello(link: Link) -> Hello {
    let mut hello = Hello::new(
        DeviceKind::Dongle,
        usb::PID,
        usb::device_serial(),
        env!("ODYSSEY_BUILD_VERSION").parse().unwrap_or_default(),
        Capabilities::BOND_MANAGEMENT | Capabilities::FIRMWARE_IDENTITY,
        link.max_message() as u16,
    );
    hello.ota_revision = odyssey_protocol::OTA_PROTOCOL_REVISION;
    hello
}

fn start_pairing(start: PairingStart) -> DongleResponse {
    info!("StartPairing timeout_ms={}", start.timeout_ms);
    let timeout = embassy_time::Duration::from_millis(u64::from(start.timeout_ms));
    pairing::open(timeout);
    DongleResponse::Ok
}

#[embassy_executor::task]
pub(crate) async fn ep0_task(host: Host) -> ! {
    loop {
        let command = control::COMMANDS.receive().await;
        if command.generation != usb::generation() {
            continue;
        }
        host.handle_transfer(
            Link::Ep0 {
                generation: command.generation,
            },
            &command.bytes,
        )
        .await;
    }
}

/// Gives the host stack the key of `bond`.
async fn register(bond: BondData) {
    crate::HOST_MGMT_CH
        .send(crate::HostMgmtCmd::AddBond(bond))
        .await;
    if crate::HOST_MGMT_ADD_RESULT.wait().await.is_err() {
        warn!("Failed to register the bond of {:02x}", bond.bd_addr);
    }
}

#[cfg(test)]
mod tests {
    use odyssey_protocol::v1::frame::Writer;
    use odyssey_protocol::v1::{HostMsg, Request as TrackerRequest};

    use super::*;

    #[test]
    fn update_only_relay_rejects_non_ota_tracker_commands() {
        fn accepted(request: TrackerRequest) -> bool {
            let mut bytes = [0; 256];
            let len = {
                let mut writer = Writer::new(&mut bytes, 256);
                writer
                    .push(&HostMsg::Request {
                        id: 1,
                        body: request,
                    })
                    .unwrap();
                writer.finish().len()
            };
            tracker_ota_request(&bytes[..len])
        }

        assert!(accepted(TrackerRequest::Ota(List::default())));
        assert!(!accepted(TrackerRequest::PowerOff));
    }
}
