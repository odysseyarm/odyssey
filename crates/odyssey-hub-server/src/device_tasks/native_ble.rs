//! The system Bluetooth adapter as a host for ATS Lite units: pairing a unit with it and
//! finding the bonded units that are in reach. Addresses are `[u8; 6]` in the unit's own
//! order, least significant byte first, the order of a unit's uuid and `BondSlot::bd_addr`.
//! A unit's address is `odyssey_protocol::control::ble_address` of its uuid. `BlueZ` prints
//! and parses the reverse.

#[cfg(target_os = "linux")]
mod bluez {
    use std::pin::pin;
    use std::time::Duration;

    use bluez_async::{
        AdapterId, AdapterInfo, AddressType, BluetoothError, BluetoothEvent, BluetoothSession,
        DeviceEvent, DeviceId, DeviceInfo, DiscoveryFilter, MacAddress, Transport,
    };
    use futures::StreamExt as _;
    use tokio::sync::Mutex;
    use tokio::task::JoinHandle;
    use tokio_util::task::AbortOnDropHandle;
    use uuid::Uuid;

    const TRACKER_SERVICE: Uuid = Uuid::from_u128(odyssey_protocol::control::TRACKER_SERVICE_UUID);

    const BLUEZ_CALL_TIMEOUT: Duration = Duration::from_secs(8);
    /// The unit advertises in pairing mode for as long as the user left it, so this only
    /// bounds a unit that is out of range or not in pairing mode.
    const DISCOVERY_TIMEOUT: Duration = Duration::from_secs(20);
    const PAIR_TIMEOUT: Duration = Duration::from_secs(25);

    fn mac_address(unit: [u8; 6]) -> MacAddress {
        let mut display_order = unit;
        display_order.reverse();
        MacAddress::from(display_order)
    }

    fn unit_address(mac: MacAddress) -> [u8; 6] {
        let mut unit = <[u8; 6]>::from(mac);
        unit.reverse();
        unit
    }

    async fn call<T>(
        what: &'static str,
        limit: Duration,
        future: impl Future<Output = Result<T, BluetoothError>>,
    ) -> eros::Result<T> {
        match tokio::time::timeout(limit, future).await {
            Ok(Ok(value)) => Ok(value),
            Ok(Err(e)) => Err(eros::error!("{what}: {e}")),
            Err(_elapsed) => Err(eros::error!("{what}: timed out")),
        }
    }

    /// The adapters that are on. Discovery would turn on the others, which isn't for the hub to do.
    async fn adapters_in_use(session: &BluetoothSession) -> eros::Result<Vec<AdapterId>> {
        let adapters = call(
            "BlueZ adapter list",
            BLUEZ_CALL_TIMEOUT,
            session.get_adapters(),
        )
        .await?;
        Ok(adapters
            .into_iter()
            .filter(|adapter| adapter.powered)
            .map(|adapter| adapter.id)
            .collect())
    }

    /// Starts discovery, clearing a stale session when `BlueZ` answers `InProgress`.
    ///
    /// FIXME: `BlueZ` can stop scanning without telling anyone and then refuses every new
    /// `StartDiscovery`, until discovery is stopped or the adapter restarts. Remove this
    /// once <https://github.com/bluez/bluez/issues/1554> is fixed.
    ///
    /// The wedge could not be reproduced on demand, so this recovery is untested.
    /// Stopping discovery may not clear it, and restarting the adapter might.
    async fn start_discovery(session: &BluetoothSession, adapter: &AdapterId) -> eros::Result<()> {
        // Otherwise `BlueZ` looks for classic Bluetooth devices part of the time and misses
        // trackers. It combines what all programs ask for.
        let filter = DiscoveryFilter {
            transport: Some(Transport::Le),
            ..DiscoveryFilter::default()
        };
        let first = call(
            "BlueZ discovery",
            BLUEZ_CALL_TIMEOUT,
            session.start_discovery_on_adapter_with_filter(adapter, &filter),
        )
        .await;
        match first {
            Err(e) if e.to_string().to_ascii_lowercase().contains("in progress") => {
                tracing::warn!("BlueZ reports discovery in progress; restarting it");
                let _ = call(
                    "BlueZ stop discovery",
                    BLUEZ_CALL_TIMEOUT,
                    session.stop_discovery_on_adapter(adapter),
                )
                .await;
                call(
                    "BlueZ discovery",
                    BLUEZ_CALL_TIMEOUT,
                    session.start_discovery_on_adapter_with_filter(adapter, &filter),
                )
                .await
            }
            other => other,
        }
    }

