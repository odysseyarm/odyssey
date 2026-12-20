//! The host's own Bluetooth adapters as accessory radios, through btleplug: listing them,
//! discovering accessories, and pairing, with the `BlueZ` bond cleanup enrollment needs on
//! Linux.

use std::collections::HashMap;
use std::time::Duration;

use btleplug::api::{Central as _, Manager as _, Peripheral as _, ScanFilter};
use btleplug::platform::{Adapter, Manager, Peripheral};
use odyssey_hub_common::accessory::{AccessoryRadio, DiscoveredAccessory};
use odyssey_protocol::marker_control;
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use super::transport::{PairingWindows, cache_discovery, profile, unix_time_ms};
use super::{RadioBackend, RadioDescriptor, RadioEvent, detected_type, io};

pub(super) struct NativeManager {
    manager: Manager,
    #[cfg(target_os = "linux")]
    bluez: bluez_async::BluetoothSession,
}

impl NativeManager {
    pub(super) async fn new() -> Result<Self, String> {
        let manager = io(Manager::new()).await?;
        #[cfg(target_os = "linux")]
        let bluez = bluez_async::BluetoothSession::new()
            .await
            .map_err(|e| e.to_string())?
            .1;
        Ok(Self {
            manager,
            #[cfg(target_os = "linux")]
            bluez,
        })
    }

    pub(super) async fn enumerate(&self) -> Result<Vec<RadioDescriptor>, String> {
        let adapters = io(self.manager.adapters()).await?;
        #[cfg(target_os = "linux")]
        let bluez = io(self.bluez.get_adapters()).await?;
        let mut radios = Vec::new();
        for (index, adapter) in adapters.into_iter().enumerate() {
            let description = io(adapter.adapter_info()).await?;
            #[cfg(target_os = "linux")]
            let (radio, name, available) = {
                let info = bluez
                    .iter()
                    .find(|info| {
                        description.split_whitespace().next() == Some(info.id.to_string().as_str())
                    })
                    .ok_or_else(|| format!("No stable BlueZ identity for {description}"))?;
                (
                    AccessoryRadio::Native {
                        id: info.mac_address.to_string(),
                    },
                    format!("{} ({})", info.alias, info.mac_address),
                    info.powered,
                )
            };
            #[cfg(not(target_os = "linux"))]
            let (radio, name, available) = (AccessoryRadio::System, description, true);
            radios.push(RadioDescriptor {
                radio,
                name,
                is_default: index == 0,
                available,
                backend: RadioBackend::Native(adapter),
            });
            #[cfg(not(target_os = "linux"))]
            break;
        }
        Ok(radios)
    }
}

