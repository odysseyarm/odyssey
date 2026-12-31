//! Camera pictures, and the reports before and after them.

use odyssey_protocol::image::{IMAGE_LEASE_RENEW_INTERVAL_MS, ImageCommand};
use odyssey_protocol::v1::{Request, ShotDetectionMode, UnitMsg};
use tokio::sync::oneshot;
use tokio::time::Duration;

use super::{
    FakeLink, Harness, Owner, WAIT, device, encode, over_cable, over_radio,
    start_handler_with_device, start_handler_with_links, start_unit_over_ble,
};
use crate::device_tasks::image_stream::{ImageError, ImageFrames};
use crate::device_tasks::messages::{DeviceTaskMessage, ImpactSetting, TaskError};

async fn request_images(harness: &Harness) -> Result<ImageFrames, ImageError> {
    let (reply, answer) = oneshot::channel();
    harness
        .send(DeviceTaskMessage::StartImages {
            config: odyssey_protocol::image::ImageStreamConfig {
                camera: odyssey_protocol::Port::Nf,
                fps: 5,
            },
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
async fn bluetooth_carries_no_images() {
    let ble = FakeLink::with_images(true);
    let links = over_radio(ble.device.clone(), &Owner::default(), true);
    let harness = start_handler_with_links(links);
    let error = request_images(&harness)
        .await
        .expect_err("BLE is not an image transport");
    assert_eq!(error, ImageError::NoCable);
}

#[tokio::test]
async fn image_owner_keeps_independent_reports_and_restarts_after_drop() {
    let mut usb = FakeLink::with_images(true);
    let mut harness = start_handler_with_links(over_cable(usb.device.clone()));
    let images = request_images(&harness).await.expect("image stream starts");
    let error = request_images(&harness)
        .await
        .expect_err("one camera owner per unit");
    assert_eq!(error, ImageError::Busy);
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

/// A tracker stops sending pictures once nobody renews its lease.
#[tokio::test(start_paused = true)]
async fn a_tracker_hears_that_its_pictures_are_still_wanted_until_nobody_takes_them() {
    let renews =
        |request: &Request| matches!(request, Request::ImageCommand(ImageCommand::Renew { .. }));
    let mut usb = FakeLink::with_images(true);
    let harness = start_handler_with_links(over_cable(usb.device.clone()));
    let images = request_images(&harness).await.expect("image stream starts");
    for _ in 0..3 {
        assert!(usb.receives(renews).await);
    }
    drop(images);
    assert!(
        usb.receives(|request| matches!(request, Request::ImageCommand(ImageCommand::Stop { .. })))
            .await
    );
    tokio::time::sleep(Duration::from_millis(3 * IMAGE_LEASE_RENEW_INTERVAL_MS)).await;
    assert!(!usb.requests().iter().any(renews));
}

/// An older tracker's sensor stays in image mode until it reboots, and can't answer until then.
#[tokio::test]
async fn sensor_settings_are_refused_until_an_older_tracker_reboots_after_images() {
    use futures::StreamExt as _;

    type Ask<T> = fn(oneshot::Sender<Result<T, TaskError>>) -> DeviceTaskMessage;

    let mut usb = FakeLink::with_images(true);
    let mut older = device();
    older.product_id = odyssey_protocol::ProductId::AtsLite as u16;
    let harness = start_handler_with_device(older, over_cable(usb.device.clone()));
    let mut images = request_images(&harness).await.expect("image stream starts");
    usb.requests();

    let reads: [Ask<u8>; 2] = [
        |reply| DeviceTaskMessage::ReadRegister {
            port: odyssey_protocol::Port::Nf,
            bank: 0,
            address: 1,
            reply,
        },
        |reply| DeviceTaskMessage::ReadConfig {
            setting: ImpactSetting::Threshold,
            reply,
        },
    ];
    let writes: [Ask<()>; 4] = [
        |reply| DeviceTaskMessage::WriteRegister {
            port: odyssey_protocol::Port::Nf,
            bank: 0,
            address: 1,
            data: 1,
            reply,
        },
        |reply| DeviceTaskMessage::WriteConfig {
            setting: ImpactSetting::Threshold,
            value: 1,
            reply,
        },
        |reply| DeviceTaskMessage::SetShotDetectionMode {
            mode: ShotDetectionMode::Smart,
            reply,
        },
        |reply| DeviceTaskMessage::FlashSettings { reply },
    ];
    let refused = harness
        .ask(|reply| DeviceTaskMessage::GetShotDetectionModes { reply })
        .await
        .expect_err("refused");
    assert!(refused.to_string().contains("reboot"), "{refused}");
    for request in reads {
        let refused = harness.ask(request).await.expect_err("refused");
        assert!(refused.to_string().contains("reboot"), "{refused}");
    }
    for request in writes {
        let refused = harness.ask(request).await.expect_err("refused");
        assert!(refused.to_string().contains("reboot"), "{refused}");
    }
    let ended = images.next().await.expect("the stream says why it ends");
    assert_eq!(ended.expect_err("the images end"), ImageError::Interrupted);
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
    let mut harness = start_handler_with_links(over_cable(usb.device.clone()));
    let error = request_images(&harness)
        .await
        .expect_err("the unit refuses image capture");
    assert_eq!(error, ImageError::Unsupported);
    usb.report_impact(813).await;
    harness.expect_impact(813).await;
}

#[tokio::test]
async fn image_frames_use_the_cable_and_end_when_it_is_pulled() {
    use futures::StreamExt as _;
    use odyssey_protocol::image::{IMAGE_CHUNK_CAPACITY, ImageChunk};

    let mut ble = FakeLink::new();
    let mut usb = FakeLink::with_images(true);
    let harness = start_unit_over_ble(&ble);
    harness.plug_usb(&usb).await;
    let mut images = request_images(&harness)
        .await
        .expect("the cable supports images");
    let generation = tokio::time::timeout(WAIT, async {
        loop {
            let request = usb.sent.recv().await.expect("the cable is open");
            if let Request::ImageCommand(ImageCommand::Start { generation, .. }) = request {
                break generation;
            }
        }
    })
    .await
    .expect("Start is sent over the cable");
    for offset in (0..98 * 98).step_by(IMAGE_CHUNK_CAPACITY) {
        let len = IMAGE_CHUNK_CAPACITY.min(98 * 98 - offset);
        usb.to_host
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
            .expect("the packet is delivered");
    }
    let frame = tokio::time::timeout(WAIT, images.next())
        .await
        .expect("complete frame arrives")
        .expect("stream stays open")
        .expect("valid image");
    assert_eq!(frame.frame_id, 7);
    assert_eq!(frame.pixels, vec![27; 98 * 98]);
    assert_eq!(frame.objects_timestamp_us, 490);
    harness.send(DeviceTaskMessage::RemoveCable).await;
    let error = tokio::time::timeout(WAIT, images.next())
        .await
        .expect("disconnect terminates stream")
        .expect("disconnect has a reason")
        .expect_err("USB detach invalidates image session");
    assert_eq!(error, ImageError::Interrupted);
    assert!(images.next().await.is_none());
    assert!(
        !ble.requests()
            .iter()
            .any(|request| matches!(request, Request::ImageCommand(_)))
    );
}
