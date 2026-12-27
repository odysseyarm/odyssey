//! The host's own Bluetooth adapters as accessory radios, through btleplug: listing them,
//! discovering accessories, and pairing, with the `BlueZ` bond cleanup enrollment needs on
//! Linux.

use std::collections::{HashMap, HashSet};
use std::time::Duration;

#[cfg(target_os = "linux")]
use btleplug::api::CentralState;
use btleplug::api::{Central as _, Manager as _, Peripheral as _, ScanFilter};
use btleplug::platform::{Adapter, Manager, Peripheral};
use futures::StreamExt as _;
use futures::stream::BoxStream;
use odyssey_hub_common::accessory::{AccessoryRadio, AccessoryType, DiscoveredAccessory};
use odyssey_protocol::marker_control;
use tokio::sync::watch;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;
#[cfg(target_os = "linux")]
use tokio_util::task::AbortOnDropHandle;
use uuid::Uuid;

use super::transport::{NEARBY_TIMEOUT, PairingWindows, cache_discovery, profile, unix_time_ms};
use super::{RadioBackend, RadioDescriptor, RadioEvent, detected_type, io};
#[cfg(target_os = "linux")]
use crate::device_tasks::native_ble;

/// What a scan on a host radio starts from.
#[cfg(target_os = "linux")]
pub(super) type NativeRadio = Adapter;
/// What a scan on a host radio starts from. Each scan makes its own adapter ([`scan_adapter`]).
#[cfg(not(target_os = "linux"))]
pub(super) type NativeRadio = Manager;

/// Makes the adapter for one scan. A scan that ended can't be started again on its adapter, and
/// btleplug never frees what an adapter registers with the system, so none is made just to look
/// at the radio.
#[cfg(not(target_os = "linux"))]
async fn scan_adapter(manager: &Manager) -> Result<Adapter, String> {
    io(manager.adapters())
        .await?
        .into_iter()
        .next()
        .ok_or_else(|| "No Bluetooth adapter".into())
}

pub(super) struct NativeManager {
    manager: Manager,
}

impl NativeManager {
    pub(super) async fn new() -> Result<Self, String> {
        Ok(Self {
            manager: io(Manager::new()).await?,
        })
    }

    #[cfg(target_os = "linux")]
    pub(super) async fn enumerate(&self) -> Result<Vec<RadioDescriptor>, String> {
        let adapters = io(self.manager.adapters()).await?;
        let bluez = io(bluez().await?.get_adapters()).await?;
        let default = native_ble::default_adapter(&bluez).map(|adapter| &adapter.id);
        let mut radios = Vec::new();
        for adapter in adapters {
            let description = io(adapter.adapter_info()).await?;
            let info = bluez
                .iter()
                .find(|info| {
                    description.split_whitespace().next() == Some(info.id.to_string().as_str())
                })
                .ok_or_else(|| format!("No stable BlueZ identity for {description}"))?;
            radios.push(RadioDescriptor {
                radio: AccessoryRadio::Native {
                    id: info.mac_address.to_string(),
                },
                name: format!("{} ({})", info.alias, info.mac_address),
                is_default: default == Some(&info.id),
                available: info.powered,
                backend: RadioBackend::Native(adapter),
            });
        }
        Ok(radios)
    }

    #[cfg(not(target_os = "linux"))]
    pub(super) async fn enumerate(&self) -> Result<Vec<RadioDescriptor>, String> {
        // Windows ends a scan for good when the radio turns off. The radio is not listed while it
        // is off, so that turning it on starts a new one.
        #[cfg(target_os = "windows")]
        if !windows_radio_present().await? {
            return Ok(Vec::new());
        }
        Ok(vec![RadioDescriptor {
            radio: AccessoryRadio::System,
            name: "System Bluetooth".into(),
            is_default: true,
            available: true,
            backend: RadioBackend::Native(self.manager.clone()),
        }])
    }
}

/// Whether this computer has a Bluetooth radio. Fails while the radio is off.
#[cfg(target_os = "windows")]
async fn windows_radio_present() -> Result<bool, String> {
    use windows::Devices::Radios::{Radio, RadioKind, RadioState};

    let radios = Radio::GetRadiosAsync()
        .map_err(|e| e.to_string())?
        .await
        .map_err(|e| e.to_string())?;
    let mut present = false;
    for radio in radios {
        if radio.Kind() == Ok(RadioKind::Bluetooth) {
            present = true;
            if !matches!(radio.State(), Ok(RadioState::Off | RadioState::Disabled)) {
                return Ok(true);
            }
        }
    }
    if present {
        return Err("The Bluetooth radio is off".into());
    }
    Ok(false)
}

