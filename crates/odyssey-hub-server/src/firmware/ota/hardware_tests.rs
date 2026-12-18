use std::env;
use std::path::PathBuf;

use eros::Context as _;
use nusb::MaybeFuture as _;
use odyssey_protocol::control::ble_address;
use odyssey_usb::device::MuxDevice;
use odyssey_usb_power::topology::{device_location_parent, format_location};
use odyssey_usb_power::ykush3;
use tokio::time::{sleep, timeout};

use super::*;
use crate::firmware::{device_type_from_vid_pid, installable_by_update, pack};

#[derive(Clone, Copy)]
enum Route {
    Usb,
    Bluetooth,
}

struct Tracker {
    uuid: [u8; 6],
    route: Route,
    device: Option<VmDevice>,
}

impl Tracker {
    async fn open(&self) -> eros::Result<VmDevice> {
        let mut devices = nusb::list_devices().await?;
        let device = match self.route {
            Route::Usb => {
                let serial = hex::encode(self.uuid);
                let info = devices
                    .find(|info| {
                        info.vendor_id() == 0x1915
                            && matches!(info.product_id(), 0x5210 | 0x5211)
                            && info
                                .serial_number()
                                .is_some_and(|id| id.eq_ignore_ascii_case(&serial))
                    })
                    .context("assigned USB tracker not found")?;
                VmDevice::connect_usb(info).await?.into_device()?
            }
            Route::Bluetooth => {
                let address = ble_address(self.uuid);
                let mut relay = None;
                for info in devices.filter(|info| {
                    device_type_from_vid_pid(info.vendor_id(), info.product_id()) == Some("dongle")
                }) {
                    let mux = MuxDevice::connect_usb(info).await?.into_device()?;
                    if mux.request_devices().await?.contains(&address) {
                        relay = Some(mux);
                        break;
                    }
                }
                VmDevice::connect_via_mux(relay.context("no relay lists this tracker")?, address)
                    .await?
                    .into_device()?
            }
        };
        eros::ensure!(device.hello().serial == self.uuid, "tracker UUID mismatch");
        Ok(device)
    }

    fn connected(&self) -> &VmDevice {
        self.device
            .as_ref()
            .expect("link is open outside reconnect")
    }

    async fn reconnect(&mut self) -> eros::Result<()> {
        self.device = None;
        self.device = Some(
            timeout(Duration::from_secs(120), async {
                loop {
                    sleep(Duration::from_secs(2)).await;
                    if let Ok(device) = self.open().await {
                        break device;
                    }
                }
            })
            .await
            .context("assigned tracker did not reconnect")?,
        );
        Ok(())
    }
}

impl OtaTransport for Tracker {
    async fn send_data(
        &mut self,
        _image: Image,
        bytes: &[u8],
        _chunk_size: usize,
    ) -> Result<(), OtaError> {
        for (offset, data, crc) in ota::nrf_dfu::objects(bytes) {
            write_ota_object(
                self.connected(),
                bytes.len(),
                u32::try_from(offset).map_err(|_overflow| OtaError::InvalidImage("image"))?,
                data,
                crc,
            )
            .await
            .map_err(OtaError::Transport)?;
        }
        Ok(())
    }

    async fn exchange(&mut self, frame: &[u8]) -> Result<[u8; ota::STATUS_LEN], String> {
        self.connected()
            .ota_exchange(frame)
            .await
            .map_err(|error| error.to_string())
    }

    async fn verify_reconnected(&mut self, expected: Expected<'_>) -> Result<bool, String> {
        self.reconnect().await.map_err(|error| error.to_string())?;
        let hello = self.connected().hello();
        let matches = |want: Option<&FirmwareVersion>, got: odyssey_protocol::FirmwareVersion| {
            want.is_none_or(|version| got.known().map(Into::into) == Some(*version))
        };
        Ok(matches(expected.app, hello.firmware_version)
            && matches(expected.netcore, hello.netcore_version)
            && matches(expected.bootloader, hello.bootloader_version))
    }
}

pub(in crate::firmware) async fn wait_for_confirmation(
    uuid: [u8; 6],
    device: VmDevice,
) -> eros::Result<()> {
    let mut tracker = Tracker {
        uuid,
        route: Route::Usb,
        device: Some(device),
    };
    query_until_ready(&mut tracker).await?;
    Ok(())
}

