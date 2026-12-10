use std::collections::HashMap;

use odyssey_protocol::Port;
use odyssey_protocol::image::{IMAGE_CHUNK_CAPACITY, ImageChunk, ImageObject, ObjectFeature};
use odyssey_protocol::v1::Error as WireError;
use tokio_stream::StreamExt as _;

use super::*;
use crate::device::VmDevice;
use crate::device::transport::{LinkKind, Transport};
use crate::device::vm_device::test_peer::{Peer, hello, link};

fn config() -> ImageStreamConfig {
    ImageStreamConfig {
        camera: Port::Nf,
        fps: 5,
    }
}

async fn status(peer: &Peer, generation: u32, status: ImageStatusCode) {
    peer.send(&UnitMsg::ImageStatus(ImageStatus { generation, status }))
        .await;
}

/// The next request, which must be an image command.
async fn command_of(peer: &mut Peer) -> (u16, ImageCommand) {
    let (id, body) = peer.request().await;
    let Request::ImageCommand(command) = body else {
        panic!("expected an image command, got {body:?}");
    };
    (id, command)
}

/// Answers an image command the way the firmware does: the response, then the status.
async fn finish(peer: &mut Peer, id: u16, generation: u32, code: ImageStatusCode) {
    peer.ok(id).await;
    status(peer, generation, code).await;
}

async fn start(peer: &mut Peer) -> u32 {
    let (id, command) = command_of(peer).await;
    let ImageCommand::Start { generation, .. } = command else {
        panic!("expected Start, got {command:?}");
    };
    finish(peer, id, generation, ImageStatusCode::Started).await;
    generation
}

fn chunk(generation: u32, frame_id: u32, offset: u32, len: u16, byte: u8) -> ImageChunk {
    ImageChunk {
        generation,
        frame_id,
        timestamp_us: 123,
        objects_timestamp_us: 111,
        camera: Port::Nf,
        width: 98,
        height: 98,
        object_count: 0,
        offset,
        len,
        data: [byte; IMAGE_CHUNK_CAPACITY],
    }
}

#[tokio::test]
async fn drop_then_immediate_restart_waits_for_stop_and_excludes_stale_pixels() {
    let (device, mut peer) = link();
    let opening = tokio::spawn({
        let device = device.clone();
        async move { device.stream_images(config()).await }
    });
    let old_generation = start(&mut peer).await;
    let stream = opening.await.unwrap().unwrap();
    drop(stream);
    let replacement = tokio::spawn({
        let device = device.clone();
        async move { device.stream_images(config()).await }
    });
    let (stop_id, stop) = command_of(&mut peer).await;
    assert!(matches!(stop, ImageCommand::Stop { generation } if generation == old_generation));
    assert!(
        !replacement.is_finished(),
        "replacement must await the old Stop acknowledgment"
    );
    assert!(peer.try_request().is_none());
    finish(&mut peer, stop_id, old_generation, ImageStatusCode::Stopped).await;
    let (start_id, command) = command_of(&mut peer).await;
    let ImageCommand::Start {
        generation: new_generation,
        ..
    } = command
    else {
        panic!("expected replacement Start");
    };
    // Late data of the old session may precede the new acknowledgment. None of it belongs to
    // the new startup.
    status(&peer, old_generation, ImageStatusCode::Stopped).await;
    peer.send(&UnitMsg::ImageChunk(chunk(old_generation, 89, 0, 192, 255)))
        .await;
    peer.send(&UnitMsg::ImageObject(ImageObject {
        generation: old_generation,
        frame_id: 89,
        index: 0,
        feature: ObjectFeature {
            id: 0,
            x: 1.0,
            y: 1.0,
            area: 1,
            mean_brightness: 255,
            max_brightness: None,
            bounds: None,
            radius: None,
            aspect_ratio: None,
            is_circle: None,
        },
    }))
    .await;
    finish(
        &mut peer,
        start_id,
        new_generation,
        ImageStatusCode::Started,
    )
    .await;
    assert_ne!(old_generation, new_generation);
    let mut stream = replacement.await.unwrap().unwrap();
    // The owned stream keeps the link alive independently of this handle.
    drop(device);
    tokio::task::yield_now().await;
    assert!(peer.try_request().is_none());
    peer.send(&UnitMsg::ImageChunk(chunk(old_generation, 90, 0, 192, 255)))
        .await;
    for offset in (0..98 * 98).step_by(IMAGE_CHUNK_CAPACITY) {
        peer.send(&UnitMsg::ImageChunk(chunk(
            new_generation,
            1,
            offset as u32,
            (98 * 98 - offset).min(IMAGE_CHUNK_CAPACITY) as u16,
            42,
        )))
        .await;
    }
    let frame = stream.next().await.unwrap().unwrap();
    assert_eq!(frame.frame_id, 1);
    assert_eq!(frame.pixels, vec![42; 98 * 98]);
    let stopping = tokio::spawn(async move { stream.stop().await });
    let (stop_id, stop) = command_of(&mut peer).await;
    assert!(matches!(stop, ImageCommand::Stop { generation } if generation == new_generation));
    finish(&mut peer, stop_id, new_generation, ImageStatusCode::Stopped).await;
    stopping.await.unwrap().unwrap();
}

