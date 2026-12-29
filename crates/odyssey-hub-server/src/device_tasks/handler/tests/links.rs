//! Which link carries what, while the cable and Bluetooth come and go.

use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use odyssey_hub_common::device::{Device, DeviceGate, EventsTransport, Transport};
use odyssey_hub_common::events::{DeviceEvent, DeviceEventKind, Event};
use odyssey_protocol::v1::{Hello, Request, StreamAction};
use odyssey_usb::device::VmDevice;
use tokio::sync::oneshot;

use super::{
    ALL_CAPABILITIES, FakeLink, FakeUnit, Harness, IDENTITY, Owner, UUID, WAIT, hello, over_cable,
    over_dongle, over_radio, start_handler, start_handler_with_links, start_unit_over_ble,
};
use crate::device_tasks::handler::CALL_TIMEOUT;
use crate::device_tasks::messages::{DeviceTaskMessage, Message};

async fn simulated_dongle(simulator: &odyssey_sim::Simulator) -> odyssey_usb::device::MuxDevice {
    simulator
        .handle()
        .execute(odyssey_sim::Command::DongleUsb { plugged: true })
        .await
        .expect("the simulator runs");
    simulator
        .connect_dongle(odyssey_sim::DONGLE_UUID)
        .await
        .and_then(odyssey_usb::device::Session::into_device)
        .expect("the dongle is plugged in")
}

/// The dongle loses the unit before its link got here.
#[tokio::test]
async fn a_handler_that_never_gets_a_link_ends() {
    let mut harness = start_handler();
    harness
        .send(DeviceTaskMessage::RemoveRadio(Owner::default()))
        .await;
    // The handler ends on its own while the command channel is still open.
    assert!(matches!(
        harness.next_message().await,
        Message::Disconnect(_)
    ));
    harness.task.await.expect("the handler ends");
}

#[tokio::test]
async fn a_dongle_that_did_not_add_the_link_can_not_remove_it() {
    let (usb, ble) = (FakeLink::new(), FakeLink::new());
    let owner = Owner::default();
    let other = || DeviceTaskMessage::RemoveRadio(Owner::default());

    let harness = start_handler_with_links(over_cable(usb.device.clone()));
    harness.send(other()).await;
    harness.barrier().await;
    assert!(harness.finish().await.events_connected);

    let mut harness = start_handler_with_links(over_radio(ble.device.clone(), &owner, false));
    harness.send(other()).await;
    harness.barrier().await;
    harness.send(DeviceTaskMessage::RemoveRadio(owner)).await;
    let Message::Disconnect(disconnected) = harness.next_message().await else {
        panic!("current dongle departure must disconnect the unit");
    };
    assert!(!disconnected.events_connected);
    harness.task.await.expect("the handler ends");
}

async fn add_through_dongle(
    harness: &Harness,
    link: &VmDevice,
    simulator: &odyssey_sim::Simulator,
    owner: &Owner,
) {
    harness
        .send(DeviceTaskMessage::AddRadio {
            device: link.clone(),
            hub: simulated_dongle(simulator).await,
            address: UUID,
            owner: Arc::clone(owner),
        })
        .await;
}

/// The computer's own Bluetooth controls a tracker. The tracker connects to a dongle, and the
/// computer notices only later that its own link is gone.
#[tokio::test]
async fn a_tracker_that_moves_to_a_dongle_is_not_controlled_over_its_old_link() {
    let simulator = odyssey_sim::Simulator::new();
    let (computer, dongle) = (Owner::default(), Owner::default());
    // A dongle that needs an update carries nothing but that.
    let mut needs_update = hello(ALL_CAPABILITIES, IDENTITY);
    needs_update.protocol[1] -= 1;
    for (hello, gate) in [
        (hello(ALL_CAPABILITIES, IDENTITY), DeviceGate::None),
        (needs_update, DeviceGate::UpdateRequired),
    ] {
        let mut old = FakeLink::new();
        let new = FakeLink::with_hello(false, hello);
        let mut harness = start_handler_with_links(over_radio(old.device.clone(), &computer, true));
        harness.barrier().await;
        old.requests();

        add_through_dongle(&harness, &new.device, &simulator, &dongle).await;
        let moved = harness.next_update().await;
        assert_eq!((moved.control, moved.gate), (false, gate));
        assert_eq!(moved.events_connected, gate == DeviceGate::None);
        harness
            .send(DeviceTaskMessage::RemoveRadio(Arc::clone(&computer)))
            .await;
        harness
            .ask(|reply| DeviceTaskMessage::CancelPairing { reply })
            .await
            .expect_err("a dongle carries no control");
        assert_eq!(old.requests().len(), 0, "{gate:?}");

        harness
            .send(DeviceTaskMessage::RemoveRadio(Arc::clone(&dongle)))
            .await;
        let last = loop {
            if let Message::Disconnect(last) = harness.next_message().await {
                break last;
            }
        };
        assert!(!last.control && !last.events_connected, "{gate:?}");
        harness.task.await.expect("the handler ends");
    }
}