#[tokio::test]
#[ignore = "flashes ODYSSEY_HIL_UUID over USB from ODYSSEY_FIRMWARE_PACK_DIR"]
async fn usb_ota_confirms_release() -> eros::Result<()> {
    update(Route::Usb, Scenario::Release).await
}

#[tokio::test]
#[ignore = "flashes a different application on ODYSSEY_HIL_UUID and lets approval time out"]
async fn usb_ota_reverts_unconfirmed_application() -> eros::Result<()> {
    update(Route::Usb, Scenario::TrialTimeout).await
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "cuts power three times on a batteryless tracker; assign ODYSSEY_HIL_UUID, ODYSSEY_FIRMWARE_PACK_DIR, ODYSSEY_RIG_YKUSH, and ODYSSEY_RIG_PORT"]
async fn usb_ota_survives_power_loss() -> eros::Result<()> {
    update(Route::Usb, Scenario::AppPowerLoss).await
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "cuts YKUSH3 power during net-core installation; assign a batteryless tracker and a net-only upgrade"]
async fn usb_ota_retries_net_core_after_power_loss() -> eros::Result<()> {
    update(Route::Usb, Scenario::NetPowerLoss).await
}

#[tokio::test]
#[ignore = "requires a newer net core and a trial application that fails sensor initialization"]
async fn usb_ota_failed_trial_keeps_new_net_core() -> eros::Result<()> {
    update(Route::Usb, Scenario::Rollback).await
}

#[tokio::test]
#[ignore = "requires ODYSSEY_HIL_UUID, a paired dongle, and a USB-connected tracker"]
async fn bluetooth_matches_usb_after_recovery() -> eros::Result<()> {
    let mut uuid = [0; 6];
    hex::decode_to_slice(env::var("ODYSSEY_HIL_UUID")?, &mut uuid)?;
    let mut tracker = Tracker {
        uuid,
        route: Route::Usb,
        device: None,
    };
    let usb = tracker.open().await?;
    tracker.route = Route::Bluetooth;
    tracker.device = Some(tracker.open().await?);
    query_until_ready(&mut tracker).await?;
    let radio = tracker.connected().hello();
    assert_eq!(radio.netcore_version, usb.hello().netcore_version);
    assert_eq!(radio.firmware_version, usb.hello().firmware_version);
    Ok(())
}

enum Scenario {
    Release,
    TrialTimeout,
    Rollback,
    AppPowerLoss,
    NetPowerLoss,
}