#[tokio::test]
async fn cancelled_start_still_stops_before_a_successor_can_start() {
    let (device, mut peer) = link();
    let opening = tokio::spawn({
        let device = device.clone();
        async move { device.stream_images(config()).await }
    });
    let (_, command) = command_of(&mut peer).await;
    let ImageCommand::Start { generation, .. } = command else {
        panic!("expected Start");
    };
    opening.abort();
    assert!(matches!(opening.await, Err(error) if error.is_cancelled()));
    let replacement = tokio::spawn({
        let device = device.clone();
        async move { device.stream_images(config()).await }
    });
    let (stop_id, stop) = command_of(&mut peer).await;
    assert!(matches!(stop, ImageCommand::Stop { generation: old } if old == generation));
    assert!(peer.try_request().is_none());
    finish(&mut peer, stop_id, generation, ImageStatusCode::Stopped).await;
    let next_generation = start(&mut peer).await;
    let mut stream = replacement.await.unwrap().unwrap();
    let closing = tokio::spawn(async move { stream.stop().await });
    let (stop_id, _) = command_of(&mut peer).await;
    finish(
        &mut peer,
        stop_id,
        next_generation,
        ImageStatusCode::Stopped,
    )
    .await;
    closing.await.unwrap().unwrap();
}

#[tokio::test]
async fn legacy_stop_reports_reboot_and_releases_owner_without_claiming_tracking_recovery() {
    let (device, mut peer) = link();
    let opening = tokio::spawn({
        let device = device.clone();
        async move { device.stream_images(config()).await }
    });
    let generation = start(&mut peer).await;
    let mut stream = opening.await.unwrap().unwrap();
    let closing = tokio::spawn(async move { stream.stop().await });
    let (stop_id, _) = command_of(&mut peer).await;
    finish(
        &mut peer,
        stop_id,
        generation,
        ImageStatusCode::RebootRequired,
    )
    .await;
    assert!(matches!(
        closing.await.unwrap(),
        Err(Error::ImageStatus(ImageStatusCode::RebootRequired))
    ));

    // The host owner is free, but the sensor still requires recovery. A new caller must reach
    // the device, not get Busy from an abandoned host session or a cached Unsupported refusal.
    let successor = tokio::spawn({
        let device = device.clone();
        async move { device.stream_images(config()).await }
    });
    let (id, command) = command_of(&mut peer).await;
    let ImageCommand::Start {
        generation: next, ..
    } = command
    else {
        panic!("expected fresh Start");
    };
    assert_ne!(next, generation);
    finish(&mut peer, id, next, ImageStatusCode::RebootRequired).await;
    assert!(matches!(
        successor.await.unwrap(),
        Err(Error::ImageStatus(ImageStatusCode::RebootRequired))
    ));
}