/// The hub asks for these after the tracker connects, which takes a moment.
#[tokio::test]
async fn versions_that_were_read_over_the_cable_stay_known_without_it() {
    let (ble, usb) = (FakeLink::new(), FakeLink::new());
    let mut harness = start_unit_over_ble(&ble);
    harness.plug_usb(&usb).await;
    let version = |text: &str| text.parse().expect("valid version");
    harness
        .send(DeviceTaskMessage::SetNetCoreVersion(version("0.1.1")))
        .await;
    harness
        .send(DeviceTaskMessage::SetBootloaderVersion(version("0.2.1")))
        .await;
    harness.send(DeviceTaskMessage::RemoveCable).await;
    for _ in 0..3 {
        harness.next_update().await;
    }
    let unplugged = harness.next_update().await;
    assert_eq!(unplugged.transport, Transport::UsbMux);
    assert!(unplugged.netcore_known);
    assert_eq!(unplugged.netcore_version, version("0.1.1"));
    assert_eq!(unplugged.bootloader_version, version("0.2.1"));

    // The next scan tells that the cable is gone, too, which is no news.
    harness.send(DeviceTaskMessage::RemoveCable).await;
    harness.barrier().await;
    assert!(harness.messages.try_recv().is_err());
}

fn stops_a_stream(action: StreamAction) -> bool {
    matches!(action, StreamAction::Disable | StreamAction::DisableAll)
}

/// A peer with a different aggregate schema and no per-report keys.
fn mismatched_hello() -> Hello {
    let mut mismatched = hello(ALL_CAPABILITIES, "1.2.3");
    mismatched.data_schema_hash = [0xAA; 8];
    mismatched.extensions.0.clear();
    mismatched
}

#[tokio::test]
async fn a_schema_mismatch_never_marks_events_active_on_a_merged_unit() {
    let mut usb = FakeLink::with_hello(false, mismatched_hello());
    let mut harness = start_handler();

    harness.plug_usb(&usb).await;
    let plugged = harness.next_update().await;

    assert_eq!(plugged.gate, DeviceGate::SchemaMismatch);
    let event = tokio::time::timeout(WAIT, harness.events.recv())
        .await
        .expect("a state change event arrives")
        .expect("channel open");
    let Event::DeviceEvent(DeviceEvent(updated, DeviceEventKind::StateChanged)) = event else {
        panic!("expected StateChanged");
    };
    assert_eq!(updated, plugged);
    assert!(plugged.control);
    assert!(!plugged.events_connected);
    assert!(
        !usb.stream_actions().contains(&StreamAction::Enable),
        "no stream may be subscribed"
    );
}

#[tokio::test]
async fn plugging_usb_into_a_unit_on_ble_keeps_one_device_and_moves_events_to_usb() {
    let ble = FakeLink::new();
    let mut usb = FakeLink::new();
    let mut harness = start_unit_over_ble(&ble);

    harness.plug_usb(&usb).await;
    let plugged = harness.next_update().await;
    harness.barrier().await;

    assert_eq!(plugged.transport, Transport::Usb);
    assert_eq!(plugged.events_transport, EventsTransport::Wired);
    assert!(plugged.events_connected);
    assert!(plugged.control);
    assert!(
        harness.messages.try_recv().is_err(),
        "plugging in only updates the listed device"
    );
    assert!(
        usb.receives(|request| matches!(
            request,
            Request::StreamUpdate(update) if update.action == StreamAction::Enable
        ))
        .await,
        "streams are subscribed on the new link"
    );
}

