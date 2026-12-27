use std::env;
use std::fmt::Write as _;
use std::path::PathBuf;

use dfu_core::asynchronous::DfuAsyncIo as _;
use dfu_nusb::DfuNusb;
use eros::Context as _;
use expect_test::expect;
use firmware_image::dfu_header;
use odyssey_protocol::v1::BondRecord;
use odyssey_usb::device::VmDevice;

use super::*;

const VID: u16 = 0x1915;
const PID: u16 = 0x5211;

#[tokio::test]
#[ignore = "flashes an assigned unsigned Lite1; requires ODYSSEY_HIL_UUID and ODYSSEY_HIL_IMAGES"]
async fn usb_dfu_activates_the_inactive_bank() -> eros::Result<()> {
    check_bank_switch(PID, "ODYSSEY_HIL_UUID", "ODYSSEY_HIL_IMAGES").await
}

#[tokio::test]
#[ignore = "writes both banks of an assigned legacy tracker; requires ODYSSEY_LEGACY_HIL_UUID and ODYSSEY_LEGACY_HIL_IMAGES"]
async fn legacy_usb_dfu_resumes_interrupted_download() -> eros::Result<()> {
    check_bank_switch(
        0x5210,
        "ODYSSEY_LEGACY_HIL_UUID",
        "ODYSSEY_LEGACY_HIL_IMAGES",
    )
    .await
}