    /// A value that lives as long as a task, opened on first use and again after the task ended.
    struct Shared<T>(Mutex<Option<(T, JoinHandle<()>)>>);

    impl<T: Clone> Shared<T> {
        const fn new() -> Self {
            Self(Mutex::const_new(None))
        }

        async fn get(
            &self,
            open: impl Future<Output = eros::Result<(T, JoinHandle<()>)>>,
        ) -> eros::Result<T> {
            let mut shared = self.0.lock().await;
            if let Some((value, task)) = &*shared
                && !task.is_finished()
            {
                return Ok(value.clone());
            }
            let (value, task) = open.await?;
            *shared = Some((value.clone(), task));
            Ok(value)
        }
    }

    /// The hub's one connection to `BlueZ`. bluez-async never closes a connection, not even when
    /// its session is dropped, and the system bus allows each user only so many.
    pub(crate) async fn session() -> eros::Result<BluetoothSession> {
        static SESSION: Shared<BluetoothSession> = Shared::new();
        SESSION
            .get(async {
                let (connection, session) = BluetoothSession::new()
                    .await
                    .map_err(|e| eros::error!("BlueZ is unavailable: {e}"))?;
                let connection = tokio::spawn(async move {
                    if let Err(e) = connection.await {
                        tracing::warn!("Lost the connection to BlueZ: {e}");
                    }
                });
                Ok((session, connection))
            })
            .await
    }

    /// The adapter used when none was chosen: the first one that is on, or the first one if all
    /// are off. `BlueZ` lists its adapters in no fixed order, so this goes by their names, hci0
    /// first.
    pub(crate) fn default_adapter(adapters: &[AdapterInfo]) -> Option<&AdapterInfo> {
        adapters.iter().min_by_key(|adapter| {
            let name = adapter.id.to_string();
            (!adapter.powered, name.len(), name)
        })
    }

    /// Pairs `device` with an explicit `BlueZ` `Pair` request, since btleplug exposes no
    /// bonding API.
    pub(crate) async fn pair_device(
        session: &BluetoothSession,
        device: &DeviceInfo,
    ) -> eros::Result<()> {
        if !device.paired {
            call(
                "BlueZ pairing",
                PAIR_TIMEOUT,
                session.pair_with_timeout(&device.id, PAIR_TIMEOUT),
            )
            .await?;
        }
        let paired = call(
            "BlueZ device lookup",
            BLUEZ_CALL_TIMEOUT,
            session.get_device_info(&device.id),
        )
        .await?
        .paired;
        eros::ensure!(paired, "BlueZ did not establish a bond");
        Ok(())
    }

    /// The D-Bus objects of a device and of its adapter. Their ids print without `/org/bluez/`,
    /// which D-Bus refuses.
    fn object_paths(device: &DeviceId) -> (dbus::Path<'static>, dbus::Path<'static>) {
        (device.clone().into(), device.adapter().into())
    }

    /// Removes `device` from `BlueZ` with its bond. While `BlueZ` looks for devices, it lists this
    /// one again as soon as it advertises.
    ///
    /// bluez-async has no call for it.
    pub(crate) async fn remove_device(device: &DeviceId) -> eros::Result<()> {
        let (resource, connection) = dbus_tokio::connection::new_system_sync()
            .map_err(|e| eros::error!("BlueZ is unavailable: {e}"))?;
        // Closes the connection when this ends, also when it is canceled.
        let _resource = AbortOnDropHandle::new(tokio::spawn(resource));
        let (device, adapter) = object_paths(device);
        dbus::nonblock::Proxy::new("org.bluez", adapter, BLUEZ_CALL_TIMEOUT, connection)
            .method_call::<(), _, _, _>("org.bluez.Adapter1", "RemoveDevice", (device,))
            .await
            .map_err(|e| eros::error!("BlueZ device removal: {e}"))
    }