#[tokio::test]
async fn reports_from_both_links_are_forwarded_while_usb_carries_the_events() {
    let mut ble = FakeLink::new();
    let usb = FakeLink::new();
    let mut harness = start_unit_over_ble(&ble);
    harness.plug_usb(&usb).await;
    harness.next_update().await;

    // The firmware moves to BLE the moment the cable goes, before the USB scan notices.
    ble.report_impact(1).await;
    harness.expect_impact(1).await;
    usb.report_impact(2).await;
    harness.expect_impact(2).await;

    assert!(
        !ble.stream_actions().into_iter().any(stops_a_stream),
        "the standby link's subscriptions are the unit's, and must stay"
    );
}

/// The tracker may be out of the dongle's reach while its cable is in.
#[tokio::test(start_paused = true)]
async fn a_bluetooth_link_that_does_not_answer_never_holds_up_the_cable() {
    let simulator = odyssey_sim::Simulator::new();
    let usb = FakeLink::new();
    let mut ble = FakeLink::spawn(
        FakeUnit {
            loses_streams: true,
            ..FakeUnit::default()
        },
        hello(ALL_CAPABILITIES, IDENTITY),
    );
    let mut harness = start_handler();
    harness.plug_usb(&usb).await;
    harness.barrier().await;

    let started = tokio::time::Instant::now();
    add_through_dongle(&harness, &ble.device, &simulator, &Owner::default()).await;
    usb.report_impact(1).await;
    harness.expect_impact(1).await;
    assert_eq!(started.elapsed(), Duration::ZERO, "when the link comes up");

    // Long enough for the hub to give up on the link and ask it again.
    let mut asked = 0;
    for timestamp in 2..1000 {
        tokio::time::sleep(Duration::from_millis(100)).await;
        asked += ble.stream_actions().len();
        let sent = tokio::time::Instant::now();
        usb.report_impact(timestamp).await;
        harness.expect_impact(timestamp).await;
        assert_eq!(sent.elapsed(), Duration::ZERO, "report {timestamp}");
    }
    assert!(asked > 4, "asked {asked} times");
}

#[tokio::test]
async fn pulling_usb_keeps_the_device_listed_with_events_over_ble() {
    let mut ble = FakeLink::new();
    let mut usb = FakeLink::new();
    let mut harness = start_unit_over_ble(&ble);
    harness.plug_usb(&usb).await;
    harness.next_update().await;

    harness.send(DeviceTaskMessage::RemoveCable).await;
    let unplugged = harness.next_update().await;

    assert_eq!(unplugged.transport, Transport::UsbMux);
    assert_eq!(unplugged.events_transport, EventsTransport::Bluetooth);
    assert!(unplugged.events_connected);
    assert!(!unplugged.control);
    ble.report_impact(3).await;
    harness.expect_impact(3).await;
    assert!(!ble.stream_actions().into_iter().any(stops_a_stream));
    assert!(
        !usb.stream_actions().into_iter().any(stops_a_stream),
        "a stop sent down the dropped link would reach the shared subscriptions"
    );
    harness.barrier().await;
}