async fn check_bank_switch(pid: u16, serial: &str, directory: &str) -> eros::Result<()> {
    let mut uuid = [0; 6];
    hex::decode_to_slice(env::var(serial)?, &mut uuid)?;
    let images = PathBuf::from(env::var(directory)?);
    let app_a = std::fs::read(images.join("app-a.bin"))?;
    let app_b = std::fs::read(images.join("app-b.bin"))?;
    let component = if pid == PID {
        DfuComponent::Lite1SecureApp
    } else {
        for image in [&app_a, &app_b] {
            eros::ensure!(
                image.windows(14).any(|bytes| bytes == b"ATS USB Legacy"),
                "not a legacy ATS Lite application"
            );
        }
        DfuComponent::LegacyAtsliteApp
    };
    let before = application_version(&uuid, pid).await?;
    let mut report = String::new();

    let result: eros::Result<()> = async {
        enter_dfu_after_ack(&uuid, pid, &mut report).await?;
        let state = reject_bootloader_detach(&uuid, pid).await?;
        writeln!(report, "bootloader state after rejected DETACH: {state}")?;
        interrupt_app_download(&uuid, pid, component, &app_a, &app_b).await?;
        let slot = install_inactive(&uuid, pid, component, &app_a, &app_b).await?;
        let after = application_version(&uuid, pid).await?;

        send_dfu_detach(&uuid, VID, pid).await?;
        wait_for_dfu_device(&uuid, VID, pid, Duration::from_secs(10)).await?;
        let (next_slot, _, _) = determine_target_slot_for_device(&uuid, VID, pid)?;
        writeln!(report, "inactive slot changed: {}", next_slot != slot)?;
        writeln!(report, "firmware version preserved: {}", after == before)?;
        Ok(())
    }
    .await;

    // A second update restores the original bank without treating DETACH as a DFU exit.
    if is_device_in_dfu_mode(&uuid, VID, pid) {
        let restore = install_inactive(&uuid, pid, component, &app_a, &app_b).await;
        if let Err(error) = restore {
            return Err(error).with_context(|| {
                format!("could not return the unit to application mode; test result: {result:?}")
            });
        }
    }
    result?;
    let final_version = application_version(&uuid, pid).await?;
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
        wait_for_application(&uuid, PID).await?;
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
        wait_for_application(&uuid, PID).await?;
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

async fn enter_dfu_after_ack(uuid: &[u8; 6], pid: u16, report: &mut String) -> eros::Result<()> {
    let device = find_device_by_uuid(uuid, VID, pid)?.open().wait()?;
    let interface_num = find_dfu_interface(&device)?;
    let interface = device.claim_interface(interface_num).wait()?;
    let dfu = DfuNusb::open(device, interface, 0).await?.into_async_dfu();
    eros::ensure!(
        dfu.will_detach(),
        "runtime must support device-driven detach on Windows"
    );
    let response = dfu.detach().await;
    writeln!(report, "runtime DETACH: {response:?}")?;
    response?;
    drop(dfu);
    wait_for_dfu_device(uuid, VID, pid, Duration::from_secs(10)).await?;
    Ok(())
}

async fn reject_bootloader_detach(uuid: &[u8; 6], pid: u16) -> eros::Result<u8> {
    let (_, _, alt) = determine_target_slot_for_device(uuid, VID, pid)?;
    let device = find_bootloader_by_uuid(uuid, VID, pid)?.open().wait()?;
    let interface = find_dfu_interface(&device)?;
    let dfu = DfuNusb::open(
        device.clone(),
        device.claim_interface(interface).wait()?,
        alt,
    )
    .await?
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

async fn interrupt_app_download(
    uuid: &[u8; 6],
    pid: u16,
    component: DfuComponent,
    app_a: &[u8],
    app_b: &[u8],
) -> eros::Result<()> {
    let (slot, _, alt) = determine_target_slot_for_device(uuid, VID, pid)?;
    let app = match slot {
        "APP_A" => app_a,
        "APP_B" => app_b,
        _ => eros::bail!("expected a dual-bank Lite1, found slot {slot}"),
    };
    let header = dfu_header(
        component,
        u32::try_from(app.len())?,
        &Sha256::digest(app).into(),
    );
    let device = find_bootloader_by_uuid(uuid, VID, pid)?.open().await?;
    let interface = device.claim_interface(find_dfu_interface(&device)?).await?;
    let dfu = DfuNusb::open(device, interface, alt).await?;
    dfu.write_control(0x21, 1, 0, &header).await?;
    let mut status = [0; 6];
    let count = dfu.read_control(0xa1, 3, 0, &mut status).await?;
    eros::ensure!(
        count == 6 && dfu_core::State::from(status[4]) == dfu_core::State::DfuDnloadIdle,
        "the bootloader did not accept the first block"
    );
    Ok(())
}

async fn application_version(uuid: &[u8; 6], pid: u16) -> eros::Result<[u32; 3]> {
    let info = find_device_by_uuid(uuid, VID, pid)?;
    let device = VmDevice::connect_usb_any_mode(info).await?.into_device()?;
    let version = device.hello().firmware_core();
    ota::hardware_tests::wait_for_confirmation(*uuid, device).await?;
    Ok(version)
}

async fn wait_for_application(uuid: &[u8; 6], pid: u16) -> eros::Result<()> {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        if is_device_in_app_mode(uuid, VID, pid) {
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
    pid: u16,
    component: DfuComponent,
    app_a: &[u8],
    app_b: &[u8],
) -> eros::Result<&'static str> {
    let release = read_bootloader_release_for_device(uuid, VID, pid)
        .await?
        .ok_or_else(|| eros::error!("bootloader must report its integrity-header release"))?;
    let metadata = DfuMetadata {
        component,
        requires_bootloader: semver::Version::new(0, 0, 6),
    };
    eros::ensure!(
        uses_header(metadata.component, &release),
        "this hardware test requires a bootloader of 0.0.6 or newer, found {release}"
    );
    let (slot, _, alt) = determine_target_slot_for_device(uuid, VID, pid)?;
    let payload = match slot {
        "APP_A" => app_a,
        "APP_B" => app_b,
        _ => eros::bail!("expected a dual-bank Lite1, found slot {slot}"),
    };
    flash_firmware_with_progress(uuid, VID, pid, slot, alt, payload, &metadata, |_, _| {}).await?;
    wait_for_application(uuid, pid).await?;
    Ok(slot)
}