#[tokio::test]
async fn an_unsupported_refusal_is_cached_without_another_request() {
    let (device, mut peer) = link();
    let opening = tokio::spawn({
        let device = device.clone();
        async move { device.stream_images(config()).await }
    });
    let (id, _) = peer.request().await;
    peer.answer(id, Err(WireError::Unsupported)).await;
    assert!(matches!(
        opening.await.unwrap(),
        Err(Error::ImageUnsupported)
    ));
    assert!(matches!(
        device.stream_images(config()).await,
        Err(Error::ImageUnsupported)
    ));
    assert!(peer.try_request().is_none());
}

#[tokio::test]
async fn non_usb_link_is_rejected_before_any_wire_request() {
    let (outgoing, mut requests) = mpsc::channel(8);
    let (_replies, incoming) = mpsc::channel(8);
    let mut transport = Transport::from_channels(outgoing, incoming);
    transport.kind = LinkKind::Relayed;
    let device = VmDevice::start(transport, false);
    device.core.hello.set(hello(512)).unwrap();
    assert!(matches!(
        device.stream_images(config()).await,
        Err(Error::ImageUsbRequired)
    ));
    requests.try_recv().unwrap_err();
}

#[tokio::test]
async fn malformed_frame_is_terminal_even_when_valid_frames_follow_immediately() {
    let (device, mut peer) = link();
    let opening = tokio::spawn({
        let device = device.clone();
        async move { device.stream_images(config()).await }
    });
    let generation = start(&mut peer).await;
    let mut stream = opening.await.unwrap().unwrap();
    // 193 bytes in a chunk that holds 192.
    peer.send(&UnitMsg::ImageChunk(chunk(generation, 1, 0, 193, 1)))
        .await;
    for offset in (0..98 * 98).step_by(IMAGE_CHUNK_CAPACITY) {
        peer.send(&UnitMsg::ImageChunk(chunk(
            generation,
            2,
            offset as u32,
            (98 * 98 - offset).min(IMAGE_CHUNK_CAPACITY) as u16,
            1,
        )))
        .await;
    }
    let (stop_id, stop) = command_of(&mut peer).await;
    assert!(matches!(stop, ImageCommand::Stop { generation: stopping } if stopping == generation));
    finish(&mut peer, stop_id, generation, ImageStatusCode::Stopped).await;
    assert!(matches!(
        stream.next().await,
        Some(Err(Error::InvalidImage(_)))
    ));
    assert!(stream.next().await.is_none());
}

#[tokio::test(start_paused = true)]
async fn backpressured_start_timeout_does_not_poison_future_sessions_as_unsupported() {
    let (outgoing, mut requests) = mpsc::channel(1);
    outgoing.try_send(vec![0]).unwrap();
    let (replies, incoming) = mpsc::channel(8);
    let device = VmDevice::from_hello_channels(hello(512), outgoing, incoming);
    let mut peer = Peer {
        requests: mpsc::channel(1).1,
        keys: HashMap::new(),
        replies,
    };
    let opening = tokio::spawn({
        let device = device.clone();
        async move { device.stream_images(config()).await }
    });
    // Neither Start nor its uncertain-start cleanup can reach the full writer. Tokio's paused
    // clock advances through their bounded command deadlines.
    assert!(matches!(opening.await.unwrap(), Err(Error::Timeout(_))));
    assert_eq!(requests.recv().await.unwrap(), vec![0]);
    peer.requests = requests;
    let retry = tokio::spawn({
        let device = device.clone();
        async move { device.stream_images(config()).await }
    });
    let generation = start(&mut peer).await;
    let mut stream = retry.await.unwrap().unwrap();
    let closing = tokio::spawn(async move { stream.stop().await });
    let (stop_id, _) = command_of(&mut peer).await;
    finish(&mut peer, stop_id, generation, ImageStatusCode::Stopped).await;
    closing.await.unwrap().unwrap();
}
