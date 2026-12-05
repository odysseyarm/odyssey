use eros::Context as _;
use odyssey_protocol::control;
use odyssey_usb::device::{MuxDevice, PairingEvent, VmDevice};

use super::*;

const TRACKER_VID: u16 = 0x1915;
const TRACKER_PID: u16 = 0x5211;
const PAIRING_WINDOW_MS: u32 = 120_000;

#[tokio::test]
#[ignore = "pairs an assigned Lite1, relays Hello/status, and updates assigned dongle; requires ODYSSEY_HIL_UUID, ODYSSEY_DONGLE_HIL_SERIAL, ODYSSEY_FIRMWARE_PACK_DIR"]
async fn lite1_pairing_relay_and_dongle_update_preserve_bond() -> eros::Result<()> {
    let serial = std::env::var("ODYSSEY_DONGLE_HIL_SERIAL")?;
    let tracker_uuid = parse_uuid(&std::env::var("ODYSSEY_HIL_UUID")?)?;
    let tracker_address = control::ble_address(tracker_uuid);
    let tracker = tracker_info(&tracker_uuid).await?;
    let tracker_device = VmDevice::connect_usb_any_mode(tracker)
        .await?
        .into_device()?;
    eros::ensure!(
        tracker_device.read_uuid().await? == tracker_uuid,
        "USB tracker UUID mismatch"
    );
    let unit_bonds = tracker_device.list_bonds().await?;
    let dongle = dongle_device(&serial)
        .await
        .context("opening assigned dongle")?;
    let before = dongle.list_bonds().await.context("reading dongle bonds")?;
    let tracker_bond = before.iter().any(|bond| bond.addr == tracker_address);

    if !tracker_bond {
        eros::ensure!(
            unit_bonds.len() < control::MAX_BONDS,
            "Lite1 bond slots full; refusing pairing"
        );
        eros::ensure!(
            before.len() < odyssey_protocol::v1::MAX_DEVICES,
            "dongle bond slots full; refusing pairing"
        );
        let pairing_result: eros::Result<()> = async {
            dongle
                .start_pairing(PAIRING_WINDOW_MS)
                .await
                .context("starting dongle pairing")?;
            tracker_device
                .start_pairing(PAIRING_WINDOW_MS)
                .await
                .context("starting tracker pairing")?;
            match dongle
                .wait_pairing_event()
                .await
                .context("waiting for dongle pairing result")?
            {
                PairingEvent::Result(device) if device.addr == tracker_address => Ok(()),
                PairingEvent::Result(device) => Err(std::io::Error::other(format!(
                    "dongle paired unexpected tracker {:?}",
                    device.addr
                ))
                .into()),
                PairingEvent::Failed(error) => {
                    Err(std::io::Error::other(format!("Lite1 pairing failed: {error:?}")).into())
                }
            }
        }
        .await;
        if pairing_result.is_err() {
            let _ = tracker_device.cancel_pairing().await;
            let _ = dongle.cancel_pairing().await;
        }
        pairing_result.context("pairing assigned tracker")?;
        let after_pairing = tracker_device.list_bonds().await?;
        eros::ensure!(
            unit_bonds
                .iter()
                .all(|bond| after_pairing.iter().any(|after| after.addr == bond.addr)),
            "Lite1 pairing replaced an existing tracker bond"
        );
    }
    let before_update = dongle.list_bonds().await?;
    let tracker_bonds_before_update = tracker_device.list_bonds().await?;
    eros::ensure!(
        before_update
            .iter()
            .any(|bond| bond.addr == tracker_address),
        "Lite1 bond missing before update"
    );

    wait_for_tracker(&dongle, tracker_address)
        .await
        .context("waiting for paired tracker connection")?;
    let target = VmDevice::open_via_mux(dongle.clone(), tracker_address)
        .await?
        .into_device()?;
    let hello = target.hello();
    eros::ensure!(hello.serial == tracker_uuid, "relayed Hello UUID mismatch");
    let firmware = target.read_firmware_version().await?;
    println!(
        "relayed Hello {:?}; firmware status {}; tracker bonds before {:?}",
        hello,
        firmware.as_str(),
        unit_bonds
    );
    drop(target);

    let pack = std::env::var("ODYSSEY_FIRMWARE_PACK_DIR")?;
    let manifest: serde_json::Value = serde_json::from_slice(&std::fs::read(
        std::path::Path::new(&pack).join("releases.nightly.json"),
    )?)?;
    let entry: FirmwareEntry =
        serde_json::from_value(manifest["devices"]["dongle"]["firmwares"][0].clone())?;
    let update_target = connected_targets()
        .await?
        .into_iter()
        .find(|target| target.id.eq_ignore_ascii_case(&serial))
        .ok_or_else(|| std::io::Error::other("assigned dongle not found"))?;
    eros::ensure!(
        !update_target.factory_bootloader,
        "enter Odyssey recovery first"
    );
    let id = update_dongle(update_target, entry, |progress| {
        if !matches!(progress, DongleUpdateProgress::Flashing { .. }) {
            println!("{progress:?}");
        }
    })
    .await?;
    eros::ensure!(id.eq_ignore_ascii_case(&serial), "dongle identity changed");
    tokio::time::sleep(Duration::from_secs(75)).await;
    let after_device = dongle_device(&serial).await?;
    let after = after_device.list_bonds().await?;
    eros::ensure!(
        after == before_update,
        "dongle bond persistence changed: before {before_update:?}, after {after:?}"
    );
    eros::ensure!(
        after.iter().any(|bond| bond.addr == tracker_address),
        "tracker bond missing after update"
    );
    let unit_bonds_after = tracker_device.list_bonds().await?;
    eros::ensure!(
        tracker_bonds_before_update
            .iter()
            .all(|bond| unit_bonds_after.iter().any(|after| after.addr == bond.addr)),
        "dongle update removed an existing Lite1 bond"
    );
    wait_for_tracker(&after_device, tracker_address).await?;
    let relayed = VmDevice::open_via_mux(after_device, tracker_address)
        .await?
        .into_device()?;
    eros::ensure!(
        relayed.hello().serial == tracker_uuid,
        "tracker unavailable after update"
    );
    eros::ensure!(
        relayed.read_firmware_version().await? == firmware,
        "tracker firmware status changed after update"
    );
    Ok(())
}

