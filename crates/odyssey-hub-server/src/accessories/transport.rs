//! One interface over the two radios that can reach an accessory.
//!
//! An accessory is reached either through the host's own Bluetooth adapter
//! (btleplug, [`RadioBackend::Native`]) or through an Odyssey dongle plugged in
//! over USB ([`RadioBackend::Dongle`], accessory commands over the dongle's mux,
//! see `crate::dongle_list`). The session code in `accessories.rs` picks the
//! radio; [`Link`] is the connected end of that choice, and each method matches
//! on it, so callers such as `accessories/ota.rs` never see which radio it is.
//!
//! Marker OTA uses [`Link::marker_ota_exchange`] for control and [`MarkerWindow`] for
//! image data on both radios. ATS Lite uses the hub's vendor-packet RPC instead.

use std::cmp::Ordering;
use std::collections::HashMap;
use std::pin::Pin;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use btleplug::api::{Characteristic, Peripheral as _, ValueNotification, WriteType};
use btleplug::platform::Peripheral;
use futures::{Stream, StreamExt as _};
use odyssey_hub_common::accessory::{
    AccessoryInfo, AccessoryInfoMap, AccessoryRadio, AccessoryType, DiscoveredAccessory,
};
use odyssey_protocol::accessory::{self, Capabilities, Command, Event, Profile, Reply};
use odyssey_protocol::marker_control::{self, Mode};
use odyssey_protocol::v1::frame::{Item, Reader, Writer};
use odyssey_protocol::v1::rpc::HELLO_KEY;
use odyssey_protocol::v1::{
    Channel, DeviceKind, HostHello, HostMsg, MAX_HELLO_TRANSFER, MarkerOtaExchange, Request,
    Response, UnitMsg,
};
use odyssey_protocol::{FirmwareVersion, List, ota};
use tokio::sync::{broadcast, mpsc, watch};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use super::{RadioEvent, io, native};
use crate::dongle_list::{DongleList, DongleRequestError};

const CONNECT_ATTEMPTS: usize = 4;
/// Wait between dongle connect attempts. The board only advertises again once its previous link has closed.
const DONGLE_CONNECT_RETRY: Duration = Duration::from_millis(1500);
/// How long an accessory goes unheard before its next advertisement counts as a return.
const SILENCE: Duration = Duration::from_secs(2);
/// Pairing, and the secure write that follows it, while enrolling a marker.
const ENROLL_TIMEOUT: Duration = Duration::from_secs(28);
/// Timeout for a single marker OTA operation.
const OTA_IO_TIMEOUT: Duration = Duration::from_secs(5);
/// How often a shot sensor's link on the host's own Bluetooth is checked.
const LINK_CHECK_INTERVAL: Duration = Duration::from_secs(1);
/// How long an accessory stays listed after a radio last heard it. Longer than the 45 s a dongle
/// can go without scanning while it tries devices that are off.
pub(super) const NEARBY_TIMEOUT: Duration = Duration::from_secs(60);

/// Which radio an accessory session talks through.
#[derive(Clone)]
pub(super) enum RadioBackend {
    Native(native::NativeRadio),
    Dongle(DongleList, String),
}

/// What a [`Link`] is opened for.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum LinkPurpose {
    /// Shots from a sensor, or control of a marker board.
    Use,
    /// Pairs a marker board first.
    Enroll,
    /// Firmware updates and the version of a marker board. Works with a board that has another
    /// protocol version, and never pairs.
    Update,
}

/// A connection to one accessory over a [`RadioBackend`].
pub(super) enum Link {
    Native {
        peripheral: Peripheral,
        characteristic: Option<Characteristic>,
        // Mutex only makes the Send-only btleplug stream Sync so `&Link` can cross an await.
        notifications:
            Option<std::sync::Mutex<Pin<Box<dyn Stream<Item = ValueNotification> + Send>>>>,
        marker_hello: Option<MarkerHello>,
        /// The board takes demand on this link, so it has to be told to stop before the end.
        demand_open: bool,
    },
    Dongle {
        list: DongleList,
        id: String,
        address: [u8; 6],
        events: broadcast::Receiver<Event>,
        /// Largest OTA frame in bytes the dongle reported for this board's link.
        ota_frame: usize,
        /// Firmware identity the dongle relayed with the last OTA reply.
        firmware_version: FirmwareVersion,
        /// The board takes demand on this link, so it has to be told to stop before the end.
        demand_open: bool,
    },
}

#[derive(Debug)]
pub(super) struct MarkerHello {
    firmware_version: FirmwareVersion,
    ota_frame: usize,
    ota_supported: bool,
    compatibility: Ordering,
}

pub(super) enum MarkerWindow {
    Native {
        peripheral: Peripheral,
        characteristic: Characteristic,
        notifications: Pin<Box<dyn Stream<Item = ValueNotification> + Send>>,
    },
    Dongle {
        list: DongleList,
        id: String,
        address: [u8; 6],
    },
}

pub(super) const fn profile(ty: AccessoryType) -> Profile {
    match ty {
        AccessoryType::MarkerControlBoard => Profile::MarkerControlBoard,
        AccessoryType::DryFireMag => Profile::DryFireMag,
        AccessoryType::MantisX => Profile::MantisX,
        // Only a client older than the hub sees this type. The hub refuses to save it.
        AccessoryType::Unknown => unreachable!(),
    }
}

pub(super) const fn accessory_type(profile: Profile) -> AccessoryType {
    match profile {
        Profile::MarkerControlBoard => AccessoryType::MarkerControlBoard,
        Profile::DryFireMag => AccessoryType::DryFireMag,
        Profile::MantisX => AccessoryType::MantisX,
    }
}

impl RadioBackend {
    pub(super) async fn link(
        &self,
        address: [u8; 6],
        nearby: &mut watch::Receiver<HashMap<[u8; 6], Peripheral>>,
    ) -> Result<Link, String> {
        match self {
            Self::Native(_) => {
                let find = async {
                    loop {
                        if let Some(peripheral) = nearby.borrow_and_update().get(&address).cloned()
                        {
                            return Ok(Link::Native {
                                peripheral,
                                characteristic: None,
                                notifications: None,
                                marker_hello: None,
                                demand_open: false,
                            });
                        }
                        nearby.changed().await.map_err(|e| e.to_string())?;
                    }
                };
                tokio::time::timeout(Duration::from_secs(10), find)
                    .await
                    .map_err(|_elapsed| "Accessory not discovered on selected radio".to_string())?
            }
            Self::Dongle(list, id) => Ok(Link::Dongle {
                list: list.clone(),
                id: id.clone(),
                address,
                events: list.subscribe_accessory_events(id).await?,
                ota_frame: marker_control::MAX_OTA_WRITE,
                firmware_version: FirmwareVersion::Unknown,
                demand_open: false,
            }),
        }
    }

