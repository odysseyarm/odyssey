//! Camera pictures, and the reports before and after them.

use odyssey_hub_common::device::{EventsTransport, Transport};
use odyssey_protocol::image::ImageCommand;
use odyssey_protocol::v1::{Request, UnitMsg};
use tokio::sync::oneshot;

use super::{FakeLink, Harness, WAIT, device, encode, start_handler_with_links};
use crate::device_tasks::messages::{DeviceTaskMessage, TaskError};

async fn request_images(
    harness: &Harness,
) -> Result<crate::device_tasks::image_stream::ImageResponseStream, tonic::Status> {
    let (reply, answer) = oneshot::channel();
    harness
        .send(DeviceTaskMessage::StartImages {
            config: odyssey_protocol::image::ImageStreamConfig {
                camera: odyssey_protocol::Port::Nf,
                fps: 5,
            },
            renewals: crate::device_tasks::ImageRenewals(Box::pin(futures::stream::pending())),
            reply,
        })
        .await;
    tokio::time::timeout(WAIT, answer)
        .await
        .expect("image request finishes")
        .expect("handler replies")
        .expect("handler serves request")
}

#[tokio::test]
async fn image_capture_rejects_usb_control_with_bluetooth_events() {
    let usb = FakeLink::with_images(true);
    let ble = FakeLink::with_images(true);
    let mut connected = device(true);
    connected.events_connected = true;
    connected.transport = Transport::Usb;
    let harness = start_handler_with_links(
        connected,
        None,
        Some(usb.device.clone()),
        Some(ble.device.clone()),
    );
    let error = request_images(&harness)
        .await
        .expect_err("BLE is not an image transport");
    assert_eq!(error.code(), tonic::Code::FailedPrecondition);
}

#[tokio::test]
async fn image_owner_keeps_independent_reports_and_restarts_after_drop() {
    let mut usb = FakeLink::with_images(true);
    let mut connected = device(true);
    connected.transport = Transport::Usb;
    connected.events_transport = EventsTransport::Wired;
    connected.events_connected = true;
    let mut harness = start_handler_with_links(
        connected,
        None,
        Some(usb.device.clone()),
        Some(usb.device.clone()),
    );
    let images = request_images(&harness).await.expect("image stream starts");
    let error = request_images(&harness)
        .await
        .expect_err("one camera owner per unit");
    assert_eq!(error.code(), tonic::Code::ResourceExhausted);
    usb.report_impact(811).await;
    harness.expect_impact(811).await;
    drop(images);
    let images = request_images(&harness)
        .await
        .expect("capture restarts immediately after cancellation");
    assert!(
        usb.receives(|request| matches!(request, Request::ImageCommand(ImageCommand::Stop { .. })))
            .await,
        "consumer drop stops image capture"
    );
    usb.report_impact(812).await;
    harness.expect_impact(812).await;
    drop(images);
}

/// An older tracker's sensor stays in image mode until it reboots, and can't answer until then.
#[tokio::test]
async fn sensor_settings_are_refused_until_an_older_tracker_reboots_after_images() {
    use futures::StreamExt as _;

    type Ask<T> = fn(oneshot::Sender<Result<T, TaskError>>) -> DeviceTaskMessage;

    let mut usb = FakeLink::with_images(true);
    let mut connected = device(true);
    connected.product_id = odyssey_protocol::ProductId::AtsLite as u16;
    connected.transport = Transport::Usb;
    connected.events_transport = EventsTransport::Wired;
    connected.events_connected = true;
    let harness = start_handler_with_links(
        connected,
        None,
        Some(usb.device.clone()),
        Some(usb.device.clone()),
    );
    let mut images = request_images(&harness).await.expect("image stream starts");
    usb.requests();

    let reads: [Ask<u8>; 2] = [
        |reply| DeviceTaskMessage::ReadRegister {
            port: odyssey_protocol::Port::Nf,
            bank: 0,
            address: 1,
            reply,
        },
        |reply| DeviceTaskMessage::ReadConfig { kind: 0, reply },
    ];
    let writes: [Ask<()>; 3] = [
        |reply| DeviceTaskMessage::WriteRegister {
            port: odyssey_protocol::Port::Nf,
            bank: 0,
            address: 1,
            data: 1,
            reply,
        },
        |reply| DeviceTaskMessage::WriteConfig {
            kind: 0,
            value: 1,
            reply,
        },
        |reply| DeviceTaskMessage::FlashSettings { reply },
    ];
    for request in reads {
        let refused = harness.ask(request).await.expect_err("refused");
        assert!(refused.to_string().contains("reboot"), "{refused}");
    }
    for request in writes {
        let refused = harness.ask(request).await.expect_err("refused");
        assert!(refused.to_string().contains("reboot"), "{refused}");
    }
    let ended = images.next().await.expect("the stream says why it ends");
    assert_eq!(
        ended.expect_err("the images end").code(),
        tonic::Code::Aborted
    );
    assert!(
        usb.requests()
            .iter()
            .all(|request| matches!(request, Request::ImageCommand(ImageCommand::Stop { .. }))),
        "nothing else reaches the tracker"
    );
}