    /// A unit that `BlueZ` has a bond with is removed first. The unit may have dropped its side,
    /// and `BlueZ` doesn't pair with a device it has a bond with.
    pub(crate) async fn pair(unit: [u8; 6]) -> eros::Result<()> {
        let session = session().await?;
        let mac = mac_address(odyssey_protocol::control::ble_address(unit));
        // Subscribe before looking, so a device found in between is not missed.
        let events = session
            .event_stream()
            .await
            .map_err(|e| eros::error!("BlueZ events: {e}"))?;
        let mut events = pin!(events);
        let adapters = adapters_in_use(&session).await?;
        eros::ensure!(!adapters.is_empty(), "Bluetooth is off");
        for adapter in &adapters {
            start_discovery(&session, adapter).await?;
        }
        let (bonded, known): (Vec<_>, Vec<_>) = call(
            "BlueZ device list",
            BLUEZ_CALL_TIMEOUT,
            session.get_devices(),
        )
        .await?
        .into_iter()
        .filter(|device| device.mac_address == mac && adapters.contains(&device.id.adapter()))
        .partition(|device| device.paired);
        for device in bonded {
            remove_device(&device.id).await?;
        }
        let device = if let Some(device) = known.into_iter().next() {
            device
        } else {
            let found = tokio::time::timeout(DISCOVERY_TIMEOUT, async {
                while let Some(event) = events.next().await {
                    let BluetoothEvent::Device {
                        id,
                        event: DeviceEvent::Discovered,
                    } = event
                    else {
                        continue;
                    };
                    if let Ok(info) = session.get_device_info(&id).await
                        && info.mac_address == mac
                    {
                        return Some(info);
                    }
                }
                None
            })
            .await;
            found
                .ok()
                .flatten()
                .ok_or_else(|| eros::error!("The unit is not advertising"))?
        };
        pair_device(&session, &device).await
    }

    pub(crate) async fn adapter_addresses() -> Vec<[u8; 6]> {
        let Ok(session) = session().await else {
            return Vec::new();
        };
        call(
            "BlueZ adapter list",
            BLUEZ_CALL_TIMEOUT,
            session.get_adapters(),
        )
        .await
        .unwrap_or_default()
        .iter()
        .map(|adapter| unit_address(adapter.mac_address))
        .collect()
    }

    fn is_tracker(
        paired: bool,
        address_type: AddressType,
        services: &std::collections::HashMap<Uuid, Vec<u8>>,
    ) -> bool {
        paired && address_type == AddressType::Random && services.contains_key(&TRACKER_SERVICE)
    }

    /// A `BlueZ` session that lists the units bonded to this host.
    pub(crate) struct BondedUnits {
        session: BluetoothSession,
        /// The adapters that look for units. Turning one off ends its discovery.
        discovering: Vec<AdapterId>,
    }

    impl BondedUnits {
        pub(crate) async fn connect() -> eros::Result<Self> {
            Ok(Self {
                session: session().await?,
                discovering: Vec::new(),
            })
        }