    /// Resolves when an accessory that has been silent for [`SILENCE`] advertises again, such as
    /// a magazine that was switched on. One that keeps advertising while its connections fail
    /// never resolves this. Pends forever on the system adapter, which reports no silence.
    pub(super) async fn reappeared(&self, address: [u8; 6]) {
        let Self::Dongle(list, id) = self else {
            return std::future::pending().await;
        };
        let Ok(mut events) = list.subscribe_accessory_events(id).await else {
            return std::future::pending().await;
        };
        let mut heard = tokio::time::Instant::now();
        loop {
            match events.recv().await {
                Ok(Event::Discovered { address: peer, .. }) if peer == address => {
                    if heard.elapsed() >= SILENCE {
                        return;
                    }
                    heard = tokio::time::Instant::now();
                }
                Ok(_) | Err(broadcast::error::RecvError::Lagged(_)) => {}
                Err(broadcast::error::RecvError::Closed) => return std::future::pending().await,
            }
        }
    }
}

impl Link {
    pub(super) async fn connect(
        &mut self,
        info: &AccessoryInfo,
        purpose: LinkPurpose,
    ) -> Result<(), String> {
        let enroll = purpose == LinkPurpose::Enroll;
        match self {
            Self::Native {
                peripheral,
                characteristic,
                notifications,
                marker_hello,
                demand_open,
            } => {
                *marker_hello = None;
                #[cfg(any(target_os = "linux", target_os = "windows"))]
                if enroll && info.ty == AccessoryType::MarkerControlBoard {
                    native::forget_bond(peripheral).await?;
                }
                // Dropping a pending BlueZ Connect leaves it running. Retry completed
                // failures (e.g. HCI 0x3E), not an in-flight connection.
                tokio::time::timeout(Duration::from_secs(30), async {
                    let mut connected = peripheral.connect().await;
                    for _ in 1..CONNECT_ATTEMPTS {
                        let Err(error) = &connected else { break };
                        tracing::info!(%error, "Retrying Bluetooth connect");
                        connected = peripheral.connect().await;
                    }
                    connected.map_err(|error| error.to_string())
                })
                .await
                .map_err(|_elapsed| "Bluetooth connect timed out".to_string())??;
                #[cfg(any(target_os = "linux", target_os = "windows"))]
                if enroll && info.ty == AccessoryType::MarkerControlBoard {
                    tokio::time::timeout(ENROLL_TIMEOUT, native::pair(peripheral))
                        .await
                        .map_err(|_elapsed| "Bluetooth pairing timed out".to_string())??;
                }
                io(peripheral.discover_services()).await?;
                let uuid = Uuid::from_bytes(profile(info.ty).characteristic_uuid());
                let found = peripheral
                    .characteristics()
                    .into_iter()
                    .find(|c| c.uuid == uuid)
                    .ok_or_else(|| format!("Accessory characteristic {uuid} unavailable"))?;
                if info.ty == AccessoryType::MarkerControlBoard {
                    if found.service_uuid != Uuid::from_bytes(marker_control::SERVICE_UUID)
                        || !found
                            .properties
                            .contains(btleplug::api::CharPropFlags::WRITE)
                    {
                        return Err(
                            "Marker demand characteristic does not support acknowledged writes"
                                .into(),
                        );
                    }
                    let timeout = if enroll {
                        ENROLL_TIMEOUT
                    } else {
                        Duration::from_secs(1)
                    };
                    let hello_uuid = Uuid::from_bytes(marker_control::HELLO_UUID);
                    let hello_characteristic = peripheral
                        .characteristics()
                        .into_iter()
                        .find(|c| {
                            c.uuid == hello_uuid
                                && c.service_uuid == Uuid::from_bytes(marker_control::SERVICE_UUID)
                        })
                        .ok_or_else(|| {
                            format!("Marker Hello characteristic {hello_uuid} unavailable")
                        })?;
                    if !hello_characteristic
                        .properties
                        .contains(btleplug::api::CharPropFlags::WRITE)
                        || !hello_characteristic
                            .properties
                            .contains(btleplug::api::CharPropFlags::READ)
                    {
                        return Err(
                            "Marker Hello characteristic must support read and acknowledged write"
                                .into(),
                        );
                    }
                    let hello =
                        negotiate_marker(peripheral, &hello_characteristic, timeout).await?;
                    let hello = marker_hello.insert(hello);
                    check_marker_protocol(hello, purpose)?;
                    if purpose == LinkPurpose::Update {
                        return Ok(());
                    }
                    tokio::time::timeout(
                        timeout,
                        peripheral.write(&found, &[0], WriteType::WithResponse),
                    )
                    .await
                    .map_err(|_elapsed| "Marker secure access timed out".to_string())?
                    .map_err(|e| e.to_string())?;
                    *characteristic = Some(found);
                    *demand_open = true;
                } else {
                    io(peripheral.subscribe(&found)).await?;
                    *notifications =
                        Some(std::sync::Mutex::new(io(peripheral.notifications()).await?));
                    *characteristic = Some(found);
                }
                Ok(())
            }
            Self::Dongle {
                list,
                id,
                address,
                events,
                demand_open,
                ..
            } => {
                let connect = Command::Connect {
                    address: *address,
                    profile: profile(info.ty),
                    enroll,
                };
                let mut attempt = 1;
                loop {
                    match request_done(list, id, connect).await {
                        // Enrollment runs inside the marker's pairing window, so it is not repeated.
                        Err(error)
                            if !enroll && attempt < CONNECT_ATTEMPTS && error.retryable() =>
                        {
                            tracing::info!(%error, attempt, "Retrying dongle connect");
                            attempt += 1;
                            tokio::time::sleep(DONGLE_CONNECT_RETRY).await;
                        }
                        other => break other.map_err(|error| error.to_string())?,
                    }
                }
                if info.ty != AccessoryType::MarkerControlBoard {
                    io(link_opened(events, *address)).await?;
                } else if purpose != LinkPurpose::Update {
                    request_done(
                        list,
                        id,
                        Command::MarkerDemand {
                            address: *address,
                            active: false,
                        },
                    )
                    .await
                    .map_err(|error| match error {
                        // The dongle offers a board with another protocol version updates only.
                        DongleRequestError::Usb(odyssey_usb::Error::Accessory(
                            accessory::Error::Unsupported,
                        )) => MARKER_MISMATCH_ADVICE.to_string(),
                        error => error.to_string(),
                    })?;
                    *demand_open = true;
                }
                Ok(())
            }
        }
    }

