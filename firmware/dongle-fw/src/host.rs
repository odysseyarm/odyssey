//! Host requests. Bulk transfers and EP0 vendor requests carry the same `HostToDongle` messages.
//! Relayed unit bytes are never decoded here.

use core::sync::atomic::Ordering;

use defmt::{info, warn};
use odyssey_protocol::List;
use odyssey_protocol::v1::frame::{Item, Reader};
use odyssey_protocol::v1::{
    BondRecord, BondedDevice, Capabilities, Channel, DONGLE_RX, DeviceKind, DongleRequest,
    DongleResponse, DongleToHost, EP0_TRANSFER, Error, Hello, HostToDongle, MAX_DEVICES,
    MAX_RELAYED_TRANSFER, PairingError, PairingStart, UpdateBondName,
};
use trouble_host::prelude::BdAddr;

use crate::ble::central::{self, ActiveConnections, DeviceQueues};
use crate::ble::{Transfer, accessories, security};
use crate::storage::{BondData, Settings};
use crate::{control, pairing, usb};

const BUILD_VERSION: &str = env!("ODYSSEY_BUILD_VERSION");
const _: () = assert!(
    BUILD_VERSION.len() <= 80,
    "Hello carries at most 80 bytes of version"
);

/// Where a request arrived, and so where its response goes.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Link {
    Bulk,
    Ep0 { generation: u32 },
}

impl Link {
    fn reply(self, id: u16, result: Result<DongleResponse, Error>) {
        let response = DongleToHost::Response { id, result };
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
    pub(crate) async fn handle_transfer(self, link: Link, transfer: &[u8], negotiated: &mut bool) {
        for item in Reader::<HostToDongle>::new(transfer) {
            if let Link::Ep0 { generation } = link
                && generation != usb::generation()
            {
                return;
            }
            match item {
                Item::Message(HostToDongle::Request { id: 0, .. }) => {
                    warn!("Host request with id 0 ignored");
                }
                Item::Message(HostToDongle::Request { id, body }) => {
                    self.request(link, id, body, negotiated).await;
                }
                Item::Message(HostToDongle::Relay {
                    unit,
                    channel,
                    bytes,
                }) if *negotiated => self.relay(unit, channel, bytes).await,
                Item::Message(HostToDongle::Relay { .. }) => {
                    warn!("Host relay before Hello negotiation ignored");
                }
                Item::Undecodable(id) => link.reply(id, Err(Error::Unsupported)),
                Item::Unknown(tag) => warn!("Unknown host message tag {}", tag),
                Item::Malformed(kind) => {
                    warn!("Malformed host message: {:?}", defmt::Debug2Format(&kind));
                }
            }
        }
    }

    async fn request(self, link: Link, id: u16, body: DongleRequest, negotiated: &mut bool) {
        if !matches!(&body, DongleRequest::Hello(_)) && !*negotiated {
            link.reply(id, Err(Error::Unsupported));
            return;
        }
        let result = match body {
            DongleRequest::Hello(host) => {
                let hello = hello(link).negotiate(host);
                *negotiated = hello.selected_protocol.is_some();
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
                pairing::cancel();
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
                let was_active = pairing::is_active();
                pairing::cancel();
                link.reply(id, Ok(DongleResponse::Ok));
                if was_active {
                    pairing::report(Err(PairingError::Cancelled));
                }
                return;
            }
            DongleRequest::Accessory(request) => accessories::submit(request)
                .map(|()| DongleResponse::Ok)
                .map_err(|accessories::QueueFull| Error::Busy),
        };
        link.reply(id, result);
    }

    async fn bonds(self) -> List<BondedDevice, MAX_DEVICES> {
        let bonds = self.settings.get_all_bonds().await;
        let mut listed = heapless::Vec::new();
        for bond in bonds.slots.iter().flatten() {
            // The adv cache tracks the name the device advertises now, including after a USB
            // rename. Flash is the fallback.
            let cached = central::get_cached_device_name(&bond.bd_addr);
            let name = if cached.is_empty() {
                self.settings.get_device_name(&bond.bd_addr).await
            } else {
                cached
            };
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
        self.settings
            .add_bond(bond)
            .await
            .map_err(|()| Error::Failed)?;
        crate::storage::commit_settings()
            .await
            .map_err(|()| Error::Failed)?;
        let _ = self.settings.add_scan_target(bond.bd_addr).await;
        crate::HOST_MGMT_CH
            .send(crate::HostMgmtCmd::AddBond(bond))
            .await;
        if crate::HOST_MGMT_ADD_RESULT.wait().await.is_err() {
            warn!("AddBond: failed to register bond in host DB");
        }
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
            .set_device_name(update.unit, &update.name.0)
            .await;
        crate::storage::commit_settings()
            .await
            .map_err(|()| Error::Failed)?;
        central::update_device_name(update.unit, update.name.0);
        Ok(DongleResponse::Ok)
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
    Hello::new(
        DeviceKind::Dongle,
        usb::PID,
        usb::device_serial(),
        crate::FIRMWARE_SEMVER,
        BUILD_VERSION
            .parse()
            .expect("BUILD_VERSION length is asserted at compile time"),
        Capabilities::BOND_MANAGEMENT | Capabilities::FIRMWARE_IDENTITY,
        link.max_message() as u16,
    )
}

fn start_pairing(start: PairingStart) -> DongleResponse {
    info!("StartPairing timeout_ms={}", start.timeout_ms);
    let timeout = embassy_time::Duration::from_millis(u64::from(start.timeout_ms));
    crate::ble::pairing_scanner::on_pairing_start();
    pairing::enter_with_timeout(timeout);
    DongleResponse::Ok
}

#[embassy_executor::task]
pub(crate) async fn ep0_task(host: Host) -> ! {
    let mut generation = usb::generation();
    let mut negotiated = false;
    loop {
        let command = control::COMMANDS.receive().await;
        if command.generation != usb::generation() {
            continue;
        }
        if generation != command.generation {
            generation = command.generation;
            negotiated = false;
        }
        host.handle_transfer(Link::Ep0 { generation }, &command.bytes, &mut negotiated)
            .await;
    }
}