        /// Bonded units whose advertisement `BlueZ` has seen or that it holds a link to.
        ///
        /// Service data may not be available until discovery starts.
        pub(crate) async fn in_reach(&mut self) -> eros::Result<Vec<[u8; 6]>> {
            let devices = call(
                "BlueZ device list",
                BLUEZ_CALL_TIMEOUT,
                self.session.get_devices(),
            )
            .await?;
            if devices
                .iter()
                .any(|device| device.paired && device.address_type == AddressType::Random)
            {
                let adapters = adapters_in_use(&self.session).await?;
                self.discovering.retain(|id| adapters.contains(id));
                for adapter in adapters {
                    if !self.discovering.contains(&adapter) {
                        start_discovery(&self.session, &adapter).await?;
                        self.discovering.push(adapter);
                    }
                }
            }
            Ok(devices
                .iter()
                .filter(|device| {
                    is_tracker(device.paired, device.address_type, &device.service_data)
                })
                .filter(|device| device.connected || device.rssi.is_some())
                .map(|device| unit_address(device.mac_address))
                .collect())
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn unit_order_is_the_reverse_of_the_bluez_display_order() {
            let unit = [0x01, 0x02, 0x03, 0x04, 0x05, 0xC6];
            let mac = mac_address(unit);
            assert_eq!(mac.to_string(), "C6:05:04:03:02:01");
            assert_eq!(unit_address(mac), unit);
        }

        fn adapter(name: &str, powered: bool) -> AdapterInfo {
            AdapterInfo {
                id: serde_json::from_value(serde_json::json!({
                    "object_path": format!("/org/bluez/{name}")
                }))
                .expect("adapter path"),
                mac_address: mac_address([0; 6]),
                address_type: AddressType::Public,
                name: String::new(),
                alias: String::new(),
                modalias: "usb:v1D6Bp0246d0540".parse().expect("modalias"),
                powered,
                discovering: false,
            }
        }

        #[test]
        fn a_device_and_its_adapter_have_whole_paths() {
            let path = "/org/bluez/hci0/dev_C0_48_4D_00_00_01";
            let id = serde_json::from_value(serde_json::json!({ "object_path": path }));
            let (device, adapter) = object_paths(&id.expect("device path"));
            assert_eq!(&*device, path);
            assert_eq!(&*adapter, "/org/bluez/hci0");
        }

        #[test]
        fn the_default_adapter_does_not_depend_on_the_order_bluez_lists_them_in() {
            let chosen = |adapters: &[AdapterInfo]| {
                default_adapter(adapters).map(|adapter| adapter.id.to_string())
            };
            let mut adapters = [
                adapter("hci10", true),
                adapter("hci2", true),
                adapter("hci1", false),
            ];
            for _ in 0..adapters.len() {
                adapters.rotate_left(1);
                assert_eq!(chosen(&adapters).as_deref(), Some("hci2"));
            }
            for adapter in &mut adapters {
                adapter.powered = false;
            }
            assert_eq!(chosen(&adapters).as_deref(), Some("hci1"));
            assert_eq!(chosen(&[]), None);
        }

        #[tokio::test]
        async fn one_connection_is_shared_until_it_is_lost() {
            let shared = Shared::new();
            let open = |id: u8| async move { Ok((id, tokio::spawn(std::future::pending()))) };
            shared
                .get(async { Err(eros::error!("no system bus")) })
                .await
                .expect_err("nothing to share yet");
            assert_eq!(shared.get(open(1)).await.expect("opens"), 1);
            assert_eq!(shared.get(open(2)).await.expect("shares"), 1);
            {
                let held = shared.0.lock().await;
                let (_, connection) = held.as_ref().expect("a connection is held");
                connection.abort();
                while !connection.is_finished() {
                    tokio::task::yield_now().await;
                }
            }
            assert_eq!(shared.get(open(3)).await.expect("opens again"), 3);
        }

        #[test]
        fn marker_advertisements_do_not_select_tracker_transport() {
            let marker = Uuid::from_bytes(odyssey_protocol::marker_control::SERVICE_UUID);
            let mut services = std::collections::HashMap::from([(marker, vec![1, 0])]);
            assert!(!is_tracker(true, AddressType::Random, &services));
            services.insert(TRACKER_SERVICE, vec![0]);
            assert!(is_tracker(true, AddressType::Random, &services));
            assert!(!is_tracker(false, AddressType::Random, &services));
        }
    }
}

#[cfg(target_os = "linux")]
pub(crate) use bluez::{BondedUnits, default_adapter, pair_device, remove_device, session};

/// Pairs the system Bluetooth adapter with the unit whose BLE address is `unit`. The unit
/// must already be in pairing mode.
///
/// # Errors
/// Returns an error when `BlueZ` is unavailable, the unit does not advertise within the
/// discovery window, or the pairing is refused.
#[cfg(target_os = "linux")]
pub(crate) fn pair(unit: [u8; 6]) -> impl Future<Output = eros::Result<()>> + Send {
    bluez::pair(unit)
}

/// Identity addresses of the system's Bluetooth adapters. Empty when `BlueZ` is unavailable.
#[cfg(target_os = "linux")]
pub(crate) fn adapter_addresses() -> impl Future<Output = Vec<[u8; 6]>> + Send {
    bluez::adapter_addresses()
}

/// Pairs the system Bluetooth adapter with the unit whose BLE address is `unit`.
///
/// # Errors
/// Always: only Linux reaches units through the system Bluetooth adapter.
#[cfg(not(target_os = "linux"))]
pub(crate) async fn pair(_unit: [u8; 6]) -> eros::Result<()> {
    eros::bail!("Pairing through the system Bluetooth adapter is only supported on Linux")
}

/// Identity addresses of the system's Bluetooth adapters. Always empty off Linux.
#[cfg(not(target_os = "linux"))]
pub(crate) async fn adapter_addresses() -> Vec<[u8; 6]> {
    Vec::new()
}