    /// Makes sure that the dongle has a place for the pairing with this marker board. A full one
    /// drops the oldest pairing that no accessory in `saved` uses, such as that of a board that
    /// was forgotten or has moved to another radio.
    pub(super) async fn make_room(&self, saved: &AccessoryInfoMap) -> Result<(), String> {
        let Self::Dongle {
            list, id, address, ..
        } = self
        else {
            return Ok(());
        };
        let paired = list
            .accessory_bonds(id)
            .await
            .map_err(|error| error.to_string())?;
        let Some(paired) = paired
            .filter(|paired| paired.len() >= accessory::BOND_CAPACITY && !paired.contains(address))
        else {
            return Ok(());
        };
        let radio = AccessoryRadio::Dongle { id: id.clone() };
        let unused = paired
            .into_iter()
            .find(|board| saved.get(board).is_none_or(|info| info.radio != radio))
            .ok_or_else(|| {
                format!(
                    "This dongle already has {} marker boards. Forget one of them, or use another dongle.",
                    accessory::BOND_CAPACITY
                )
            })?;
        tracing::info!(
            ?unused,
            "Dropping an unused marker board from the full dongle"
        );
        list.remove_accessory_bond(id, unused)
            .await
            .map_err(|error| error.to_string())
    }

    pub(super) async fn marker_window(&self) -> Result<MarkerWindow, String> {
        match self {
            Self::Native { peripheral, .. } => {
                let uuid = Uuid::from_bytes(marker_control::OTA_UUID);
                let characteristic = peripheral
                    .characteristics()
                    .into_iter()
                    .find(|c| {
                        c.uuid == uuid
                            && c.service_uuid == Uuid::from_bytes(marker_control::SERVICE_UUID)
                    })
                    .ok_or_else(|| format!("Marker OTA characteristic {uuid} unavailable"))?;
                if !characteristic.properties.contains(
                    btleplug::api::CharPropFlags::WRITE_WITHOUT_RESPONSE
                        | btleplug::api::CharPropFlags::NOTIFY,
                ) {
                    return Err(
                        "Marker OTA characteristic lacks write-without-response/notify support"
                            .into(),
                    );
                }
                tokio::time::timeout(OTA_IO_TIMEOUT, peripheral.subscribe(&characteristic))
                    .await
                    .map_err(|_elapsed| {
                        "Marker OTA notification subscription timed out".to_string()
                    })?
                    .map_err(|error| error.to_string())?;
                let notifications =
                    tokio::time::timeout(OTA_IO_TIMEOUT, peripheral.notifications())
                        .await
                        .map_err(|_elapsed| "Marker OTA notification stream timed out".to_string())?
                        .map_err(|error| error.to_string())?;
                Ok(MarkerWindow::Native {
                    peripheral: peripheral.clone(),
                    characteristic,
                    notifications,
                })
            }
            Self::Dongle {
                list, id, address, ..
            } => Ok(MarkerWindow::Dongle {
                list: list.clone(),
                id: id.clone(),
                address: *address,
            }),
        }
    }

    /// Sends a control request with an acknowledged write followed by a status read.
    pub(super) async fn marker_ota_exchange(
        &mut self,
        frame: &[u8],
    ) -> Result<[u8; ota::STATUS_LEN], String> {
        if frame.is_empty() || frame.len() > self.marker_ota_frame() {
            return Err("Marker OTA frame has invalid length".into());
        }
        match self {
            Self::Native { peripheral, .. } => {
                let uuid = Uuid::from_bytes(marker_control::OTA_UUID);
                let characteristic = peripheral
                    .characteristics()
                    .into_iter()
                    .find(|c| {
                        c.uuid == uuid
                            && c.service_uuid == Uuid::from_bytes(marker_control::SERVICE_UUID)
                    })
                    .ok_or_else(|| format!("Marker OTA characteristic {uuid} unavailable"))?;
                if !characteristic.properties.contains(
                    btleplug::api::CharPropFlags::READ | btleplug::api::CharPropFlags::WRITE,
                ) {
                    return Err(
                        "Marker OTA characteristic lacks acknowledged read/write support".into(),
                    );
                }
                tokio::time::timeout(
                    OTA_IO_TIMEOUT,
                    peripheral.write(&characteristic, frame, WriteType::WithResponse),
                )
                .await
                .map_err(|_elapsed| "Marker OTA write timed out".to_string())?
                .map_err(|error| error.to_string())?;
                let status = tokio::time::timeout(OTA_IO_TIMEOUT, peripheral.read(&characteristic))
                    .await
                    .map_err(|_elapsed| "Marker OTA status read timed out".to_string())?
                    .map_err(|error| error.to_string())?;
                status.try_into().map_err(|_length_error| {
                    "Marker OTA returned status with invalid length".to_string()
                })
            }
            Self::Dongle {
                list,
                id,
                address,
                ota_frame,
                firmware_version,
                ..
            } => {
                let mut data = List::default();
                data.0
                    .extend_from_slice(frame)
                    .map_err(|_capacity| "Marker OTA frame exceeds transport capacity")?;
                let reply = list
                    .marker_ota_exchange(
                        id,
                        MarkerOtaExchange {
                            address: *address,
                            frame: data,
                        },
                    )
                    .await?;
                *ota_frame = clamp_ota_frame(reply.max_frame);
                *firmware_version = reply.firmware_version;
                reply
                    .status
                    .ok_or_else(|| "Marker OTA control status missing".into())
            }
        }
    }

    /// Largest OTA frame in bytes this link carries. A dongle link reports it with each
    /// exchange, so it holds the 20-byte default until the first reply.
    pub(super) const fn marker_ota_frame(&self) -> usize {
        match self {
            Self::Native { marker_hello, .. } => match marker_hello {
                Some(hello) => hello.ota_frame,
                None => marker_control::MAX_OTA_WRITE,
            },
            Self::Dongle { ota_frame, .. } => *ota_frame,
        }
    }

    /// Firmware identity the board reported on this connection, or `Unknown` before then.
    pub(super) fn marker_firmware_version(&self) -> FirmwareVersion {
        match self {
            Self::Native { marker_hello, .. } => marker_hello
                .as_ref()
                .map_or(FirmwareVersion::Unknown, |hello| hello.firmware_version),
            Self::Dongle {
                firmware_version, ..
            } => *firmware_version,
        }
    }