async fn update(route: Route, scenario: Scenario) -> eros::Result<()> {
    let mut uuid = [0; 6];
    hex::decode_to_slice(env::var("ODYSSEY_HIL_UUID")?, &mut uuid)?;
    let mut tracker = Tracker {
        uuid,
        route,
        device: None,
    };
    tracker.device = Some(tracker.open().await?);
    let hello = tracker.connected().hello();
    let pid = hello.product_id;
    let Some(device_type @ ("atslite1" | "legacy-atslite1")) =
        device_type_from_vid_pid(0x1915, pid)
    else {
        eros::bail!("not an ATS Lite");
    };
    let dir = PathBuf::from(env::var("ODYSSEY_FIRMWARE_PACK_DIR")?);
    let loaded = pack::load_manifest(&dir)?;
    let board = loaded
        .manifest
        .devices
        .get(device_type)
        .context("no release for this tracker")?;
    let [entry] = board.firmwares.as_slice() else {
        eros::bail!("assign a pack with exactly one release for {device_type}");
    };
    let boot = firmware_semver(hello.bootloader_version.into())
        .context("tracker did not report its bootloader version")?;
    eros::ensure!(
        installable_by_update(&board.oldest_updatable_bootloader, entry, Some(&boot)),
        "incompatible bootloader layout"
    );
    let mut files = std::collections::HashMap::new();
    for (name, file) in &entry.files {
        let source = entry.asset_source(name).context("missing asset version")?;
        let data = pack::read_file(&dir, device_type, source, name, &file.sha256, file.size)?;
        files.insert(name.as_str(), (data, file));
    }
    let image = |key: &str| {
        files
            .get(key)
            .map(|(bytes, manifest)| VerifiedImage { bytes, manifest })
    };
    eros::ensure!(
        hello.firmware_version.known().is_some() && hello.netcore_version.known().is_some(),
        "tracker did not report its application and net-core versions"
    );
    let expected_app = entry.version.parse::<odyssey_protocol::FirmwareVersion>()?;
    let original_app = hello.firmware_version;
    let images = Images {
        device_type,
        application: None,
        app_a: image("app-a"),
        app_b: image("app-b"),
        netcore: image("net-core"),
        bootloader: image("stage2-bootloader"),
        app_version: expected_app.into(),
        running_app: original_app.into(),
        running_netcore: hello.netcore_version.into(),
        known_bootloader_floor: &boot,
    };
    println!(
        "Running app {}, bootloader {boot}, net core {}",
        hello.firmware_version, hello.netcore_version
    );
    let before = query_until_ready(&mut tracker).await?;
    let net_upgrade = images.netcore.and_then(|image| {
        let target = image.manifest.version.as_ref()?;
        target
            .cmp_precedence(&firmware_semver(images.running_netcore)?)
            .is_gt()
            .then_some((image.bytes, target))
    });
    if matches!(scenario, Scenario::TrialTimeout) {
        eros::ensure!(
            boot >= entry.requires_bootloader
                && images.running_app != images.app_version
                && net_upgrade.is_none()
                && firmware_semver(images.running_netcore)
                    .is_some_and(|version| version >= entry.requires_netcore),
            "use an application-only upgrade for the installed bootloader and net core"
        );
        let app = match before.app_slot {
            1 => images.app_a,
            2 => images.app_b,
            _ => None,
        }
        .context("missing inactive bank")?;
        transfer(&mut tracker, Image::Application, app.bytes, LinkMtu::Packet).await?;
        exchange(&mut tracker, Request::Commit).await?;
        tracker.reconnect().await?;
        assert_eq!(tracker.connected().hello().firmware_version, expected_app);
        assert!(matches!(
            exchange(&mut tracker, Request::Query).await,
            Err(OtaError::Device(Code::Starting))
        ));
        assert!(matches!(
            exchange(&mut tracker, Request::Confirm).await,
            Err(OtaError::Device(Code::Starting))
        ));
        assert!(matches!(
            query_until_ready(&mut tracker).await,
            Err(OtaError::Device(Code::AwaitingConfirmation))
        ));
        sleep(Duration::from_secs(better_ota::HOST_CONFIRM_TIMEOUT_SECS)).await;
        tracker.reconnect().await?;
        let restored = query_until_ready(&mut tracker).await?;
        assert_eq!(restored.app_slot, before.app_slot);
        assert_eq!(tracker.connected().hello().firmware_version, original_app);
        return Ok(());
    }
    if matches!(scenario, Scenario::Rollback) {
        let (_, target) = net_upgrade.context("requires a newer net core")?;
        eros::ensure!(
            boot >= entry.requires_bootloader && images.running_app != images.app_version,
            "use a failing trial for the installed bootloader"
        );
        let result = send(&mut tracker, LinkMtu::Packet, entry, images).await;
        assert!(
            matches!(
                result,
                Err(OtaError::SensorFailed | OtaError::VersionMismatch)
            ),
            "{result:?}"
        );
        timeout(Duration::from_secs(120), async {
            loop {
                tracker.reconnect().await?;
                if tracker.connected().hello().firmware_version == original_app {
                    return eros::Result::Ok(());
                }
            }
        })
        .await??;
        let restored = query_until_ready(&mut tracker).await?;
        assert_eq!(restored.app_slot, before.app_slot);
        assert_eq!(
            firmware_semver(tracker.connected().hello().netcore_version.into()).as_ref(),
            Some(target)
        );
        return Ok(());
    }
    if matches!(scenario, Scenario::AppPowerLoss | Scenario::NetPowerLoss) {
        let serial = env::var("ODYSSEY_RIG_YKUSH")?;
        let port = env::var("ODYSSEY_RIG_PORT")?.parse()?;
        eros::ensure!(
            boot >= entry.requires_bootloader,
            "install the bootloader first"
        );
        eros::ensure!(
            firmware_semver(images.running_netcore)
                .is_some_and(|version| version >= entry.requires_netcore),
            "install the required net core first"
        );
        let info = crate::firmware::find_device_by_uuid(&uuid, 0x1915, pid)?;
        let (hub, socket) =
            device_location_parent(&format_location(&info)).context("missing tracker port")?;
        eros::ensure!(
            ykush3::usb_port_number(port) == Some(socket),
            "tracker is not on the selected socket"
        );
        let power = |on| ykush3::set_power(&serial, Some(&hub), port, on);
        tokio::task::block_in_place(|| power(true))?;
        let cycle = || -> eros::Result<()> {
            let off = power(false);
            std::thread::sleep(Duration::from_secs(3));
            let absent = nusb::list_devices().wait().map(|mut devices| {
                !devices.any(|device| {
                    device.bus_id() == info.bus_id() && device.port_chain() == info.port_chain()
                })
            });
            power(true)?;
            off?;
            println!("Power restored to YKUSH3 {serial} port {port}; waiting for the tracker");
            eros::ensure!(
                absent?,
                "tracker stayed on USB after switching the port off"
            );
            Ok(())
        };
        if matches!(scenario, Scenario::NetPowerLoss) {
            let (bytes, _) = net_upgrade.context("requires a newer net core")?;
            eros::ensure!(
                images.running_app == images.app_version,
                "keep the running application"
            );
            transfer(&mut tracker, Image::NetCore, bytes, LinkMtu::Packet).await?;
            exchange(&mut tracker, Request::Commit).await?;
            println!("Net core committed; cutting power in 1500 ms");
            sleep(Duration::from_millis(1500)).await;
            tokio::task::block_in_place(cycle)?;
            tracker.reconnect().await?;
        } else {
            eros::ensure!(
                images.running_app != images.app_version && net_upgrade.is_none(),
                "use an application-only upgrade"
            );
            let app = match before.app_slot {
                1 => images.app_a,
                2 => images.app_b,
                _ => None,
            }
            .context("missing inactive bank")?
            .bytes;
            exchange(
                &mut tracker,
                Request::Begin {
                    image: Image::Application,
                    size: u32::try_from(app.len())?,
                    crc32: ota::crc32(app),
                },
            )
            .await?;
            let data = app.get(..PACKET_DATA_CHUNK).context("short application")?;
            let partial = exchange(&mut tracker, Request::Data { offset: 0, data }).await?;
            assert_eq!(partial.receiving, Some(Image::Application));
            assert_eq!(partial.offset as usize, data.len());
            let check_restored = async |tracker: &mut Tracker| -> eros::Result<()> {
                tracker.reconnect().await?;
                let restored = query_until_ready(tracker).await?;
                assert_eq!(restored.app_slot, before.app_slot);
                assert_eq!(restored.receiving, None);
                assert_eq!(restored.staged, 0);
                assert_eq!(tracker.connected().hello().firmware_version, original_app);
                Ok(())
            };
            tokio::task::block_in_place(cycle)?;
            check_restored(&mut tracker).await?;

            transfer(&mut tracker, Image::Application, app, LinkMtu::Packet).await?;
            exchange(&mut tracker, Request::Commit).await?;
            // Cut before the firmware's 100 ms reset delay expires.
            tokio::task::block_in_place(cycle)?;
            tracker.reconnect().await?;
            assert_eq!(tracker.connected().hello().firmware_version, expected_app);
            let trial = wait_for_startup(&mut tracker).await?;
            assert_eq!(trial.error, Code::AwaitingConfirmation);
            assert_eq!(trial.app_slot, 3 - before.app_slot);

            tokio::task::block_in_place(cycle)?;
            check_restored(&mut tracker).await?;
            update_application(&mut tracker, LinkMtu::Packet, entry, &images, None).await?;
        }
    } else {
        send(&mut tracker, LinkMtu::Packet, entry, images).await?;
    }
    let after = query_until_ready(&mut tracker).await?;
    assert_eq!(tracker.connected().hello().firmware_version, expected_app);
    assert_eq!(after.staged, 0);
    assert_eq!(after.receiving, None);
    if images.running_app != images.app_version {
        assert_ne!(after.app_slot, before.app_slot);
    } else if net_upgrade.is_some() {
        assert_eq!(after.app_slot, before.app_slot);
    }
    if let Some((_, target)) = net_upgrade {
        assert_eq!(
            firmware_semver(tracker.connected().hello().netcore_version.into()).as_ref(),
            Some(target)
        );
    }
    Ok(())
}
