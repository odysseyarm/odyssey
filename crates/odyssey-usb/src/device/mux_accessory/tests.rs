use odyssey_protocol::accessory::{self, Command, Completion, Event, Reply};
use odyssey_protocol::v1::{DongleRequest, DongleToHost, Error as WireError};
use tokio::sync::broadcast;

use super::REQUEST_TIMEOUT;
use crate::Error;
use crate::device::mux_device::test_dongle::{Dongle, dongle};

/// The next accessory request the host queued, with its request id.
async fn accessory_request(dongle: &mut Dongle) -> (u16, accessory::Request) {
    let (id, body) = dongle.request().await;
    let DongleRequest::Accessory(request) = body else {
        panic!("expected an accessory request, got {body:?}");
    };
    (id, request)
}

async fn complete(dongle: &Dongle, id: u32, result: Result<Reply, accessory::Error>) {
    dongle
        .send(&DongleToHost::AccessoryCompletion(Completion {
            id,
            result,
        }))
        .await;
}

#[tokio::test]
async fn unrelated_completion_cannot_finish_request_and_firmware_failure_is_preserved() {
    let (device, mut dongle) = dongle().await;
    let mut events = device.subscribe_accessory_events();
    let pending = tokio::spawn({
        let device = device.clone();
        async move { device.accessory_request(Command::Capabilities()).await }
    });
    let (id, sent) = accessory_request(&mut dongle).await;
    dongle.ok(id).await;
    complete(&dongle, sent.id + 1, Ok(Reply::Done())).await;
    dongle
        .send(&DongleToHost::AccessoryEvent(Event::Disconnected {
            address: [1; 6],
        }))
        .await;
    assert_eq!(
        events.recv().await.unwrap(),
        Event::Disconnected { address: [1; 6] }
    );
    assert!(!pending.is_finished());
    complete(&dongle, sent.id, Err(accessory::Error::Security)).await;
    assert!(matches!(
        pending.await.unwrap(),
        Err(Error::Accessory(accessory::Error::Security))
    ));
}

#[tokio::test]
async fn a_refused_request_fails_without_waiting_for_a_completion() {
    let (device, mut dongle) = dongle().await;
    let pending = tokio::spawn({
        let device = device.clone();
        async move {
            device
                .accessory_request(Command::Scan { enabled: true })
                .await
        }
    });
    let (id, _) = accessory_request(&mut dongle).await;
    dongle.answer(id, Err(WireError::Busy)).await;
    assert!(matches!(
        pending.await.unwrap(),
        Err(Error::Device(WireError::Busy))
    ));
}

#[tokio::test(start_paused = true)]
async fn timeout_releases_capacity_without_reusing_late_completion_id() {
    let (device, mut dongle) = dongle().await;
    let pending = tokio::spawn({
        let device = device.clone();
        async move { device.accessory_request(Command::Capabilities()).await }
    });
    let (id, old) = accessory_request(&mut dongle).await;
    dongle.ok(id).await;
    tokio::time::advance(REQUEST_TIMEOUT).await;
    assert!(
        matches!(pending.await.unwrap(), Err(Error::Timeout(timeout)) if timeout == REQUEST_TIMEOUT)
    );
    let next = tokio::spawn({
        let device = device.clone();
        async move {
            device
                .accessory_request(Command::Scan { enabled: false })
                .await
        }
    });
    let (id, sent) = accessory_request(&mut dongle).await;
    dongle.ok(id).await;
    assert_ne!(sent.id, old.id);
    complete(&dongle, old.id, Ok(Reply::Done())).await;
    complete(&dongle, sent.id, Err(accessory::Error::Gatt)).await;
    assert!(matches!(
        next.await.unwrap(),
        Err(Error::Accessory(accessory::Error::Gatt))
    ));
}

#[tokio::test(start_paused = true)]
async fn unplug_wakes_requests_events_and_future_clone_requests() {
    let (device, mut dongle) = dongle().await;
    let clone = device.clone();
    let mut events = clone.subscribe_accessory_events();
    let pending = tokio::spawn({
        let device = clone.clone();
        async move { device.accessory_request(Command::Capabilities()).await }
    });
    accessory_request(&mut dongle).await;
    drop(dongle.replies);
    let result = tokio::time::timeout(std::time::Duration::from_millis(1), pending)
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(result, Err(Error::Closed)));
    assert!(matches!(
        events.recv().await,
        Err(broadcast::error::RecvError::Closed)
    ));
    assert!(matches!(
        clone.accessory_request(Command::Capabilities()).await,
        Err(Error::Closed)
    ));
}

#[tokio::test]
async fn shared_capacity_bounds_pending_operations() {
    let (device, mut dongle) = dongle().await;
    let mut pending = Vec::new();
    for _ in 0..accessory::MAX_PENDING_REQUESTS {
        pending.push(tokio::spawn({
            let device = device.clone();
            async move { device.accessory_request(Command::Capabilities()).await }
        }));
        let (id, _) = accessory_request(&mut dongle).await;
        dongle.ok(id).await;
    }
    assert!(matches!(
        device.accessory_request(Command::Capabilities()).await,
        Err(Error::Busy)
    ));
    assert!(dongle.try_request().is_none());
    for task in pending {
        task.abort();
    }
}

#[tokio::test]
async fn slow_or_dropped_event_subscribers_do_not_pin_completion_routing() {
    let (device, mut dongle) = dongle().await;
    let slow = device.subscribe_accessory_events();
    drop(device.subscribe_accessory_events());
    for index in 0..super::EVENT_CAPACITY + 8 {
        dongle
            .send(&DongleToHost::AccessoryEvent(Event::PairingWindow {
                address: [1; 6],
                seconds_remaining: (index % 200) as u8,
            }))
            .await;
    }
    let pending = tokio::spawn({
        let device = device.clone();
        async move { device.accessory_request(Command::Capabilities()).await }
    });
    let (id, sent) = accessory_request(&mut dongle).await;
    dongle.ok(id).await;
    complete(&dongle, sent.id, Ok(Reply::Done())).await;
    assert!(matches!(pending.await.unwrap(), Ok(Reply::Done())));
    drop(slow);
}