    pub(super) fn marker_update_status(&self) -> Option<super::MarkerUpdateStatus> {
        match self {
            Self::Native { marker_hello, .. } => {
                let hello = marker_hello.as_ref()?;
                Some(super::MarkerUpdateStatus {
                    ota_version: (!hello.compatibility.is_gt() && hello.ota_supported)
                        .then(|| format_marker_version(hello.firmware_version))
                        .flatten(),
                    advice: marker_update_advice(hello),
                })
            }
            Self::Dongle {
                firmware_version, ..
            } => Some(super::MarkerUpdateStatus {
                ota_version: Some(format_marker_version(*firmware_version)?),
                advice: None,
            }),
        }
    }

    pub(super) async fn marker_demand(&self, active: bool) -> Result<(), String> {
        match self {
            Self::Native {
                peripheral,
                characteristic,
                ..
            } => {
                let characteristic = characteristic
                    .as_ref()
                    .ok_or("Marker characteristic unavailable")?;
                tokio::time::timeout(
                    Duration::from_secs(1),
                    peripheral.write(characteristic, &[u8::from(active)], WriteType::WithResponse),
                )
                .await
                .map_err(|_elapsed| "Marker demand write timed out".to_string())?
                .map_err(|e| e.to_string())
            }
            Self::Dongle {
                list, id, address, ..
            } => {
                done(
                    list,
                    id,
                    Command::MarkerDemand {
                        address: *address,
                        active,
                    },
                )
                .await
            }
        }
    }

    pub(super) async fn marker_mode(&self, mode: Mode) -> Result<(), String> {
        match self {
            Self::Native { peripheral, .. } => {
                let uuid = Uuid::from_bytes(marker_control::MODE_UUID);
                let characteristic = peripheral
                    .characteristics()
                    .into_iter()
                    .find(|c| {
                        c.uuid == uuid
                            && c.service_uuid == Uuid::from_bytes(marker_control::SERVICE_UUID)
                    })
                    .ok_or("Marker mode characteristic unavailable")?;
                tokio::time::timeout(
                    Duration::from_secs(3),
                    peripheral.write(&characteristic, &[mode as u8], WriteType::WithResponse),
                )
                .await
                .map_err(|_elapsed| "Marker mode write timed out".to_string())?
                .map_err(|e| e.to_string())
            }
            Self::Dongle {
                list, id, address, ..
            } => {
                done(
                    list,
                    id,
                    Command::MarkerMode {
                        address: *address,
                        mode,
                    },
                )
                .await
            }
        }
    }

    pub(super) async fn notification(&mut self, ty: AccessoryType) -> Result<Vec<u8>, String> {
        match self {
            Self::Native {
                peripheral,
                notifications,
                characteristic,
                ..
            } => {
                let stream = notifications
                    .as_mut()
                    .ok_or("Accessory notifications unavailable")?
                    .get_mut()
                    .map_err(|e| e.to_string())?;
                let received = async {
                    loop {
                        let notification =
                            stream.next().await.ok_or("Accessory notifications ended")?;
                        if characteristic
                            .as_ref()
                            .is_some_and(|c| c.uuid == notification.uuid)
                        {
                            return Ok(notification.value);
                        }
                    }
                };
                tokio::select! {
                    received = received => received,
                    error = link_lost(|| io(peripheral.is_connected())) => Err(error),
                }
            }
            Self::Dongle {
                address, events, ..
            } => loop {
                match events.recv().await.map_err(|e| e.to_string())? {
                    Event::Notification {
                        address: peer,
                        profile: p,
                        data,
                    } if peer == *address && p == profile(ty) => {
                        return Ok(data.0.to_vec());
                    }
                    Event::Disconnected { address: peer } if peer == *address => {
                        return Err("Accessory disconnected".into());
                    }
                    Event::Error {
                        address: peer,
                        error,
                    } if peer == *address => return Err(error.to_string()),
                    _ => {}
                }
            },
        }
    }

    /// Closes the link, after telling a marker board that takes demand on it to stop.
    pub(super) async fn disconnect(&mut self) -> Result<(), String> {
        let (Self::Native { demand_open, .. } | Self::Dongle { demand_open, .. }) = self;
        let off = if std::mem::take(demand_open) {
            self.marker_demand(false).await
        } else {
            Ok(())
        };
        let disconnected = match self {
            Self::Native { peripheral, .. } => io(peripheral.disconnect()).await,
            Self::Dongle {
                list, id, address, ..
            } => done(list, id, Command::Disconnect { address: *address }).await,
        };
        off.and(disconnected)
    }
}

impl MarkerWindow {
    pub(super) async fn send(&mut self, frame: &[u8]) -> Result<(), String> {
        match self {
            Self::Native {
                peripheral,
                characteristic,
                ..
            } => tokio::time::timeout(
                OTA_IO_TIMEOUT,
                peripheral.write(characteristic, frame, WriteType::WithoutResponse),
            )
            .await
            .map_err(|_elapsed| "Marker OTA window write timed out".to_string())?
            .map_err(|error| error.to_string()),
            Self::Dongle {
                list, id, address, ..
            } => {
                let mut data = List::default();
                data.0
                    .extend_from_slice(frame)
                    .map_err(|_capacity| "Marker OTA frame exceeds transport capacity")?;
                let reply = tokio::time::timeout(
                    OTA_IO_TIMEOUT,
                    list.marker_ota_exchange(
                        id,
                        MarkerOtaExchange {
                            address: *address,
                            frame: data,
                        },
                    ),
                )
                .await
                .map_err(|_elapsed| "Marker OTA window write timed out".to_string())??;
                if reply.status.is_some() {
                    return Err("Marker OTA data write returned unexpected status".into());
                }
                Ok(())
            }
        }
    }

    pub(super) async fn receive(&mut self) -> Result<[u8; ota::STATUS_LEN], String> {
        match self {
            Self::Native {
                characteristic,
                notifications,
                ..
            } => {
                let notification = tokio::time::timeout(OTA_IO_TIMEOUT, async {
                    loop {
                        let notification = notifications
                            .next()
                            .await
                            .ok_or("Marker OTA notifications ended")?;
                        if notification.uuid == characteristic.uuid {
                            return Ok::<_, String>(notification);
                        }
                    }
                })
                .await
                .map_err(|_elapsed| "Marker OTA notification timed out".to_string())??;
                notification.value.try_into().map_err(|_length_error| {
                    "Marker OTA returned status with invalid length".to_string()
                })
            }
            Self::Dongle {
                list, id, address, ..
            } => {
                let reply = tokio::time::timeout(
                    OTA_IO_TIMEOUT,
                    list.marker_ota_exchange(
                        id,
                        MarkerOtaExchange {
                            address: *address,
                            frame: List::default(),
                        },
                    ),
                )
                .await
                .map_err(|_elapsed| "Marker OTA window status timed out".to_string())??;
                reply
                    .status
                    .ok_or_else(|| "Marker OTA status reply unavailable".to_string())
            }
        }
    }
}

