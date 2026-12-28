use eros::Context as _;

use super::pairing_hardware_tests::dongle_device;
use super::*;

#[tokio::test]
#[ignore = "flashes an assigned dongle twice; requires ODYSSEY_DONGLE_HIL_SERIAL and an offline firmware pack"]
async fn recovery_then_runtime_detach_reaches_hello() -> eros::Result<()> {
    let serial = std::env::var("ODYSSEY_DONGLE_HIL_SERIAL")?;
    let pack = std::env::var("ODYSSEY_FIRMWARE_PACK_DIR")?;
    let manifest: serde_json::Value = serde_json::from_slice(&std::fs::read(
        std::path::Path::new(&pack).join("releases.json"),
    )?)?;
    let entry: FirmwareEntry =
        serde_json::from_value(manifest["devices"]["dongle"]["firmwares"][0].clone())?;
    for pass in 0..2 {
        let target = connected_targets()
            .await?
            .into_iter()
            .find(|target| target.id.eq_ignore_ascii_case(&serial))
            .ok_or_else(|| std::io::Error::other("assigned dongle not found"))?;
        eros::ensure!(!target.factory_bootloader, "enter Odyssey recovery first");
        if pass == 1 {
            eros::ensure!(!target.in_bootloader, "application did not survive trial");
        }
        let id = update_dongle(target, entry.clone(), |progress| {
            if !matches!(progress, DongleUpdateProgress::Flashing { .. }) {
                println!("{progress:?}");
            }
        })
        .await?;
        eros::ensure!(id.eq_ignore_ascii_case(&serial), "dongle identity changed");
        tokio::time::sleep(Duration::from_secs(75)).await;
        let device = dongle_device(&serial)
            .await
            .context("application lost after trial deadline")?;
        let expected = entry.version.parse::<odyssey_protocol::FirmwareVersion>()?;
        eros::ensure!(
            device.hello().firmware_version == expected,
            "Hello reported {} instead of {}",
            device.hello().firmware_version,
            expected
        );
        println!(
            "pass {pass}: Hello {:?}; bonds {:?}",
            device.hello(),
            device.list_bonds().await?
        );
    }
    Ok(())
}