#[cfg(target_os = "linux")]
async fn bluez() -> Result<bluez_async::BluetoothSession, String> {
    native_ble::session().await.map_err(|e| e.to_string())
}

/// What a scan tells besides the system's list of devices.
enum ScanNews {
    /// The device with this id advertised.
    Heard(String),
    /// The radio was turned on or off, which ended the scan.
    #[cfg_attr(
        not(target_os = "windows"),
        expect(dead_code, reason = "only Windows ends a scan with its radio")
    )]
    RadioSwitched,
}

#[cfg(target_os = "linux")]
async fn scan_news(_adapter: &Adapter) -> Result<BoxStream<'static, ScanNews>, String> {
    use bluez_async::{BluetoothEvent, DeviceEvent};

    // The adapter's own events ask BlueZ about the device again for every advertisement.
    let events = io(bluez().await?.event_stream()).await?;
    Ok(events
        .filter_map(|event| {
            std::future::ready(match event {
                BluetoothEvent::Device {
                    id,
                    event:
                        DeviceEvent::Rssi { .. }
                        | DeviceEvent::ServiceData { .. }
                        | DeviceEvent::ManufacturerData { .. },
                } => Some(ScanNews::Heard(id.to_string())),
                _ => None,
            })
        })
        .boxed())
}

#[cfg(not(target_os = "linux"))]
async fn scan_news(adapter: &Adapter) -> Result<BoxStream<'static, ScanNews>, String> {
    use btleplug::api::CentralEvent;

    let events = io(adapter.events()).await?;
    Ok(events
        .filter_map(|event| {
            std::future::ready(match event {
                CentralEvent::DeviceDiscovered(id)
                | CentralEvent::DeviceUpdated(id)
                | CentralEvent::ManufacturerDataAdvertisement { id, .. }
                | CentralEvent::ServiceDataAdvertisement { id, .. }
                | CentralEvent::ServicesAdvertisement { id, .. } => {
                    Some(ScanNews::Heard(id.to_string()))
                }
                #[cfg(target_os = "windows")]
                CentralEvent::StateUpdate(_) => Some(ScanNews::RadioSwitched),
                _ => None,
            })
        })
        .boxed())
}

/// When each accessory was last heard. The system's list also has devices that are long gone:
/// `BlueZ` keeps every paired one, and btleplug keeps all it ever saw on the other systems.
#[derive(Default)]
struct LastHeard(HashMap<[u8; 6], Instant>);

impl LastHeard {
    fn hear(&mut self, address: [u8; 6]) {
        self.0.insert(address, Instant::now());
    }

    fn is_near(&self, address: [u8; 6]) -> bool {
        self.0
            .get(&address)
            .is_some_and(|heard| heard.elapsed() < NEARBY_TIMEOUT)
    }
}