/// Waits until the dongle reports that the link to `address` has opened. A failed connect attempt
/// leaves its own `Error` and `Disconnected` events in the queue, and these are not about the link
/// that opened after it.
async fn link_opened(
    events: &mut broadcast::Receiver<Event>,
    address: [u8; 6],
) -> Result<(), broadcast::error::RecvError> {
    loop {
        match events.recv().await {
            Ok(Event::Connected { address: peer, .. }) if peer == address => return Ok(()),
            Ok(_) | Err(broadcast::error::RecvError::Lagged(_)) => {}
            Err(closed) => return Err(closed),
        }
    }
}

/// Resolves once `connected` says that the link is gone. The btleplug notification stream stays
/// open after a disconnect, so the stream alone never tells.
async fn link_lost<F: Future<Output = Result<bool, String>>>(
    mut connected: impl FnMut() -> F,
) -> String {
    let mut check = tokio::time::interval(LINK_CHECK_INTERVAL);
    check.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        check.tick().await;
        match connected().await {
            Ok(true) => {}
            Ok(false) => return "Accessory disconnected".into(),
            Err(error) => return error,
        }
    }
}

async fn negotiate_marker(
    peripheral: &Peripheral,
    characteristic: &Characteristic,
    timeout: Duration,
) -> Result<MarkerHello, String> {
    let mut request = [0; MAX_HELLO_TRANSFER];
    let mut writer = Writer::new(&mut request, MAX_HELLO_TRANSFER);
    writer
        .push(&HostMsg::Request {
            id: 1,
            body: Request::Hello(HostHello::CURRENT),
        })
        .map_err(|error| error.to_string())?;
    tokio::time::timeout(
        timeout,
        peripheral.write(characteristic, writer.finish(), WriteType::WithResponse),
    )
    .await
    .map_err(|_elapsed| "Marker Hello write timed out".to_string())?
    .map_err(|error| error.to_string())?;
    let response = tokio::time::timeout(timeout, peripheral.read(characteristic))
        .await
        .map_err(|_elapsed| "Marker Hello read timed out".to_string())?
        .map_err(|error| error.to_string())?;
    parse_marker_hello(&response)
}

const fn clamp_ota_frame(reported: u16) -> usize {
    let reported = reported as usize;
    if reported < marker_control::MAX_OTA_WRITE {
        marker_control::MAX_OTA_WRITE
    } else if reported > odyssey_protocol::v1::MAX_OTA_FRAME {
        odyssey_protocol::v1::MAX_OTA_FRAME
    } else {
        reported
    }
}

fn format_marker_version(version: FirmwareVersion) -> Option<String> {
    version.known().map(|version| {
        odyssey_hub_common::firmware_version::FirmwareVersion::from(version).to_string()
    })
}

fn parse_marker_hello(response: &[u8]) -> Result<MarkerHello, String> {
    let mut reader = Reader::<UnitMsg>::new(Channel::Control, response);
    let hello = match reader.next() {
        Some(Item::Message(UnitMsg::Response {
            id: 1,
            key: HELLO_KEY,
            result: Ok(Response::Hello(hello)),
        })) if reader.next().is_none() => hello,
        _ => return Err("Marker returned an invalid Hello response".into()),
    };
    if hello.kind != DeviceKind::MarkerBoard {
        return Err("Marker returned an invalid device kind".into());
    }
    Ok(MarkerHello {
        firmware_version: hello.firmware_version,
        ota_frame: clamp_ota_frame(hello.max_message),
        ota_supported: hello.ota_revision == odyssey_protocol::OTA_PROTOCOL_REVISION,
        compatibility: hello.protocol_compatibility(),
    })
}

const MARKER_MISMATCH_ADVICE: &str = "The marker board's firmware doesn't work with this version of Odyssey. Update Odyssey and the marker board.";

fn marker_update_advice(hello: &MarkerHello) -> Option<&'static str> {
    match hello.compatibility {
        Ordering::Less => Some(
            "Marker board needs a firmware update. Connect it by USB and select Install update in Devices.",
        ),
        Ordering::Greater => Some("Update Odyssey to use this marker board."),
        Ordering::Equal => None,
    }
}

fn check_marker_protocol(hello: &MarkerHello, purpose: LinkPurpose) -> Result<(), String> {
    if purpose == LinkPurpose::Update {
        if !hello.ota_supported {
            return Err("Marker firmware has no supported OTA revision".into());
        }
    } else if let Some(advice) = marker_update_advice(hello) {
        return Err(advice.into());
    }
    Ok(())
}

async fn request_done(
    list: &DongleList,
    id: &str,
    command: Command,
) -> Result<(), DongleRequestError> {
    match list.accessory_request(id, command).await? {
        Reply::Done() => Ok(()),
        Reply::Capabilities(_) => Err(DongleRequestError::Unexpected(
            "Unexpected dongle accessory reply",
        )),
    }
}

async fn done(list: &DongleList, id: &str, command: Command) -> Result<(), String> {
    request_done(list, id, command)
        .await
        .map_err(|error| error.to_string())
}

pub(super) async fn discover_dongle(
    list: DongleList,
    id: String,
    events: mpsc::Sender<RadioEvent>,
    cancel: CancellationToken,
) {
    let radio = AccessoryRadio::Dongle { id: id.clone() };
    let run = async {
        let mut notifications = list.subscribe_accessory_events(&id).await?;
        publish_capabilities(&list, &id, &radio, &events).await?;
        done(&list, &id, Command::Scan { enabled: true }).await?;
        let mut nearby = Nearby::default();
        let mut pairing_windows = PairingWindows::default();
        let mut poll = tokio::time::interval(Duration::from_secs(1));
        loop {
            let changed = tokio::select! {
                _ = poll.tick() => {
                    publish_capabilities(&list, &id, &radio, &events).await?;
                    nearby.forget_unheard()
                }
                event = notifications.recv() => match event {
                    Ok(event) => nearby.hear(event, &mut pairing_windows),
                    // Every advertisement is an event, so a missed one is soon repeated.
                    Err(broadcast::error::RecvError::Lagged(_)) => false,
                    Err(closed) => return Err(closed.to_string()),
                }
            };
            if changed {
                events
                    .send(RadioEvent::Discovery {
                        radio: radio.clone(),
                        nearby: nearby.accessories.values().cloned().collect(),
                    })
                    .await
                    .map_err(|e| e.to_string())?;
            }
        }
        #[expect(
            unreachable_code,
            reason = "the loop never breaks; the Ok fixes the block's error type"
        )]
        Ok::<(), String>(())
    };
    tokio::select! {
        () = cancel.cancelled() => {}
        result = run => if let Err(error) = result {
            let _ = events.send(RadioEvent::RadioError { radio, error }).await;
        }
    }
    if list.task_sender(&id).is_some() {
        let _ = done(&list, &id, Command::Scan { enabled: false }).await;
    }
}

