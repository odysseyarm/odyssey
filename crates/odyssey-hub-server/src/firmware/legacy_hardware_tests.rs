use std::env;
use std::path::PathBuf;

use odyssey_usb::device::{Session, VmDevice};

use super::*;

#[tokio::test]
#[ignore = "updates an assigned fielded legacy Lite over USB; requires ODYSSEY_LEGACY_HIL_UUID and ODYSSEY_LEGACY_HIL_IMAGES"]
async fn fielded_legacy_usb_update_preserves_stage1_and_reaches_protocol_one() -> eros::Result<()> {
    let mut uuid = [0; 6];
    hex::decode_to_slice(env::var("ODYSSEY_LEGACY_HIL_UUID")?, &mut uuid)?;
    let images = PathBuf::from(env::var("ODYSSEY_LEGACY_HIL_IMAGES")?);
    // This unit cannot be recovered over SWD, so refuse another board's build before any write.
    eros::ensure!(
        images.to_string_lossy().contains("legacy-atslite"),
        "{} is not a legacy ATS Lite image directory",
        images.display()
    );
    let mut payloads = Vec::new();
    for name in ["net-core", "app-a", "app-b"] {
        payloads.push(std::fs::read(images.join(format!("{name}.bin")))?);
    }
    for app in &payloads[1..] {
        eros::ensure!(
            app.windows(14).any(|bytes| bytes == b"ATS USB Legacy"),
            "an application image lacks the legacy ATS Lite USB product string"
        );
    }
    let (vid, pid) = (0x1915, 0x5210);
    let session = VmDevice::connect_usb_any_mode(find_device_by_uuid(&uuid, vid, pid)?).await?;
    eros::ensure!(
        matches!(session, Session::UpdateRequired),
        "the assigned unit must run fielded firmware that predates the integrity-header format"
    );
    drop(session);
    send_dfu_detach(&uuid, vid, pid).await?;
    wait_for_dfu_device(&uuid, vid, pid, Duration::from_secs(10)).await?;
    let mut bootloader = read_bootloader_release_for_device(&uuid, vid, pid).await?;
    // This application confirms its boot in the 0.0.6 stage2 journal, so an older stage2
    // is replaced first, as Odyssey does. Stage1 swaps it in and reverts a failed boot.
    let stage2_floor = semver::Version::new(0, 0, 6);
    if bootloader
        .as_ref()
        .is_none_or(|version| version < &stage2_floor)
    {
        let stage2 = std::fs::read(images.join("stage2-bootloader.bin"))?;
        let alt = find_bootloader_alt_for_device(&uuid, vid, pid)?;
        let stage2_metadata = DfuMetadata {
            component: DfuComponent::LegacyAtsliteBootloader,
            requires_bootloader: stage2_floor.clone(),
        };
        flash_firmware_with_progress(
            &uuid,
            vid,
            pid,
            "BOOT",
            alt,
            &stage2,
            &stage2_metadata,
            |_, _| {},
        )
        .await?;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(60);
        loop {
            eros::ensure!(
                tokio::time::Instant::now() < deadline,
                "unit did not return after the stage2 update"
            );
            tokio::time::sleep(Duration::from_millis(200)).await;
            if is_device_in_app_mode(&uuid, vid, pid) {
                send_dfu_detach(&uuid, vid, pid).await?;
                wait_for_dfu_device(&uuid, vid, pid, Duration::from_secs(10)).await?;
            }
            if is_device_in_dfu_mode(&uuid, vid, pid) {
                break;
            }
        }
        bootloader = read_bootloader_release_for_device(&uuid, vid, pid).await?;
        eros::ensure!(
            bootloader
                .as_ref()
                .is_some_and(|version| version >= &stage2_floor),
            "stage2 update did not take effect, found {bootloader:?}"
        );
    }
    let metadata = DfuMetadata {
        component: DfuComponent::LegacyAtsliteApp,
        requires_bootloader: semver::Version::new(0, 0, 6),
    };
    transfer_uses_header(&metadata, bootloader.as_ref())?;
    let net_alt = find_netcore_alt_for_device(&uuid, vid, pid)?;
    flash_firmware_with_progress(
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
        |_, _| {},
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
    flash_firmware_with_progress(&uuid, vid, pid, slot, alt, payload, &metadata, |_, _| {}).await?;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    while !is_device_in_app_mode(&uuid, vid, pid) {
        eros::ensure!(
            tokio::time::Instant::now() < deadline,
            "legacy application did not return"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let device = VmDevice::connect_usb_any_mode(find_device_by_uuid(&uuid, vid, pid)?)
        .await?
        .into_device()?;
    let hello = device.hello();
    eros::ensure!(
        hello.protocol_compatibility().is_eq(),
        "the updated unit must speak this build's protocol, found {:?}",
        hello.protocol
    );
    // The application reports no version until its BLE controller has answered.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(60);
    let mut net_core = device.read_netcore_version().await?;
    while net_core == odyssey_protocol::FirmwareVersion::Unknown
        && tokio::time::Instant::now() < deadline
    {
        tokio::time::sleep(Duration::from_millis(500)).await;
        net_core = device.read_netcore_version().await?;
    }
    eros::ensure!(
        net_core != odyssey_protocol::FirmwareVersion::Unknown,
        "the net core did not report its version"
    );
    // The application confirms its boot 10 s after start. Only a reboot after that shows the
    // bank was committed: an unconfirmed trial falls back to the previous release.
    let installed = hello.firmware_version;
    tokio::time::sleep(Duration::from_secs(20)).await;
    device.reboot().await?;
    drop(device);
    tokio::time::sleep(Duration::from_secs(3)).await;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    while !is_device_in_app_mode(&uuid, vid, pid) {
        eros::ensure!(
            tokio::time::Instant::now() < deadline,
            "legacy application did not return after the reboot"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let session = VmDevice::connect_usb_any_mode(find_device_by_uuid(&uuid, vid, pid)?).await?;
    let Session::Ready { hello: after, .. } = &session else {
        eros::bail!(
            "the unit fell back to firmware that predates postcard format generation 1 after the reboot"
        );
    };
    eros::ensure!(
        after.firmware_version == installed,
        "the unit runs {} after the reboot, not the installed {}",
        after.firmware_version,
        installed
    );
    println!("legacy application: {installed}; net core: {net_core}; stage1: not written");
    Ok(())
}
