use std::time::Instant;

use odyssey_usb::device::MuxDevice;

use super::*;

const FALLBACK_TIMEOUT: Duration = Duration::from_secs(200);
const APP_BOOT_WAIT: Duration = Duration::from_secs(75);

#[tokio::test]
#[ignore = "flashes an assigned dongle; requires ODYSSEY_DONGLE_HIL_SERIAL and an offline firmware pack"]
async fn three_failed_app_trials_fall_back_then_recover() -> eros::Result<()> {
    let serial = std::env::var("ODYSSEY_DONGLE_HIL_SERIAL")?;
    let pack = std::env::var("ODYSSEY_FIRMWARE_PACK_DIR")?;
    let manifest: serde_json::Value = serde_json::from_slice(&std::fs::read(
        std::path::Path::new(&pack).join("releases.json"),
    )?)?;
    let entry: FirmwareEntry =
        serde_json::from_value(manifest["devices"]["dongle"]["firmwares"][0].clone())?;
    let image = download_application(&entry).await?;
    let target = connected_targets()
        .await?
        .into_iter()
        .find(|target| target.id.eq_ignore_ascii_case(&serial))
        .ok_or_else(|| std::io::Error::other("assigned dongle not found"))?;
    eros::ensure!(
        !target.factory_bootloader && !target.in_bootloader,
        "assigned dongle must be running Odyssey application"
    );

    let mut failed_app = [0; 16];
    failed_app[..4].copy_from_slice(&RAM_END.to_le_bytes());
    failed_app[4..8].copy_from_slice(&(APP_ORIGIN + 9).to_le_bytes());
    failed_app[8..10].copy_from_slice(&0xe7fe_u16.to_le_bytes());
    validate_app_image(&failed_app)?;

    let bootloader = enter_bootloader(&target).await?;
    let flash_started = Instant::now();
    let deadline = flash_started + FALLBACK_TIMEOUT;
    let flash_result =
        flash_application(&bootloader, &entry, &failed_app, RECONNECT_TIMEOUT, &|_| {}).await;
    let flash_error_exact = matches!(flash_result, Err(DongleUpdateError::ReconnectTimeout));
    let fallback_result = wait_for_mode(
        &bootloader,
        true,
        deadline.saturating_duration_since(Instant::now()),
    )
    .await;
    let fallback_elapsed = flash_started.elapsed();

    let restore_result = restore_application(&target, &entry, &image).await;
    restore_result?;
    eros::ensure!(
        flash_error_exact,
        "failed-app flash did not return ReconnectTimeout"
    );
    let fallback = fallback_result?;
    eros::ensure!(
        fallback.id.eq_ignore_ascii_case(&serial),
        "dongle identity changed during fallback"
    );
    println!("failed app reached bootloader after {fallback_elapsed:?}");
    eros::ensure!(
        (Duration::from_secs(150)..=FALLBACK_TIMEOUT).contains(&fallback_elapsed),
        "failed app did not exhaust three trials before fallback: {fallback_elapsed:?}"
    );

    tokio::time::sleep(APP_BOOT_WAIT).await;
    let info = nusb::list_devices()
        .await?
        .find(|info| {
            info.vendor_id() == USB_VENDOR_ID
                && info.product_id() == APP_PID
                && info
                    .serial_number()
                    .is_some_and(|id| id.eq_ignore_ascii_case(&serial))
        })
        .ok_or_else(|| std::io::Error::other("application lost after recovery deadline"))?;
    let device = MuxDevice::connect_usb(info).await?.into_device()?;
    let hello = device.hello();
    let expected = entry.version.parse::<odyssey_protocol::FirmwareVersion>()?;
    eros::ensure!(
        hello.firmware_version == expected,
        "Hello reported {} instead of {}",
        hello.firmware_version,
        expected
    );
    println!("recovered: Hello {hello:?}");
    Ok(())
}

async fn restore_application(
    original: &DongleTarget,
    entry: &FirmwareEntry,
    image: &[u8],
) -> Result<(), DongleUpdateError> {
    let target = match connected_targets()
        .await?
        .into_iter()
        .find(|target| target.id.eq_ignore_ascii_case(&original.id))
    {
        Some(target) => target,
        None => wait_for_mode(original, true, FALLBACK_TIMEOUT).await?,
    };
    if target.factory_bootloader {
        return Err(DongleUpdateError::ProvisioningRequired);
    }
    let bootloader = if target.in_bootloader {
        target
    } else {
        enter_bootloader(&target).await?
    };
    let id = flash_application(&bootloader, entry, image, RECONNECT_TIMEOUT, &|_| {}).await?;
    if !id.eq_ignore_ascii_case(&original.id) {
        return Err(DongleUpdateError::IdentityChanged);
    }
    Ok(())
}