/// The accessories a dongle hears.
#[derive(Default)]
struct Nearby {
    accessories: HashMap<[u8; 6], DiscoveredAccessory>,
    /// When each accessory was last heard, or `None` while the dongle is connected to a marker
    /// board, which doesn't advertise then. A connected shot sensor is forgotten by every radio
    /// alike, so that it can still be moved to any of them.
    heard: HashMap<[u8; 6], Option<tokio::time::Instant>>,
}

impl Nearby {
    /// Takes in `event`, and returns whether the list needs publishing again.
    fn hear(&mut self, event: Event, pairing_windows: &mut PairingWindows) -> bool {
        let now = Some(tokio::time::Instant::now());
        match event {
            Event::Discovered {
                address,
                profile,
                name,
            } => {
                cache_discovery(&mut self.accessories, address, profile, &name.0);
                self.heard.insert(address, now);
                true
            }
            Event::PairingWindow {
                address,
                seconds_remaining,
            } => {
                let Some(expires_at_ms) =
                    pairing_windows.update(address, seconds_remaining, unix_time_ms())
                else {
                    return false;
                };
                cache_discovery(
                    &mut self.accessories,
                    address,
                    Profile::MarkerControlBoard,
                    b"",
                )
                .pairing_window_expires_at_ms = Some(expires_at_ms);
                self.heard.insert(address, now);
                true
            }
            Event::Connected {
                address,
                profile: Profile::MarkerControlBoard,
            } => {
                if let Some(heard) = self.heard.get_mut(&address) {
                    *heard = None;
                }
                false
            }
            Event::Disconnected { address } => {
                // A connect attempt that got no answer ends with this event as well.
                if let Some(heard @ None) = self.heard.get_mut(&address) {
                    *heard = now;
                }
                false
            }
            _ => false,
        }
    }

    /// Drops what has been silent for [`NEARBY_TIMEOUT`], and returns whether anything was.
    fn forget_unheard(&mut self) -> bool {
        let before = self.accessories.len();
        self.heard
            .retain(|_, heard| heard.is_none_or(|heard| heard.elapsed() < NEARBY_TIMEOUT));
        let heard = &self.heard;
        self.accessories
            .retain(|address, _| heard.contains_key(address));
        self.accessories.len() != before
    }
}

pub(super) fn cache_discovery<'a>(
    nearby: &'a mut HashMap<[u8; 6], DiscoveredAccessory>,
    address: [u8; 6],
    profile: Profile,
    name: &[u8],
) -> &'a mut DiscoveredAccessory {
    let accessory = nearby
        .entry(address)
        .or_insert_with(|| DiscoveredAccessory {
            address,
            name: String::new(),
            ty: accessory_type(profile),
            pairing_window_expires_at_ms: None,
        });
    if !name.is_empty() {
        accessory.name = String::from_utf8_lossy(name).into_owned();
    }
    accessory.ty = accessory_type(profile);
    accessory
}

#[derive(Default)]
pub(super) struct PairingWindows(HashMap<[u8; 6], (u8, u64)>);

impl PairingWindows {
    pub(super) fn update(&mut self, address: [u8; 6], seconds: u8, now_ms: u64) -> Option<u64> {
        if seconds > marker_control::ENROLLMENT_SECONDS {
            return None;
        }
        let state = self.0.entry(address).or_insert((u8::MAX, 0));
        // Native BLE properties can replay stale data, so identical seconds never renew.
        if state.0 != seconds {
            *state = (
                seconds,
                if seconds == 0 {
                    0
                } else {
                    now_ms.saturating_add(u64::from(seconds) * 1000)
                },
            );
        }
        Some(state.1)
    }
}

pub(super) fn unix_time_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .try_into()
        .unwrap_or(u64::MAX)
}

