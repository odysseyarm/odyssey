use std::env;
use std::path::PathBuf;

use odyssey_usb::device::VmDevice;

use super::*;

#[tokio::test]
#[ignore = "updates an assigned fielded legacy Lite over USB; requires ODYSSEY_LEGACY_HIL_UUID and ODYSSEY_LEGACY_HIL_IMAGES"]
async fn fielded_legacy_usb_update_preserves_stage1_and_boots_published_release() -> eros::Result<()>
{
    let mut uuid = [0; 6];
    hex::decode_to_slice(env::var("ODYSSEY_LEGACY_HIL_UUID")?, &mut uuid)?;
    let images = PathBuf::from(env::var("ODYSSEY_LEGACY_HIL_IMAGES")?);
    let manifest: serde_json::Value = serde_json::from_str(include_str!(
        "../../../../firmware/manifests/releases.nightly.json"
    ))?;
    let entry = manifest["devices"]["legacy-atslite1"]["firmwares"]
        .as_array()
        .and_then(|entries| entries.iter().find(|entry| entry["version"] == "0.1.24"))
        .ok_or_else(|| eros::error!("published legacy release 0.1.24 missing"))?;
    let mut payloads = Vec::new();
    for name in ["net-core", "app-a", "app-b"] {
        let payload = std::fs::read(images.join(format!("{name}.bin")))?;
        eros::ensure!(
            payload.len() as u64
                == entry["files"][name]["size"]
                    .as_u64()
                    .ok_or_else(|| eros::error!("release size missing"))?,
            "release size mismatch for {name}"
        );
        eros::ensure!(
            hex::encode(Sha256::digest(&payload))
                == entry["files"][name]["sha256"]
                    .as_str()
                    .ok_or_else(|| eros::error!("release hash missing"))?,
            "release hash mismatch for {name}"
        );
        payloads.push(payload);
    }
    let (vid, pid) = (0x1915, 0x5210);
    let device = VmDevice::connect_usb_any_mode(find_device_by_uuid(&uuid, vid, pid)?).await?;
    let before = device.read_version().await?.firmware_semver;
    drop(device);
    send_dfu_detach(&uuid, vid, pid).await?;
    wait_for_dfu_device(&uuid, vid, pid, Duration::from_secs(10)).await?;
    let bootloader = read_bootloader_release_for_device(&uuid, vid, pid).await?;
    let metadata = DfuMetadata {
        component: DfuComponent::LegacyAtsliteApp,
        requires_bootloader: semver::Version::new(0, 0, 0),
    };
    transfer_generation(&metadata, bootloader.as_ref())?;
    let net_alt = find_netcore_alt_for_device(&uuid, vid, pid)?;
    flash_firmware(
        &uuid,
        vid,
        pid,
        "NET",
        net_alt,
        &payloads[0],
        &DfuMetadata {
            component: DfuComponent::LegacyAtsliteNetCore,
            ..metadata.clone()
        },
    )
    .await?;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while is_device_in_dfu_mode(&uuid, vid, pid) {
        eros::ensure!(
            tokio::time::Instant::now() < deadline,
            "net-core download did not reset bootloader"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    // Stage2 boots the application after the net-core copy unless DFU is still requested.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(150);
    while !is_device_in_dfu_mode(&uuid, vid, pid) {
        eros::ensure!(
            tokio::time::Instant::now() < deadline,
            "device did not return after the net-core copy"
        );
        if is_device_in_app_mode(&uuid, vid, pid) {
            send_dfu_detach(&uuid, vid, pid).await?;
            wait_for_dfu_device(&uuid, vid, pid, Duration::from_secs(10)).await?;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let (slot, _, alt) = determine_target_slot_for_device(&uuid, vid, pid)?;
    let payload = match slot {
        "APP_A" => &payloads[1],
        "APP_B" => &payloads[2],
        _ => eros::bail!("expected legacy dual-bank application slot, found {slot}"),
    };
    flash_firmware(&uuid, vid, pid, slot, alt, payload, &metadata).await?;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    while !is_device_in_app_mode(&uuid, vid, pid) {
        eros::ensure!(
            tokio::time::Instant::now() < deadline,
            "legacy application did not return"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let device = VmDevice::connect_usb_any_mode(find_device_by_uuid(&uuid, vid, pid)?).await?;
    let after = device.read_version().await?.firmware_semver;
    assert_eq!(after, [0, 1, 24]);
    // The application reports release 0 until its BLE controller has answered.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(60);
    let mut net_core = device.read_netcore_release().await?;
    while net_core == 0 && tokio::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(500)).await;
        net_core = device.read_netcore_release().await?;
    }
    assert_eq!(net_core, 3);
    println!("legacy application: {before:?} -> {after:?}; net core: 3; stage1: not written");
    Ok(())
}
