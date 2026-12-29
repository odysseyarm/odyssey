//! Serves the `v1` requests that object mode forwards from USB bulk and the BLE L2CAP
//! channels: identity, configuration, bonds, pairing, transport mode and reboot.

use defmt::info;
use embassy_futures::select::{Either, select};
use embassy_time::{Duration, Instant};
use odyssey_protocol::control::BondEntry;
use odyssey_protocol::control::device::TransportMode;
use odyssey_protocol::v1::{
    Capabilities, ConfigId, ConfigValue, DeviceKind, Error, Hello, Prop, PropId, Request, Response,
    TransportMode as WireTransportMode, UnitMsg, WireKey, rpc,
};
use odyssey_protocol::{DeviceName, FirmwareVersion, List};
use tracker_link::pairing::{End, Opened};

use crate::ble::{l2cap_bridge, peripheral};
use crate::device_control::{self, Command, Origin};
use crate::{power, settings};

/// Features this firmware implements.
const CAPABILITIES: Capabilities = Capabilities::BATTERY_STREAM
    .union(Capabilities::NETCORE_VERSION)
    .union(Capabilities::AUTO_TRANSPORT)
    .union(Capabilities::BOOTLOADER_VERSION)
    .union(Capabilities::BOND_MANAGEMENT)
    .union(Capabilities::DERIVED_BLE_ADDRESS)
    .union(Capabilities::MARKER_HINT)
    .union(Capabilities::OTA)
    .union(Capabilities::DEVICE_CONTROL)
    .union(Capabilities::FIRMWARE_IDENTITY);

/// Serves device control commands forever. `GetTransportMode` and `SetTransportMode` both answer
/// with `active_transport`.
#[embassy_executor::task]
pub async fn device_control_task(
    firmware_version_string: &'static str,
    product_id: u16,
    active_transport: fn() -> TransportMode,
) {
    info!("Device control task started");

    loop {
        match select(device_control::recv_cmd(), peripheral::pairing_ended()).await {
            Either::First((Command { id, request }, origin)) => {
                info!("Received control request {=u16}", id);
                handle_request(
                    id,
                    request,
                    origin,
                    firmware_version_string,
                    product_id,
                    active_transport,
                )
                .await;
            }
            Either::Second(end) => report_pairing_end(end).await,
        }
    }
}

/// Puts `msg` on the transport `origin` names. With `flushed`, a BLE message has left on L2CAP
/// before this returns, for commands that drop the link next.
async fn deliver(origin: Origin, msg: UnitMsg, flushed: bool) {
    match origin {
        Origin::Ble { session } => {
            if session.is_some_and(|s| s != l2cap_bridge::session_generation()) {
                info!("BLE session changed before the device control reply, dropping it");
                return;
            }
            if flushed {
                l2cap_bridge::send_control_flushed(msg).await;
            } else if l2cap_bridge::channels().try_send(msg).is_err() {
                info!("BLE control queue full, dropping the device control reply");
            }
        }
        Origin::UsbBulk { generation } => device_control::send_usb(msg, generation),
    }
}

/// Answers request `id` with `result`. With `flushed`, a BLE answer has left before this
/// returns.
async fn respond(
    origin: Origin,
    id: u16,
    key: WireKey,
    result: Result<Response, Error>,
    flushed: bool,
) {
    deliver(origin, UnitMsg::Response { id, key, result }, flushed).await;
}

/// Tells the host that asked for the pairing window how it ended. The report goes out before
/// leaving pairing mode, which can drop the link.
async fn report_pairing_end(end: End) {
    let result = peripheral::pairing_result(&end);
    info!("Pairing ended: {:?}", result);
    deliver(end.requester.into(), UnitMsg::PairingResult(result), true).await;
    peripheral::leave_pairing(&end);
}

fn hello(origin: Origin, product_id: u16, firmware_version_string: &str) -> Hello {
    let serial: [u8; 6] = crate::utils::device_id()[..6]
        .try_into()
        .expect("device id is 8 bytes");
    let mut hello = Hello::new(
        DeviceKind::Tracker,
        product_id,
        serial,
        firmware_version_string
            .parse()
            .unwrap_or(FirmwareVersion::Unknown),
        CAPABILITIES,
        origin.max_message(),
    );
    hello.bootloader_version = crate::bootloader_version::bootloader_version();
    hello.netcore_version = crate::ble::netcore::netcore_version();
    hello
}