async fn publish_capabilities(
    list: &DongleList,
    id: &str,
    radio: &AccessoryRadio,
    events: &mpsc::Sender<RadioEvent>,
) -> Result<(), String> {
    let Reply::Capabilities(capabilities) = list
        .accessory_request(id, Command::Capabilities())
        .await
        .map_err(|error| error.to_string())?
    else {
        return Err("Dongle did not report accessory capabilities".into());
    };
    let Capabilities {
        total_capacity,
        tracker_capacity,
        accessory_capacity,
        connected_trackers,
        connected_accessories,
        connecting_accessories,
    } = capabilities;
    if u32::from(connected_trackers)
        + u32::from(connected_accessories)
        + u32::from(connecting_accessories)
        > u32::from(total_capacity)
        || u32::from(connected_accessories) + u32::from(connecting_accessories)
            > u32::from(accessory_capacity)
        || connected_trackers > tracker_capacity
        || accessory_capacity > total_capacity
    {
        return Err("Dongle reported invalid accessory resource usage".into());
    }
    events
        .send(RadioEvent::Capabilities {
            radio: radio.clone(),
            capabilities,
        })
        .await
        .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::super::tests::{listed_dongle, next_command};
    use super::*;

    fn discovered(address: [u8; 6], profile: Profile) -> Event {
        Event::Discovered {
            address,
            profile,
            name: List::default(),
        }
    }

    async fn dongle_link(list: DongleList, address: [u8; 6]) -> Link {
        RadioBackend::Dongle(list, "test".into())
            .link(address, &mut watch::channel(HashMap::new()).1)
            .await
            .unwrap()
    }

    #[tokio::test(start_paused = true)]
    async fn a_failed_attempt_does_not_end_the_link_that_opens_after_it() {
        let address = [1; 6];
        let profile = Profile::DryFireMag;
        let (list, mut incoming) = listed_dongle();
        let events = broadcast::channel(16).0;
        let dongle = async {
            let (_, reply) = next_command(&mut incoming, &events).await;
            let error = accessory::Error::Disconnected;
            reply
                .send(Err(odyssey_usb::Error::Accessory(error)))
                .unwrap();
            events.send(Event::Error { address, error }).unwrap();
            events.send(Event::Disconnected { address }).unwrap();
            let (_, reply) = next_command(&mut incoming, &events).await;
            reply.send(Ok(Reply::Done())).unwrap();
            events.send(Event::Connected { address, profile }).unwrap();
            events
                .send(Event::Notification {
                    address,
                    profile,
                    data: List::default(),
                })
                .unwrap();
            events.send(Event::Disconnected { address }).unwrap();
        };
        let info = AccessoryInfo::with_defaults("mag", AccessoryType::DryFireMag);
        let session = async {
            let mut link = dongle_link(list, address).await;
            link.connect(&info, LinkPurpose::Use).await.unwrap();
            assert_eq!(link.notification(info.ty).await, Ok(Vec::new()));
            assert_eq!(
                link.notification(info.ty).await,
                Err("Accessory disconnected".into())
            );
        };
        tokio::join!(dongle, session);
    }

    #[tokio::test(start_paused = true)]
    async fn a_board_the_dongle_can_only_update_asks_for_the_update() {
        let (list, mut incoming) = listed_dongle();
        let events = broadcast::channel(16).0;
        let dongle = async {
            let (_, reply) = next_command(&mut incoming, &events).await;
            reply.send(Ok(Reply::Done())).unwrap();
            let (command, reply) = next_command(&mut incoming, &events).await;
            assert!(matches!(command, Command::MarkerDemand { .. }));
            reply
                .send(Err(odyssey_usb::Error::Accessory(
                    accessory::Error::Unsupported,
                )))
                .unwrap();
        };
        let info = AccessoryInfo::with_defaults("markers", AccessoryType::MarkerControlBoard);
        let session = async {
            let mut link = dongle_link(list, [1; 6]).await;
            link.connect(&info, LinkPurpose::Use).await
        };
        let ((), connected) = tokio::join!(dongle, session);
        assert_eq!(connected, Err(MARKER_MISMATCH_ADVICE.into()));
    }

    #[tokio::test(start_paused = true)]
    async fn discovery_goes_on_after_more_advertisements_than_it_could_read() {
        let (list, mut incoming) = listed_dongle();
        let advertisements = broadcast::channel(2).0;
        let (events, mut published) = mpsc::channel(64);
        let cancel = CancellationToken::new();
        let task = tokio::spawn(discover_dongle(list, "test".into(), events, cancel.clone()));
        for _ in 0..3 {
            let (command, reply) = next_command(&mut incoming, &advertisements).await;
            reply
                .send(Ok(match command {
                    Command::Capabilities() => Reply::Capabilities(Capabilities {
                        total_capacity: 4,
                        tracker_capacity: 1,
                        accessory_capacity: 3,
                        connected_trackers: 0,
                        connected_accessories: 0,
                        connecting_accessories: 0,
                    }),
                    _ => Reply::Done(),
                }))
                .unwrap();
        }
        // All of them arrive before the task runs again.
        for address in 1..=5 {
            advertisements
                .send(discovered([address; 6], Profile::DryFireMag))
                .unwrap();
        }
        let last = loop {
            match published.recv().await.unwrap() {
                RadioEvent::Discovery { nearby, .. } => {
                    if nearby.len() == 2 {
                        break nearby;
                    }
                }
                RadioEvent::RadioError { error, .. } => panic!("discovery ended: {error}"),
                _ => {}
            }
        };
        assert!(last.iter().any(|accessory| accessory.address == [5; 6]));
        cancel.cancel();
        let (command, reply) = next_command(&mut incoming, &advertisements).await;
        assert_eq!(command, Command::Scan { enabled: false });
        reply.send(Ok(Reply::Done())).unwrap();
        task.await.unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn what_a_dongle_no_longer_hears_leaves_the_list() {
        let (mag, board) = ([1; 6], [2; 6]);
        let profile = Profile::MarkerControlBoard;
        let mut windows = PairingWindows::default();
        let mut nearby = Nearby::default();
        assert!(nearby.hear(discovered(mag, Profile::DryFireMag), &mut windows));
        assert!(nearby.hear(discovered(board, profile), &mut windows));
        nearby.hear(
            Event::Connected {
                address: board,
                profile,
            },
            &mut windows,
        );
        tokio::time::advance(NEARBY_TIMEOUT / 2).await;
        assert!(!nearby.forget_unheard());
        assert!(nearby.hear(discovered(mag, Profile::DryFireMag), &mut windows));
        tokio::time::advance(NEARBY_TIMEOUT / 2).await;
        assert!(!nearby.forget_unheard());
        tokio::time::advance(NEARBY_TIMEOUT / 2).await;
        assert!(nearby.forget_unheard());
        assert_eq!(nearby.accessories.keys().collect::<Vec<_>>(), [&board]);

        // A board doesn't advertise while it is connected, so its time starts at the end of that.
        nearby.hear(Event::Disconnected { address: board }, &mut windows);
        tokio::time::advance(NEARBY_TIMEOUT / 2).await;
        assert!(!nearby.forget_unheard());
        nearby.hear(Event::Disconnected { address: board }, &mut windows);
        tokio::time::advance(NEARBY_TIMEOUT / 2).await;
        assert!(nearby.forget_unheard());
        assert!(nearby.accessories.is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn a_link_that_closes_silently_is_noticed() {
        let started = tokio::time::Instant::now();
        let closes = started + LINK_CHECK_INTERVAL * 3;
        let lost = link_lost(|| async { Ok(tokio::time::Instant::now() < closes) }).await;
        assert_eq!(lost, "Accessory disconnected");
        assert_eq!(started.elapsed(), LINK_CHECK_INTERVAL * 3);
        let lost = link_lost(|| async { Err("no reply".into()) }).await;
        assert_eq!(lost, "no reply");
    }

    #[test]
    fn marker_agreement_checks_identity_and_protocol_but_not_the_tracker_schema() {
        use odyssey_protocol::v1::{Capabilities, Hello};

        let identity: FirmwareVersion = "0.1.4-nightly.20261210.t103752.gf6829a8826cc"
            .parse()
            .unwrap();
        let hello = Hello::new(
            DeviceKind::MarkerBoard,
            0,
            [0; 6],
            identity,
            Capabilities::default(),
            MAX_HELLO_TRANSFER as u16,
        );
        let encode = |hello, key| {
            let mut buffer = [0; MAX_HELLO_TRANSFER];
            let mut writer = Writer::new(&mut buffer, MAX_HELLO_TRANSFER);
            writer
                .push(&UnitMsg::Response {
                    id: 1,
                    key,
                    result: Ok(Response::Hello(hello)),
                })
                .unwrap();
            writer.finish().to_vec()
        };
        let response = encode(hello.clone(), HELLO_KEY);
        let parsed = parse_marker_hello(&response).unwrap();
        assert_eq!(parsed.firmware_version, identity);
        check_marker_protocol(&parsed, LinkPurpose::Use).unwrap();
        parse_marker_hello(&encode(hello.clone(), [0; 4])).unwrap_err();
        let mut different_tracker_layout = hello.clone();
        different_tracker_layout.data_schema_hash[0] ^= 1;
        let parsed = parse_marker_hello(&encode(different_tracker_layout, HELLO_KEY)).unwrap();
        check_marker_protocol(&parsed, LinkPurpose::Use).unwrap();
        let mut tracker = hello.clone();
        tracker.kind = DeviceKind::Tracker;
        parse_marker_hello(&encode(tracker, HELLO_KEY)).unwrap_err();
        parse_marker_hello(&response[..response.len() - 1]).unwrap_err();
        let mut duplicate = response.clone();
        duplicate.extend_from_slice(&response);
        parse_marker_hello(&duplicate).unwrap_err();
        let mut older = hello.clone();
        older.protocol = [0, 5, 9];
        let parsed = parse_marker_hello(&encode(older.clone(), HELLO_KEY)).unwrap();
        assert_eq!(parsed.firmware_version, identity);
        check_marker_protocol(&parsed, LinkPurpose::Update).unwrap_err();
        check_marker_protocol(&parsed, LinkPurpose::Use).unwrap_err();
        older.ota_revision = odyssey_protocol::OTA_PROTOCOL_REVISION;
        let ota = parse_marker_hello(&encode(older, HELLO_KEY)).unwrap();
        check_marker_protocol(&ota, LinkPurpose::Update).unwrap();
        check_marker_protocol(&ota, LinkPurpose::Use).unwrap_err();
        assert!(marker_update_advice(&ota).is_some());
        let mut newer = hello;
        newer.protocol = [u16::MAX, 0, 0];
        let newer = parse_marker_hello(&encode(newer, HELLO_KEY)).unwrap();
        assert!(marker_update_advice(&newer).is_some());
        assert_ne!(marker_update_advice(&ota), marker_update_advice(&newer));
    }

    #[test]
    fn discovery_names_merge_per_address_and_radio() {
        let mut nearby = HashMap::new();
        let address = [1; 6];
        let other_address = [2; 6];

        cache_discovery(&mut nearby, address, Profile::DryFireMag, b"");
        assert_eq!(
            nearby[&address],
            DiscoveredAccessory {
                address,
                name: String::new(),
                ty: AccessoryType::DryFireMag,
                pairing_window_expires_at_ms: None,
            }
        );
        cache_discovery(&mut nearby, address, Profile::DryFireMag, b"mag");
        assert_eq!(nearby[&address].name, "mag");
        cache_discovery(&mut nearby, other_address, Profile::MarkerControlBoard, b"");
        cache_discovery(&mut nearby, address, Profile::DryFireMag, b"");
        assert_eq!(
            nearby[&address],
            DiscoveredAccessory {
                address,
                name: "mag".into(),
                ty: AccessoryType::DryFireMag,
                pairing_window_expires_at_ms: None,
            }
        );
        cache_discovery(&mut nearby, address, Profile::MantisX, b"renamed");
        assert_eq!(
            nearby[&address],
            DiscoveredAccessory {
                address,
                name: "renamed".into(),
                ty: AccessoryType::MantisX,
                pairing_window_expires_at_ms: None,
            }
        );
        assert_eq!(
            nearby[&other_address],
            DiscoveredAccessory {
                address: other_address,
                name: String::new(),
                ty: AccessoryType::MarkerControlBoard,
                pairing_window_expires_at_ms: None,
            }
        );

        let mut other_radio = HashMap::new();
        cache_discovery(&mut other_radio, address, Profile::DryFireMag, b"");
        assert_eq!(other_radio[&address].name, "");
        assert_eq!(nearby[&address].name, "renamed");
    }

    #[test]
    fn pairing_deadlines_reject_invalid_values_and_never_renew_identical_seconds() {
        let mut windows = PairingWindows::default();
        let address = [1; 6];
        assert_eq!(windows.update(address, 181, 1000), None);
        assert_eq!(windows.update(address, 180, 1000), Some(181_000));
        for now in [2000, 181_000, u64::MAX] {
            assert_eq!(windows.update(address, 180, now), Some(181_000));
        }
        assert_eq!(windows.update(address, 29, 3000), Some(32_000));
        assert_eq!(windows.update(address, 30, 4000), Some(34_000));
        assert_eq!(windows.update(address, 0, 5000), Some(0));
        assert_eq!(windows.update(address, 0, 6000), Some(0));
        assert_eq!(windows.update(address, 30, 7000), Some(37_000));
        assert_eq!(windows.update(address, u8::MAX, 8000), None);
        assert_eq!(windows.update(address, 30, 9000), Some(37_000));
        assert_eq!(windows.update(address, 1, u64::MAX - 500), Some(u64::MAX));
        assert_eq!(windows.update(address, 0, u64::MAX), Some(0));
    }

    #[test]
    fn pairing_windows_are_isolated_by_address_and_radio() {
        let mut first_radio = PairingWindows::default();
        let mut second_radio = PairingWindows::default();
        assert_eq!(first_radio.update([1; 6], 30, 1000), Some(31_000));
        assert_eq!(first_radio.update([2; 6], 30, 2000), Some(32_000));
        assert_eq!(second_radio.update([1; 6], 30, 3000), Some(33_000));
        assert_eq!(first_radio.update([1; 6], 0, 4000), Some(0));
        assert_eq!(first_radio.update([2; 6], 30, 5000), Some(32_000));
        assert_eq!(second_radio.update([1; 6], 30, 6000), Some(33_000));
    }

    #[test]
    fn pairing_status_and_scan_response_names_preserve_each_other() {
        let mut nearby = HashMap::new();
        let address = [1; 6];
        let marker = Profile::MarkerControlBoard;
        let accessory = cache_discovery(&mut nearby, address, marker, b"Odyssey Marker");
        assert_eq!(accessory.pairing_window_expires_at_ms, None);
        accessory.pairing_window_expires_at_ms = Some(31_000);
        let accessory = cache_discovery(&mut nearby, address, marker, b"");
        assert_eq!(accessory.name, "Odyssey Marker");
        assert_eq!(accessory.pairing_window_expires_at_ms, Some(31_000));
        let accessory = cache_discovery(&mut nearby, address, marker, b"Odyssey Marker renamed");
        assert_eq!(accessory.pairing_window_expires_at_ms, Some(31_000));
        accessory.pairing_window_expires_at_ms = Some(0);
        let accessory = cache_discovery(&mut nearby, address, marker, b"");
        assert_eq!(accessory.name, "Odyssey Marker renamed");
        assert_eq!(accessory.pairing_window_expires_at_ms, Some(0));
        let other = cache_discovery(&mut nearby, [2; 6], marker, b"");
        assert_eq!(other.pairing_window_expires_at_ms, None);
    }
}
