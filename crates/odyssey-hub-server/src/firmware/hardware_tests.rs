use std::env;
use std::fmt::Write as _;
use std::path::PathBuf;

use dfu_core::asynchronous::DfuAsyncIo as _;
use eros::Context as _;
use expect_test::expect;
use odyssey_protocol::v1::BondRecord;
use odyssey_usb::device::VmDevice;

use super::*;

const VID: u16 = 0x1915;
const PID: u16 = 0x5211;

#[tokio::test]
#[ignore = "flashes an assigned unsigned Lite1; requires ODYSSEY_HIL_UUID and ODYSSEY_HIL_IMAGES"]
async fn usb_dfu_activates_the_inactive_bank() -> eros::Result<()> {
    let mut uuid = [0; 6];
    hex::decode_to_slice(env::var("ODYSSEY_HIL_UUID")?, &mut uuid)?;
    let images = PathBuf::from(env::var("ODYSSEY_HIL_IMAGES")?);
    let app_a = std::fs::read(images.join("app-a.bin"))?;
    let app_b = std::fs::read(images.join("app-b.bin"))?;
    let before = application_version(&uuid).await?;
    let mut report = String::new();

    let result: eros::Result<()> = async {
        enter_dfu_after_ack(&uuid, &mut report).await?;
        let state = reject_bootloader_detach(&uuid).await?;
        writeln!(report, "bootloader state after rejected DETACH: {state}")?;
        let slot = install_inactive(&uuid, &app_a, &app_b).await?;
        let after = application_version(&uuid).await?;

        send_dfu_detach(&uuid, VID, PID).await?;
        wait_for_dfu_device(&uuid, VID, PID, Duration::from_secs(10)).await?;
        let (next_slot, _, _) = determine_target_slot_for_device(&uuid, VID, PID)?;
        writeln!(report, "inactive slot changed: {}", next_slot != slot)?;
        writeln!(report, "firmware version preserved: {}", after == before)?;
        Ok(())
    }
    .await;

    // A second update restores the original bank without treating DETACH as a DFU exit.
    if is_device_in_dfu_mode(&uuid, VID, PID) {
        let restore = install_inactive(&uuid, &app_a, &app_b).await;
        if let Err(error) = restore {
            return Err(error).with_context(|| {
                format!("could not return the unit to application mode; test result: {result:?}")
            });
        }
    }
    result?;
    let final_version = application_version(&uuid).await?;
    writeln!(
        report,
        "application responds after inspection: {}",
        final_version == before
    )?;
    expect![["
        runtime DETACH: Ok(())
        bootloader state after rejected DETACH: 10
        inactive slot changed: true
        firmware version preserved: true
        application responds after inspection: true
    "]]
    .assert_eq(&report);
    Ok(())
}

#[tokio::test]
#[ignore = "adds and removes one temporary bond across repeated reboots; requires ODYSSEY_HIL_UUID and a free Lite1 bond slot"]
async fn removed_bond_stays_removed_after_reboot() -> eros::Result<()> {
    use std::io::Read as _;

    let mut uuid = [0; 6];
    hex::decode_to_slice(env::var("ODYSSEY_HIL_UUID")?, &mut uuid)?;
    let mut device = VmDevice::connect_usb_any_mode(find_device_by_uuid(&uuid, VID, PID)?)
        .await?
        .into_device()?;
    let mut before: Vec<_> = device
        .list_bonds()
        .await?
        .into_iter()
        .map(|b| b.addr)
        .collect();
    before.sort_unstable();
    let address = [0x7e, 0x2a, 0x55, 0x90, 0xe1, 0xf2];
    eros::ensure!(
        before.len() < odyssey_protocol::control::MAX_BONDS && !before.contains(&address),
        "test requires a free slot and no bond at its temporary address"
    );
    let mut ltk = [0; 16];
    std::fs::File::open("/dev/urandom")?.read_exact(&mut ltk)?;
    let bond = BondRecord {
        addr: address,
        ltk,
        security_level: 2,
        bonded: true,
        irk: None,
    };
    for cycle in 0..32 {
        device
            .add_bond(bond)
            .await
            .context("adding temporary bond")?;
        device
            .reboot()
            .await
            .context("rebooting after bond addition")?;
        tokio::time::timeout(Duration::from_secs(10), device.closed()).await?;
        wait_for_reboot_disconnect(&uuid).await?;
        wait_for_application(&uuid).await?;
        device = VmDevice::connect_usb_any_mode(find_device_by_uuid(&uuid, VID, PID)?)
            .await?
            .into_device()?;
        eros::ensure!(
            device.list_bonds().await?.iter().any(|b| b.addr == address),
            "added bond missing after reboot in cycle {cycle}"
        );
        device
            .remove_bond(address)
            .await
            .context("removing temporary bond")?;
        device
            .reboot()
            .await
            .context("rebooting after bond removal")?;
        tokio::time::timeout(Duration::from_secs(10), device.closed()).await?;
        wait_for_reboot_disconnect(&uuid).await?;
        wait_for_application(&uuid).await?;
        device = VmDevice::connect_usb_any_mode(find_device_by_uuid(&uuid, VID, PID)?)
            .await?
            .into_device()?;
        let mut after: Vec<_> = device
            .list_bonds()
            .await?
            .into_iter()
            .map(|b| b.addr)
            .collect();
        after.sort_unstable();
        eros::ensure!(
            after == before,
            "removed bond returned or unrelated bonds changed in cycle {cycle}"
        );
    }
    Ok(())
}

async fn wait_for_reboot_disconnect(uuid: &[u8; 6]) -> eros::Result<()> {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while is_device_in_app_mode(uuid, VID, PID) {
        eros::ensure!(
            tokio::time::Instant::now() < deadline,
            "unit did not disconnect for reboot"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    Ok(())
}

async fn enter_dfu_after_ack(uuid: &[u8; 6], report: &mut String) -> eros::Result<()> {
    let device = find_device_by_uuid(uuid, VID, PID)?.open().wait()?;
    let interface_num = find_dfu_interface(&device)?;
    let interface = device.claim_interface(interface_num).wait()?;
    let dfu = DfuNusb::open(device, interface, 0)?.into_async_dfu();
    eros::ensure!(
        dfu.will_detach(),
        "runtime must support device-driven detach on Windows"
    );
    let response = dfu.detach().await;
    writeln!(report, "runtime DETACH: {response:?}")?;
    response?;
    drop(dfu);
    wait_for_dfu_device(uuid, VID, PID, Duration::from_secs(10)).await?;
    Ok(())
}

async fn reject_bootloader_detach(uuid: &[u8; 6]) -> eros::Result<u8> {
    let (_, _, alt) = determine_target_slot_for_device(uuid, VID, PID)?;
    let device = find_bootloader_by_uuid(uuid, VID, PID)?.open().wait()?;
    let interface = find_dfu_interface(&device)?;
    let dfu = DfuNusb::open(
        device.clone(),
        device.claim_interface(interface).wait()?,
        alt,
    )?
    .into_async_dfu();
    eros::ensure!(
        matches!(
            dfu.detach().await,
            Err(dfu_nusb::Error::Transfer(
                nusb::transfer::TransferError::Stall
            ))
        ),
        "DFU-mode DETACH must stall"
    );
    let io = dfu.into_inner();
    let mut status = [0; 6];
    let count = io.read_control(0xa1, 3, 0, &mut status).await?;
    eros::ensure!(
        count == 6 && status[0] == 0x0f && status[4] == 10,
        "bootloader must report errSTALLEDPKT and dfuERROR after DETACH"
    );
    io.write_control(0x21, 4, 0, &[]).await?;
    Ok(status[4])
}

async fn application_version(uuid: &[u8; 6]) -> eros::Result<[u32; 3]> {
    let info = find_device_by_uuid(uuid, VID, PID)?;
    let device = VmDevice::connect_usb_any_mode(info).await?.into_device()?;
    Ok(device.hello().firmware_core())
}

async fn wait_for_application(uuid: &[u8; 6]) -> eros::Result<()> {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        if is_device_in_app_mode(uuid, VID, PID) {
            return Ok(());
        }
        eros::ensure!(
            tokio::time::Instant::now() < deadline,
            "unit did not enumerate in application mode within 10 seconds"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

async fn install_inactive(
    uuid: &[u8; 6],
    app_a: &[u8],
    app_b: &[u8],
) -> eros::Result<&'static str> {
    let release = read_bootloader_release_for_device(uuid, VID, PID)
        .await?
        .ok_or_else(|| eros::error!("bootloader must report its integrity-header release"))?;
    let metadata = DfuMetadata {
        component: DfuComponent::Lite1SecureApp,
        requires_bootloader: semver::Version::new(0, 0, 6),
    };
    eros::ensure!(
        uses_header(metadata.component, &release),
        "this hardware test requires a bootloader of 0.0.6 or newer, found {release}"
    );
    let (slot, _, alt) = determine_target_slot_for_device(uuid, VID, PID)?;
    let payload = match slot {
        "APP_A" => app_a,
        "APP_B" => app_b,
        _ => eros::bail!("expected a dual-bank Lite1, found slot {slot}"),
    };
    flash_firmware(uuid, VID, PID, slot, alt, payload, &metadata).await?;
    wait_for_application(uuid).await?;
    Ok(slot)
}