async fn handle_request(
    id: u16,
    request: Request,
    origin: Origin,
    firmware_version_string: &'static str,
    product_id: u16,
    active_transport: fn() -> TransportMode,
) {
    let key = request.key();
    match request {
        Request::SupportedEndpoints => {
            let mut supported = List::default();
            for key in rpc::TRACKER_ENDPOINT_KEYS {
                if *key != rpc::endpoint_key::<rpc::tracker_endpoints::VendorEp>()
                    && (matches!(origin, Origin::UsbBulk { .. })
                        || *key != rpc::endpoint_key::<rpc::tracker_endpoints::NrfDfuEp>())
                {
                    let _ = supported.0.push(*key);
                }
            }
            respond(
                origin,
                id,
                key,
                Ok(Response::SupportedEndpoints(supported)),
                false,
            )
            .await;
        }
        Request::Hello(host) => {
            let hello = hello(origin, product_id, firmware_version_string);
            device_control::set_negotiated(origin, hello.accepts(&host));
            respond(origin, id, key, Ok(Response::Hello(hello)), false).await;
        }

        Request::ReadProp(prop) => {
            let prop = match prop {
                PropId::Uuid => {
                    let uuid: [u8; 6] = crate::utils::device_id()[..6]
                        .try_into()
                        .expect("device id is 8 bytes");
                    Prop::Uuid(uuid)
                }
                PropId::ProductId => Prop::ProductId(product_id),
                PropId::Name => {
                    let name = settings::with_settings(|s| s.general.name.clone());
                    Prop::Name(DeviceName::from(name))
                }
                PropId::NetCoreVersion => {
                    Prop::NetCoreVersion(crate::ble::netcore::netcore_version())
                }
                PropId::BootloaderVersion => {
                    Prop::BootloaderVersion(crate::bootloader_version::bootloader_version())
                }
                PropId::FirmwareVersion => Prop::FirmwareVersion(
                    firmware_version_string
                        .parse()
                        .unwrap_or(FirmwareVersion::Unknown),
                ),
                PropId::Unknown(_) => {
                    respond(origin, id, key, Err(Error::Unsupported), false).await;
                    return;
                }
            };
            respond(origin, id, key, Ok(Response::Prop(prop)), false).await;
        }

        Request::ReadConfig(config) => {
            let value = settings::with_settings(|settings| {
                let g = &settings.general;
                match config {
                    ConfigId::ImpactThreshold => {
                        Some(ConfigValue::ImpactThreshold(g.impact_threshold))
                    }
                    ConfigId::SuppressMs => Some(ConfigValue::SuppressMs(g.suppress_ms)),
                    ConfigId::Accel => Some(ConfigValue::Accel(g.accel_config.into())),
                    ConfigId::Gyro => Some(ConfigValue::Gyro(g.gyro_config.into())),
                    ConfigId::CameraNf => {
                        Some(ConfigValue::CameraNf(g.camera_model_nf.clone().into()))
                    }
                    ConfigId::CameraWf => {
                        Some(ConfigValue::CameraWf(g.camera_model_wf.clone().into()))
                    }
                    ConfigId::StereoIso => {
                        Some(ConfigValue::StereoIso(g.stereo_iso.clone().into()))
                    }
                    ConfigId::Unknown(_) => None,
                }
            });
            let response = value.map(Response::Config).ok_or(Error::Unsupported);
            respond(origin, id, key, response, false).await;
        }

        Request::GetAutoExposure => {
            let enabled = settings::with_settings(|s| s.pag.auto_exposure == Some(true));
            respond(origin, id, key, Ok(Response::AutoExposure(enabled)), false).await;
        }

        Request::WriteConfig(value) => {
            settings::with_settings(|s| s.general.set_general_config(&value));
            respond(origin, id, key, Ok(Response::Ok), false).await;
        }

        Request::SetName(name) => {
            info!("SetName: {:?}", name.as_str());
            settings::with_settings(|s| {
                s.general.name = name.0.clone();
                s.general_write();
            });
            // No ADV_RESTART_SIGNAL: the dongle may be connected, and a restart would drop it.
            peripheral::set_device_name_initial(name.as_str());
            respond(origin, id, key, Ok(Response::Ok), false).await;
        }

        Request::ClearBonds => {
            info!("Clearing every bond...");
            settings::with_settings(settings::Settings::bonds_clear);
            // A BLE requester is dropped next, so its answer must leave first.
            respond(origin, id, key, Ok(Response::Ok), true).await;
            // The next advertising cycle removes the old bonds from the BLE host too.
            peripheral::request_disconnect();
        }

        Request::ListBonds => {
            let bonds: peripheral::HostBonds =
                settings::with_settings(|settings| settings.bond_infos().collect());
            respond(
                origin,
                id,
                key,
                Ok(Response::Bonds(peripheral::bond_slots(&bonds))),
                false,
            )
            .await;
        }

        Request::RemoveBond(bond) => {
            let bd_addr = bond.addr;
            info!("RemoveBond for {:02x}", bd_addr);
            let removed = settings::with_settings(|s| s.bond_remove(bd_addr));
            let response = if removed {
                Ok(Response::Ok)
            } else {
                Err(Error::InvalidArgument)
            };
            let drops_link = removed && peripheral::is_connected_peer(bd_addr);
            respond(origin, id, key, response, drops_link).await;
            if drops_link {
                peripheral::request_disconnect();
            } else if removed {
                peripheral::reload_bonds();
            }
        }

        Request::AddBond(bond) => {
            let entry = BondEntry::from(bond);
            info!("AddBond received for {:02x}", entry.bd_addr);
            let stored = settings::with_settings(|s| s.bond_store(entry)).is_ok();
            let response = if stored {
                // The BLE loop loads bonds from settings into the host before it advertises
                // again, so the new bond is live from the next connection on.
                peripheral::reload_bonds();
                Ok(Response::Ok)
            } else {
                Err(Error::Failed)
            };
            respond(origin, id, key, response, false).await;
        }

        Request::StartPairing(params) => {
            info!("Pairing for {} ms", params.timeout_ms);
            let deadline = Instant::now() + Duration::from_millis(params.timeout_ms.into());
            let full = settings::with_settings(|s| s.bonds_full());
            let open = || peripheral::open_pairing(origin.into(), deadline, full);
            let opened = match origin {
                // A new window drops a BLE requester's link, so its answer must leave first.
                Origin::Ble { .. } => {
                    respond(origin, id, key, Ok(Response::Ok), true).await;
                    open()
                }
                // A USB host pairs right after the answer, so answer once a new peer can connect.
                Origin::UsbBulk { .. } => {
                    let opened = open();
                    let visible = peripheral::pairing_visible();
                    let _ = embassy_time::with_timeout(Duration::from_secs(2), visible).await;
                    respond(origin, id, key, Ok(Response::Ok), false).await;
                    opened
                }
            };
            if let Opened::Full(end) = opened {
                report_pairing_end(end).await;
            }
        }

        Request::CancelPairing => {
            respond(origin, id, key, Ok(Response::Ok), false).await;
            report_pairing_end(peripheral::cancel_pairing(origin.into())).await;
        }

        // The transport follows the USB state and cannot be chosen. A set request only
        // learns the current one.
        Request::GetTransportMode | Request::SetTransportMode(_) => {
            if matches!(
                request,
                Request::SetTransportMode(WireTransportMode::Unknown(_))
            ) {
                respond(origin, id, key, Err(Error::Unsupported), false).await;
                return;
            }
            let mode = active_transport();
            info!("Reporting transport mode: {:?}", mode);
            respond(
                origin,
                id,
                key,
                Ok(Response::TransportMode(mode.into())),
                false,
            )
            .await;
        }

        Request::Reboot | Request::PowerOff => {
            let power_off = matches!(request, Request::PowerOff);
            if power_off {
                power::set_pending_ship_flag();
            }
            info!("Power/reboot request, sending ack then resetting");
            respond(origin, id, key, Ok(Response::Ok), false).await;
            settings::store_and_reset(Duration::from_millis(50)).await;
        }

        // Object mode owns the sensor, the streams, image capture, the image state OTA must abort
        // and the PAG settings flash, and answers those itself; no board has a Vendor handler.
        Request::FlashSettings
        | Request::Ota(_)
        | Request::NrfDfu(_)
        | Request::StreamUpdate(_)
        | Request::ReadRegister(_)
        | Request::SetAutoExposure(_)
        | Request::SetTrackingExposure(_)
        | Request::WriteRegister(_)
        | Request::MarkerHint(_)
        | Request::Vendor(_)
        | Request::ImageCommand(_) => {
            respond(origin, id, key, Err(Error::Unsupported), false).await;
        }
    }
}