/// The cable goes to another computer. It only charges the tracker at first, and then an app there
/// takes the reports, and stops them before the cable is pulled.
#[tokio::test]
async fn a_cable_to_another_computer_takes_the_reports_only_while_an_app_there_wants_them() {
    use odyssey_sim::{Command, DONGLE_UUID, UNIT_UUID};
    use tokio_stream::StreamExt as _;

    let simulator = odyssey_sim::Simulator::new();
    let handle = simulator.handle();
    let plug = |plugged| handle.execute(Command::UnitUsb { plugged });
    handle
        .execute(Command::DongleUsb { plugged: true })
        .await
        .unwrap();
    handle
        .execute(Command::Pair { timeout_ms: 1000 })
        .await
        .unwrap();
    let dongle = simulator
        .connect_dongle(DONGLE_UUID)
        .await
        .and_then(odyssey_usb::device::Session::into_device)
        .unwrap();
    let ble = VmDevice::open_via_mux(dongle, odyssey_protocol::control::ble_address(UNIT_UUID))
        .await
        .and_then(odyssey_usb::device::Session::into_device)
        .unwrap();
    let mut harness = start_handler_with_links(over_dongle(ble));
    harness.barrier().await;
    // The tracker suppresses an impact that follows the last one too soon.
    let advance = Command::Advance { millis: 500 };

    plug(true).await.unwrap();
    handle.execute(Command::Shot).await.unwrap();
    harness.expect_any_impact().await;
    let usb = simulator
        .connect_unit_usb(UNIT_UUID)
        .await
        .and_then(odyssey_usb::device::Session::into_device)
        .unwrap();
    let mut impacts = usb.stream_impact().await.unwrap();
    // The answer to a request says that the tracker has the ones before it, too.
    usb.read_uuid().await.unwrap();
    handle.execute(advance.clone()).await.unwrap();
    handle.execute(Command::Shot).await.unwrap();
    let impact = tokio::time::timeout(WAIT, impacts.next()).await.unwrap();
    assert!(impact.is_some());
    usb.clear_all_streams().await.unwrap();
    handle.execute(advance).await.unwrap();
    plug(false).await.unwrap();
    harness.events = harness.events.resubscribe();

    handle.execute(Command::Shot).await.unwrap();
    harness.expect_any_impact().await;
}

/// The unit can still be plugged in, so no scan says that it is gone.
#[tokio::test]
async fn a_unit_whose_usb_link_fails_leaves_the_list() {
    let usb = FakeLink::new();
    let mut harness = start_handler_with_links(over_cable(usb.device.clone()));
    harness.barrier().await;

    usb.fail();
    assert!(matches!(
        harness.next_message().await,
        Message::Disconnect(_)
    ));
    harness.task.await.expect("the handler ends");
}

#[tokio::test]
async fn a_unit_whose_usb_link_fails_goes_on_over_bluetooth() {
    for radio_control in [false, true] {
        let ble = FakeLink::new();
        let usb = FakeLink::new();
        let links = over_radio(ble.device.clone(), &Owner::default(), radio_control);
        let mut harness = start_handler_with_links(links);
        harness.plug_usb(&usb).await;
        assert_eq!(harness.next_update().await.transport, Transport::Usb);
        assert!(harness.cable_in_use.load(Ordering::Relaxed));

        usb.fail();
        let on_bluetooth = harness.next_update().await;
        assert_eq!(on_bluetooth.transport, Transport::UsbMux);
        assert_eq!(on_bluetooth.control, radio_control);
        assert!(on_bluetooth.events_connected);
        assert!(
            !harness.cable_in_use.load(Ordering::Relaxed),
            "the next scan may probe it"
        );

        // The cable is pulled later, and the scan says so.
        harness.send(DeviceTaskMessage::RemoveCable).await;
        let usb = FakeLink::new();
        harness.plug_usb(&usb).await;
        harness.send(DeviceTaskMessage::RemoveCable).await;
        harness.barrier().await;
        let mut last = None;
        while let Ok(Message::UpdateDevice(device)) = harness.messages.try_recv() {
            last = Some(device);
        }
        let last = last.expect("the cable came and went");
        assert_eq!((last.control, last.events_connected), (radio_control, true));
        ble.report_impact(7).await;
        harness.expect_impact(7).await;
    }
}

/// The scan queues both and marks the new cable at once, so the handler gets to the removal last.
/// Without the mark, every scan tries to open a unit that is in use.
#[tokio::test]
async fn a_quick_replug_keeps_the_new_cable_marked_as_in_use() {
    let ble = FakeLink::new();
    let (first, second) = (FakeLink::new(), FakeLink::new());
    let mut harness = start_unit_over_ble(&ble);
    harness.plug_usb(&first).await;
    assert_eq!(harness.next_update().await.transport, Transport::Usb);

    harness.send(DeviceTaskMessage::RemoveCable).await;
    harness.cable_in_use.store(true, Ordering::Relaxed);
    harness.plug_usb(&second).await;
    assert_eq!(harness.next_update().await.transport, Transport::UsbMux);
    assert_eq!(harness.next_update().await.transport, Transport::Usb);
    assert!(harness.cable_in_use.load(Ordering::Relaxed));
}