#[tokio::test]
async fn rejected_image_start_restores_sensor_subscriptions() {
    // A unit without image support refuses the command.
    let usb = FakeLink::new();
    let mut connected = device(true);
    connected.transport = Transport::Usb;
    connected.events_transport = EventsTransport::Wired;
    connected.events_connected = true;
    let mut harness = start_handler_with_links(
        connected,
        None,
        Some(usb.device.clone()),
        Some(usb.device.clone()),
    );
    let error = request_images(&harness)
        .await
        .expect_err("the unit refuses image capture");
    assert_eq!(error.code(), tonic::Code::FailedPrecondition);
    usb.report_impact(813).await;
    harness.expect_impact(813).await;
}

#[tokio::test]
async fn image_frames_use_the_events_endpoint_and_end_when_usb_detaches() {
    use futures::StreamExt as _;
    use odyssey_protocol::image::{IMAGE_CHUNK_CAPACITY, ImageChunk};

    let control = FakeLink::new();
    let mut events = FakeLink::with_images(true);
    let mut connected = device(true);
    connected.transport = Transport::Usb;
    connected.events_transport = EventsTransport::Wired;
    connected.events_connected = true;
    let harness = start_handler_with_links(
        connected,
        None,
        Some(control.device.clone()),
        Some(events.device.clone()),
    );
    let mut images = request_images(&harness)
        .await
        .expect("wired events endpoint supports images");
    let generation = tokio::time::timeout(WAIT, async {
        loop {
            let request = events.sent.recv().await.expect("events endpoint is open");
            if let Request::ImageCommand(ImageCommand::Start { generation, .. }) = request {
                break generation;
            }
        }
    })
    .await
    .expect("Start is sent to events, not control");
    for offset in (0..98 * 98).step_by(IMAGE_CHUNK_CAPACITY) {
        let len = IMAGE_CHUNK_CAPACITY.min(98 * 98 - offset);
        events
            .to_host
            .send(encode(&UnitMsg::ImageChunk(ImageChunk {
                generation,
                frame_id: 7,
                timestamp_us: 500,
                objects_timestamp_us: 490,
                camera: odyssey_protocol::Port::Nf,
                width: 98,
                height: 98,
                object_count: 0,
                offset: offset as u32,
                len: len as u16,
                data: [27; IMAGE_CHUNK_CAPACITY],
            })))
            .await
            .expect("events packet delivered");
    }
    let frame = tokio::time::timeout(WAIT, images.next())
        .await
        .expect("complete frame arrives")
        .expect("stream stays open")
        .expect("valid image");
    assert_eq!(frame.frame_id, 7);
    assert_eq!(frame.pixels, vec![27; 98 * 98]);
    assert_eq!(frame.objects_timestamp_us, 490);
    harness.send(DeviceTaskMessage::RemoveControlDevice).await;
    let error = tokio::time::timeout(WAIT, images.next())
        .await
        .expect("disconnect terminates stream")
        .expect("disconnect has a status")
        .expect_err("USB detach invalidates image session");
    assert_eq!(error.code(), tonic::Code::Aborted);
    assert!(images.next().await.is_none());
}