async fn wait_for_tracker(dongle: &MuxDevice, address: [u8; 6]) -> eros::Result<()> {
    dongle.subscribe_device_list().await?;
    let result = tokio::time::timeout(Duration::from_secs(30), async {
        let mut snapshot = dongle.request_devices().await?;
        while !snapshot.contains(&address) {
            snapshot = dongle.receive_snapshot().await?;
        }
        Ok::<(), odyssey_usb::Error>(())
    })
    .await;
    let unsubscribe = dongle.unsubscribe_device_list().await;
    result??;
    unsubscribe?;
    Ok(())
}

fn parse_uuid(value: &str) -> eros::Result<[u8; 6]> {
    let mut uuid = [0; 6];
    hex::decode_to_slice(value, &mut uuid)?;
    Ok(uuid)
}

async fn tracker_info(uuid: &[u8; 6]) -> eros::Result<nusb::DeviceInfo> {
    let serial = hex::encode(uuid);
    nusb::list_devices()
        .await?
        .find(|info| {
            info.vendor_id() == TRACKER_VID
                && info.product_id() == TRACKER_PID
                && info
                    .serial_number()
                    .is_some_and(|found| found.eq_ignore_ascii_case(&serial))
        })
        .ok_or_else(|| std::io::Error::other("assigned Lite1 not found").into())
}

async fn dongle_device(serial: &str) -> eros::Result<MuxDevice> {
    let info = nusb::list_devices()
        .await?
        .find(|info| {
            info.vendor_id() == VID
                && info.product_id() == APP_PID
                && info
                    .serial_number()
                    .is_some_and(|found| found.eq_ignore_ascii_case(serial))
        })
        .ok_or_else(|| std::io::Error::other("assigned dongle application not found"))?;
    Ok(MuxDevice::connect_usb(info).await?.into_device()?)
}