/// The computer's own Bluetooth carries control too, unlike a dongle.
#[tokio::test]
async fn pulling_usb_gives_control_back_to_the_bluetooth_link() {
    let simulator = odyssey_sim::Simulator::new();
    for moves_to_a_dongle in [false, true] {
        let mut ble = FakeLink::new();
        let (usb, dongle) = (FakeLink::new(), FakeLink::new());
        let owner = Owner::default();
        let mut harness = start_handler_with_links(over_radio(ble.device.clone(), &owner, true));
        harness.plug_usb(&usb).await;
        if moves_to_a_dongle {
            harness.send(DeviceTaskMessage::RemoveRadio(owner)).await;
            add_through_dongle(&harness, &dongle.device, &simulator, &Owner::default()).await;
        }
        harness.barrier().await;
        while harness.messages.try_recv().is_ok() {}

        harness.send(DeviceTaskMessage::RemoveCable).await;
        let unplugged = harness.next_update().await;
        assert_eq!(unplugged.transport, Transport::UsbMux);
        assert_eq!(unplugged.control, !moves_to_a_dongle);
        let (reply, answer) = oneshot::channel();
        harness
            .send(DeviceTaskMessage::CancelPairing { reply })
            .await;
        let answer = answer.await.unwrap();
        assert_eq!(answer.is_ok(), !moves_to_a_dongle);
        if !moves_to_a_dongle {
            assert!(ble.receives(|r| matches!(r, Request::CancelPairing)).await);
        }
    }
}

#[tokio::test]
async fn a_request_that_fails_over_a_pulled_cable_goes_over_ble() {
    let mut ble = FakeLink::new();
    let mut harness = start_unit_over_ble(&ble);
    harness
        .send(DeviceTaskMessage::AddCable {
            device: FakeLink::unplugged(),
            dfu: false,
        })
        .await;
    harness.next_update().await;
    ble.stream_actions();

    let (reply, answer) = oneshot::channel();
    harness
        .send(DeviceTaskMessage::WriteConfig {
            kind: 0,
            value: 42,
            reply,
        })
        .await;

    assert_eq!(answer.await.unwrap(), Ok(()));
    assert!(
        ble.receives(|request| matches!(request, Request::WriteConfig(_)))
            .await
    );
}

/// Over Bluetooth a tracker goes by an address that isn't always its UUID.
#[tokio::test]
async fn a_name_given_over_the_cable_is_known_when_the_tracker_comes_back_over_bluetooth() {
    let address = odyssey_protocol::control::ble_address(UUID);
    assert_ne!(address, UUID);
    let usb = FakeLink::new();
    let harness = start_handler_with_links(over_cable(usb.device.clone()));
    harness
        .ask(|reply| DeviceTaskMessage::SetDeviceName {
            name: "Left".to_owned(),
            reply,
        })
        .await
        .expect("the tracker takes the name");
    // Older firmware advertises with the UUID.
    for address in [address, UUID] {
        assert_eq!(
            harness.context.remembered_name(address).await,
            Device::name_bytes("Left")
        );
    }
}

/// Writing flash is slow, whichever link the request takes.
#[tokio::test(start_paused = true)]
async fn a_tracker_gets_the_same_time_to_save_over_either_link() {
    for plugged_in in [true, false] {
        let unit = FakeUnit {
            saves_in: CALL_TIMEOUT + Duration::from_secs(1),
            ..FakeUnit::default()
        };
        let link = FakeLink::spawn(unit, hello(ALL_CAPABILITIES, IDENTITY));
        let links = if plugged_in {
            over_cable(link.device.clone())
        } else {
            over_dongle(link.device.clone())
        };
        let harness = start_handler_with_links(links);
        let (reply, saved) = oneshot::channel();
        harness
            .send(DeviceTaskMessage::FlashSettings { reply })
            .await;
        saved
            .await
            .expect("handler replies")
            .unwrap_or_else(|error| panic!("plugged in {plugged_in}: {error}"));
    }
}
