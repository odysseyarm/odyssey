//! What a tracker runs, and updating it over the air.

use odyssey_hub_common::device::Device;
use odyssey_hub_common::firmware_version::FirmwareVersion;
use odyssey_protocol::v1::{Capabilities, Request};
use tokio::sync::oneshot;

use super::{
    ALL_CAPABILITIES, FakeLink, IDENTITY, WAIT, device, hello, start_auto_unit_over_ble,
    start_handler, start_handler_with_links,
};
use crate::device_tasks::messages::{DeviceTaskMessage, Message};
use crate::device_tasks::transport_selection::TransportSelection;

fn is_ota(request: &Request) -> bool {
    matches!(request, Request::Ota(_))
}

#[tokio::test]
async fn ota_uses_usb_instead_of_standby_bluetooth_after_the_cable_goes_in() {
    let mut ble = FakeLink::new();
    let mut usb = FakeLink::new();
    let harness = start_auto_unit_over_ble(&ble);
    harness.plug_usb(&usb, TransportSelection::Automatic).await;
    harness.barrier().await;

    let (reply, answer) = oneshot::channel();
    harness
        .send(DeviceTaskMessage::OtaExchange {
            frame: vec![0],
            reply,
        })
        .await;
    tokio::time::timeout(WAIT, answer)
        .await
        .expect("handler answers without waiting out a USB timeout")
        .expect("handler is running")
        .expect("OTA query succeeds");

    assert!(usb.receives(is_ota).await);
    for request in ble.requests() {
        assert!(!is_ota(&request), "the frame went over standby Bluetooth");
    }
}

#[tokio::test]
async fn radio_update_is_refused_before_any_traffic_on_a_unit_without_the_ota_capability() {
    let mut ble = FakeLink::with_capabilities(false, Capabilities::default());
    let mut connected = device(false);
    connected.auto_transport = true;
    connected.events_connected = true;
    let harness = start_handler_with_links(connected, None, None, Some(ble.device.clone()));

    let (reply, answer) = oneshot::channel();
    harness
        .send(DeviceTaskMessage::OtaExchange {
            frame: vec![0],
            reply,
        })
        .await;
    tokio::time::timeout(WAIT, answer)
        .await
        .expect("handler answers")
        .expect("handler replies")
        .expect_err("the unit lists no OTA support");

    assert!(!ble.requests().iter().any(is_ota));
}

fn version(text: &str) -> FirmwareVersion {
    text.parse().expect("valid version")
}

#[tokio::test]
async fn net_core_version_is_published_once_per_change() {
    let mut harness = start_handler(device(false));
    harness
        .commands
        .send(DeviceTaskMessage::SetNetCoreVersion(version("0.1.1-dev")))
        .await
        .unwrap();
    let Message::UpdateDevice(updated) = harness.next_message().await else {
        panic!("expected UpdateDevice");
    };
    assert_eq!(updated.netcore_version, version("0.1.1-dev"));
    assert!(updated.netcore_known);

    // Reporting the same version again is not news.
    harness
        .commands
        .send(DeviceTaskMessage::SetNetCoreVersion(version("0.1.1-dev")))
        .await
        .unwrap();
    harness.barrier().await;
    assert!(harness.messages.try_recv().is_err());
}

#[tokio::test]
async fn bootloader_version_is_published_once_per_change() {
    let mut harness = start_handler(device(false));
    harness
        .commands
        .send(DeviceTaskMessage::SetBootloaderVersion(version("0.2.1")))
        .await
        .unwrap();
    let Message::UpdateDevice(updated) = harness.next_message().await else {
        panic!("expected UpdateDevice");
    };
    assert_eq!(updated.bootloader_version, version("0.2.1"));

    harness
        .commands
        .send(DeviceTaskMessage::SetBootloaderVersion(version("0.2.1")))
        .await
        .unwrap();
    harness.barrier().await;
    assert!(harness.messages.try_recv().is_err());
}

#[tokio::test]
async fn firmware_identity_from_hello_updates_device_on_usb_reconnect() {
    let mut usb = FakeLink::with_hello(false, hello(ALL_CAPABILITIES, IDENTITY));
    let mut harness = start_handler_with_links(
        Device {
            events_connected: true,
            ..device(false)
        },
        None,
        None,
        Some(FakeLink::new().device),
    );
    harness.plug_usb(&usb, TransportSelection::Automatic).await;

    let updated = harness.next_update().await;
    assert_eq!(updated.firmware_identity, IDENTITY.parse().unwrap());
    assert!(
        !usb.requests()
            .iter()
            .any(|request| matches!(request, Request::ReadProp(_))),
        "the Hello already carried the identity"
    );
}

#[tokio::test]
async fn a_hello_without_an_identity_keeps_the_known_identity() {
    let mut connected = device(false);
    connected.events_connected = true;
    connected.firmware_identity = IDENTITY.parse().unwrap();
    let mut unidentified = hello(ALL_CAPABILITIES, IDENTITY);
    unidentified.firmware_version = odyssey_protocol::FirmwareVersion::Unknown;
    let usb = FakeLink::with_hello(false, unidentified);
    let mut harness =
        start_handler_with_links(connected.clone(), None, None, Some(FakeLink::new().device));
    harness.plug_usb(&usb, TransportSelection::Automatic).await;

    let updated = harness.next_update().await;
    assert_eq!(updated.firmware_identity, connected.firmware_identity);
}