pub(super) async fn discover(
    native: NativeRadio,
    radio: AccessoryRadio,
    nearby: watch::Sender<HashMap<[u8; 6], Peripheral>>,
    events: tokio::sync::mpsc::Sender<RadioEvent>,
    cancel: CancellationToken,
) {
    #[cfg(target_os = "linux")]
    let adapter = native;
    #[cfg(not(target_os = "linux"))]
    let adapter = tokio::select! {
        () = cancel.cancelled() => return,
        adapter = scan_adapter(&native) => match adapter {
            Ok(adapter) => adapter,
            Err(error) => {
                let _ = events.send(RadioEvent::RadioError { radio, error }).await;
                return;
            }
        },
    };
    let run = async {
        let mut tick = tokio::time::interval(Duration::from_secs(2));
        let mut discoveries = HashMap::new();
        let mut pairing_windows = PairingWindows::default();
        let mut last_heard = LastHeard::default();
        let mut heard = HashSet::new();
        let mut news = scan_news(&adapter).await?;
        // The first tick comes at once and starts it on Linux.
        #[cfg(not(target_os = "linux"))]
        start_scan(&adapter).await?;
        loop {
            tokio::select! {
                _ = tick.tick() => {}
                news = news.next() => match news {
                    Some(ScanNews::Heard(id)) => {
                        heard.insert(id);
                        continue;
                    }
                    Some(ScanNews::RadioSwitched) => {
                        return Err("The Bluetooth radio was turned on or off".to_string());
                    }
                    None => return Err("Bluetooth stopped reporting devices".to_string()),
                }
            }
            // A replaced worker's late StopDiscovery ends this D-Bus client's discovery, so
            // BlueZ discovery is asked for again on every tick. WinRT adds a handler per start.
            #[cfg(target_os = "linux")]
            if is_on(&adapter).await {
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
                if ty == AccessoryType::MarkerControlBoard
                    && let Some(seconds) = advertised_pairing_window(&properties.service_data)
                {
                    accessory.pairing_window_expires_at_ms =
                        pairing_windows.update(address, seconds, unix_time_ms());
                }
                // A connected marker board doesn't advertise, and stays in the list.
                if heard.contains(&peripheral.id().to_string())
                    || ty == AccessoryType::MarkerControlBoard
                        && last_heard.is_near(address)
                        && io(peripheral.is_connected()).await.unwrap_or(false)
                {
                    last_heard.hear(address);
                }
                if last_heard.is_near(address) {
                    found.push(accessory.clone());
                }
                // One that went silent can still be connected to.
                by_address.insert(address, peripheral);
            }
            heard.clear();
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

/// Whether the user has the adapter on. A scan would turn it on, which isn't for the hub to do.
#[cfg(target_os = "linux")]
async fn is_on(adapter: &Adapter) -> bool {
    matches!(adapter.adapter_state().await, Ok(CentralState::PoweredOn))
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
    let session = bluez().await?;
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
    // Closes the connection when this ends, also when enrollment is canceled.
    let _resource = AbortOnDropHandle::new(tokio::spawn(resource));
    dbus::nonblock::Proxy::new("org.bluez", adapter, Duration::from_secs(5), connection)
        .method_call::<(), _, _, _>(
            "org.bluez.Adapter1",
            "RemoveDevice",
            (dbus::Path::new(path.as_str())?,),
        )
        .await
        .map_err(|e| e.to_string())?;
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
    let session = bluez().await?;
    let id = peripheral.id().to_string();
    let device = io(session.get_devices())
        .await?
        .into_iter()
        .find(|device| device.id.to_string() == id)
        .ok_or_else(|| format!("BlueZ device {id} unavailable"))?;
    native_ble::pair_device(&session, &device)
        .await
        .map_err(|e| e.to_string())
}

/// What Windows knows about its pairing with `peripheral`.
#[cfg(target_os = "windows")]
async fn windows_pairing(
    peripheral: &Peripheral,
) -> Result<windows::Devices::Enumeration::DeviceInformationPairing, String> {
    let mut address = 0u64;
    for byte in peripheral.address().into_inner() {
        address = (address << 8) | u64::from(byte);
    }
    let device = windows::Devices::Bluetooth::BluetoothLEDevice::FromBluetoothAddressAsync(address)
        .map_err(|e| e.to_string())?
        .await
        .map_err(|e| e.to_string())?;
    device
        .DeviceInformation()
        .and_then(|info| info.Pairing())
        .map_err(|e| e.to_string())
}

/// Removes Windows' bond with the marker, if it has one.
///
/// A board keeps one bond, so another computer or its button can have replaced this one. Windows
/// goes on using its key then and never pairs again on its own. Enrolling therefore starts from a
/// device without a bond.
#[cfg(target_os = "windows")]
pub(super) async fn forget_bond(peripheral: &Peripheral) -> Result<(), String> {
    use windows::Devices::Enumeration::DeviceUnpairingResultStatus;

    let pairing = windows_pairing(peripheral).await?;
    if !pairing.IsPaired().map_err(|e| e.to_string())? {
        return Ok(());
    }
    let status = pairing
        .UnpairAsync()
        .map_err(|e| e.to_string())?
        .await
        .and_then(|result| result.Status())
        .map_err(|e| e.to_string())?;
    if status != DeviceUnpairingResultStatus::Unpaired
        && status != DeviceUnpairingResultStatus::AlreadyUnpaired
    {
        return Err(format!(
            "Windows could not remove its old pairing with the marker: {status:?}"
        ));
    }
    Ok(())
}

#[cfg(target_os = "windows")]
pub(super) async fn pair(peripheral: &Peripheral) -> Result<(), String> {
    use windows::Devices::Enumeration::{DevicePairingProtectionLevel, DevicePairingResultStatus};

    let pairing = windows_pairing(peripheral).await?;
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
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn an_accessory_is_near_until_it_was_silent_for_a_minute() {
        let mut last_heard = LastHeard::default();
        assert!(!last_heard.is_near([1; 6]), "listed by the system only");
        last_heard.hear([1; 6]);
        tokio::time::advance(NEARBY_TIMEOUT / 2).await;
        last_heard.hear([2; 6]);
        assert!(last_heard.is_near([1; 6]));
        tokio::time::advance(NEARBY_TIMEOUT / 2).await;
        assert!(!last_heard.is_near([1; 6]));
        assert!(last_heard.is_near([2; 6]));
    }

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