pub(super) async fn discover(
    adapter: Adapter,
    radio: AccessoryRadio,
    nearby: watch::Sender<HashMap<[u8; 6], Peripheral>>,
    events: tokio::sync::mpsc::Sender<RadioEvent>,
    cancel: CancellationToken,
) {
    let run = async {
        let mut tick = tokio::time::interval(Duration::from_secs(2));
        let mut discoveries = HashMap::new();
        let mut pairing_windows = PairingWindows::default();
        start_scan(&adapter).await?;
        loop {
            tick.tick().await;
            // A replaced worker's late StopDiscovery ends this D-Bus client's discovery, so
            // BlueZ discovery is asked for again on every tick. WinRT adds a handler per start.
            if cfg!(target_os = "linux") {
                start_scan(&adapter).await?;
            }
            let peripherals = io(adapter.peripherals()).await?;
            let mut by_address = HashMap::new();
            let mut found = Vec::new();
            for peripheral in peripherals {
                // A device BlueZ drops between the listing and this read is skipped.
                let Ok(Some(properties)) = io(peripheral.properties()).await else {
                    continue;
                };
                let address = properties.address.into_inner();
                let name = properties.local_name.unwrap_or_default();
                let Some(ty) = detected_type(&name, &properties.services, &properties.service_data)
                    .or_else(|| {
                        discoveries
                            .get(&address)
                            .map(|seen: &DiscoveredAccessory| seen.ty)
                    })
                else {
                    continue;
                };
                let accessory =
                    cache_discovery(&mut discoveries, address, profile(ty), name.as_bytes());
                if ty == odyssey_hub_common::accessory::AccessoryType::MarkerControlBoard
                    && let Some(seconds) = advertised_pairing_window(&properties.service_data)
                {
                    accessory.pairing_window_expires_at_ms =
                        pairing_windows.update(address, seconds, unix_time_ms());
                }
                found.push(accessory.clone());
                by_address.insert(address, peripheral);
            }
            nearby.send_replace(by_address);
            events
                .send(RadioEvent::Discovery {
                    radio: radio.clone(),
                    nearby: found,
                })
                .await
                .map_err(|e| e.to_string())?;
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
    let _ = io(adapter.stop_scan()).await;
}

/// Starts discovery. `BlueZ` keeps one discovery per D-Bus client and answers `InProgress`
/// while it runs, which means discovery is already on.
async fn start_scan(adapter: &Adapter) -> Result<(), String> {
    match tokio::time::timeout(
        Duration::from_secs(8),
        adapter.start_scan(ScanFilter::default()),
    )
    .await
    {
        Err(_elapsed) => Err("Bluetooth operation timed out".into()),
        Ok(Err(error)) if discovery_in_progress(&error) => Ok(()),
        Ok(result) => result.map_err(|error| error.to_string()),
    }
}

#[cfg(target_os = "linux")]
fn discovery_in_progress(error: &btleplug::Error) -> bool {
    let btleplug::Error::Other(error) = error else {
        return false;
    };
    matches!(
        error.downcast_ref::<bluez_async::BluetoothError>(),
        Some(bluez_async::BluetoothError::DbusError(error))
            if error.name() == Some("org.bluez.Error.InProgress")
    )
}

#[cfg(not(target_os = "linux"))]
fn discovery_in_progress(_error: &btleplug::Error) -> bool {
    false
}

fn advertised_pairing_window(service_data: &HashMap<Uuid, Vec<u8>>) -> Option<u8> {
    service_data
        .get(&Uuid::from_bytes(marker_control::SERVICE_UUID))
        .and_then(|data| marker_control::parse_pairing_state(data))
}

/// Removes `BlueZ`'s bond with the marker, if it has one, and waits for the marker to be found
/// again.
///
/// A board that dropped its bond answers "PIN or Key Missing" to the key `BlueZ` still holds, and
/// `BlueZ` never re-pairs on its own. Enrolling therefore starts from a device without a bond.
#[cfg(target_os = "linux")]
pub(super) async fn forget_bond(peripheral: &Peripheral) -> Result<(), String> {
    let (_, session) = bluez_async::BluetoothSession::new()
        .await
        .map_err(|e| e.to_string())?;
    let path = peripheral.id().to_string();
    let present = || async {
        Ok::<_, String>(
            io(session.get_devices())
                .await?
                .into_iter()
                .find(|device| device.id.to_string() == path),
        )
    };
    if !present().await?.is_some_and(|device| device.paired) {
        return Ok(());
    }
    let adapter = path
        .rsplit_once('/')
        .map(|(adapter, _)| adapter.to_owned())
        .ok_or_else(|| format!("Unexpected BlueZ device path {path}"))?;
    let (resource, connection) =
        dbus_tokio::connection::new_system_sync().map_err(|e| e.to_string())?;
    let resource = tokio::spawn(resource);
    let removed =
        dbus::nonblock::Proxy::new("org.bluez", adapter, Duration::from_secs(5), connection)
            .method_call::<(), _, _, _>(
                "org.bluez.Adapter1",
                "RemoveDevice",
                (dbus::Path::new(path.as_str())?,),
            )
            .await
            .map_err(|e| e.to_string());
    resource.abort();
    removed?;
    // The marker advertises during enrollment, so scanning recreates the device object.
    tokio::time::timeout(Duration::from_secs(10), async {
        while present().await?.is_none() {
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        Ok::<_, String>(())
    })
    .await
    .map_err(|_elapsed| {
        "Bluetooth did not find the marker again after removing its old pairing".to_string()
    })?
}

/// Pairs `peripheral` with an explicit `BlueZ` `Pair` request, since btleplug exposes no
/// bonding API.
#[cfg(target_os = "linux")]
pub(super) async fn pair(peripheral: &Peripheral) -> Result<(), String> {
    let (_, session) = bluez_async::BluetoothSession::new()
        .await
        .map_err(|e| e.to_string())?;
    let id = peripheral.id().to_string();
    let device = io(session.get_devices())
        .await?
        .into_iter()
        .find(|device| device.id.to_string() == id)
        .ok_or_else(|| format!("BlueZ device {id} unavailable"))?;
    crate::device_tasks::native_ble::pair_device(&session, &device)
        .await
        .map_err(|e| e.to_string())
}

#[cfg(target_os = "windows")]
pub(super) async fn pair(peripheral: &Peripheral) -> Result<(), String> {
    use windows::Devices::Bluetooth::BluetoothLEDevice;
    use windows::Devices::Enumeration::{DevicePairingProtectionLevel, DevicePairingResultStatus};
    let mut address = 0u64;
    for byte in peripheral.address().into_inner() {
        address = (address << 8) | u64::from(byte);
    }
    let device = BluetoothLEDevice::FromBluetoothAddressAsync(address)
        .map_err(|e| e.to_string())?
        .await
        .map_err(|e| e.to_string())?;
    let pairing = device
        .DeviceInformation()
        .and_then(|info| info.Pairing())
        .map_err(|e| e.to_string())?;
    if !pairing.IsPaired().map_err(|e| e.to_string())? {
        let result = pairing
            .PairWithProtectionLevelAsync(DevicePairingProtectionLevel::Encryption)
            .map_err(|e| e.to_string())?
            .await
            .map_err(|e| e.to_string())?;
        let status = result.Status().map_err(|e| e.to_string())?;
        if status != DevicePairingResultStatus::Paired
            && status != DevicePairingResultStatus::AlreadyPaired
        {
            return Err(format!("Windows Bluetooth pairing failed: {status:?}"));
        }
    }
    if !pairing.IsPaired().map_err(|e| e.to_string())? {
        return Err("Windows did not establish a bond".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use odyssey_hub_common::accessory::AccessoryType;

    use super::*;

    #[test]
    fn service_data_detects_nameless_marker_without_assuming_pairing_mode() {
        let marker = Uuid::from_bytes(marker_control::SERVICE_UUID);
        let mut service_data = HashMap::from([(
            marker,
            vec![odyssey_protocol::MARKER_PAIRING_STATE_REVISION, 180],
        )]);
        assert_eq!(
            detected_type("", &[], &service_data),
            Some(AccessoryType::MarkerControlBoard)
        );
        assert_eq!(advertised_pairing_window(&service_data), Some(180));
        for data in [vec![], vec![1], vec![1, 181], vec![2, 30], vec![1, 30, 0]] {
            service_data.insert(marker, data);
            assert_eq!(advertised_pairing_window(&service_data), None);
        }
        service_data.clear();
        assert_eq!(advertised_pairing_window(&service_data), None);
        assert_eq!(detected_type("", &[], &service_data), None);
        assert_eq!(
            detected_type("Odyssey Marker", &[], &service_data),
            Some(AccessoryType::MarkerControlBoard)
        );
        assert_eq!(
            detected_type("", &[marker], &service_data),
            Some(AccessoryType::MarkerControlBoard)
        );
        service_data.insert(
            Uuid::from_bytes(marker_control::DEMAND_UUID),
            vec![odyssey_protocol::MARKER_PAIRING_STATE_REVISION, 30],
        );
        assert_eq!(advertised_pairing_window(&service_data), None);
        assert_eq!(detected_type("", &[], &service_data), None);
        service_data.insert(
            marker,
            vec![odyssey_protocol::MARKER_PAIRING_STATE_REVISION, 0],
        );
        assert_eq!(advertised_pairing_window(&service_data), Some(0));
    }
}
