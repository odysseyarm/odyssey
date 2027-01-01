use futures::FutureExt as _;
use odyssey_hub_common::accessory::{AccessoryInfo, AccessoryRadio, AccessoryType};

use super::*;
use crate::accessory_store::AccessoryEditError;

/// A hub without devices, settings and tasks.
pub(crate) fn hub() -> HubService {
    HubService {
        device_list: DeviceList::default(),
        event_sender: broadcast::channel(1).0,
        marker_demand: MarkerDemand::default(),
        app_use: AppUse::default(),
        device_list_change_sender: watch::Sender::default(),
        screen_calibrations: ScreenCalibrations::default(),
        screen_groups: ScreenGroupStore::default(),
        shot_lookbacks: ShotLookbacks::default(),
        accessories: AccessoryStore::default(),
        accessory_connections: watch::Sender::default(),
        accessory_radios: AccessoryRadios::new().0,
        dongle_list: DongleList::default(),
        dongle_list_change_sender: watch::Sender::default(),
        app_message_sender: mpsc::unbounded_channel().0,
    }
}

#[test]
fn a_subscriber_gets_the_current_state_and_then_the_newest() {
    let state = watch::Sender::new(1);
    let mut shown = updates(state.subscribe(), |value| value * 10);
    let mut next = || shown.next().now_or_never();
    state.send_replace(2);
    assert_eq!(
        next(),
        Some(Some(20)),
        "a change before the first one counts"
    );
    assert_eq!(next(), None);
    state.send_replace(3);
    state.send_replace(4);
    drop(state);
    assert_eq!(next(), Some(Some(40)));
    assert_eq!(next(), Some(None), "the hub is gone");
}

#[test]
fn an_accessory_is_connected_only_as_it_is_saved() {
    let magazine = AccessoryInfo::with_defaults("magazine", AccessoryType::DryFireMag);
    let renamed = AccessoryInfo {
        name: "renamed".to_owned(),
        ..magazine.clone()
    };
    let another_type = AccessoryInfo::with_defaults("magazine", AccessoryType::MantisX);
    let another_radio = AccessoryInfo {
        radio: AccessoryRadio::Dongle { id: "A".to_owned() },
        ..magazine.clone()
    };
    let used = |connected| AccessoryMap::from([([1; 6], (magazine.clone(), connected))]);
    for (saved, connections, connected) in [
        (&magazine, used(true), true),
        (&magazine, used(false), false),
        (&magazine, AccessoryMap::new(), false),
        (&renamed, used(true), true),
        (&another_type, used(true), false),
        (&another_radio, used(true), false),
    ] {
        let map = accessory_map(&[([1; 6], saved.clone())].into(), &connections);
        let expected = AccessoryMap::from([([1; 6], (saved.clone(), connected))]);
        assert_eq!(map, expected);
    }
    // One that is still pairing isn't saved yet.
    assert_eq!(
        accessory_map(&AccessoryInfoMap::new(), &used(true)),
        AccessoryMap::new()
    );
}

/// The accessory manager can see a connection come up while a change to the settings goes out.
#[tokio::test]
async fn subscribers_end_on_the_newest_accessory_map() {
    let hub = hub();
    let mut info = AccessoryInfo::with_defaults("magazine", AccessoryType::DryFireMag);
    let added = info.clone();
    let add = |accessories: &mut AccessoryInfoMap| {
        accessories.insert([1; 6], added);
        Ok(())
    };
    let mut maps = hub.subscribe_accessory_map();
    let mut sent = || {
        maps.next()
            .now_or_never()
            .map(|map| map.expect("the hub runs"))
    };
    assert_eq!(sent(), Some(AccessoryMap::new()));

    hub.accessories.edit(add).await.unwrap();
    assert_eq!(sent(), Some([([1; 6], (info.clone(), false))].into()));

    let device = AccessoryAssignment::Device([1, 2, 3, 4, 5, 6]);
    hub.assign_accessory([1; 6], Some(device)).await.unwrap();
    // The manager doesn't know the new device yet.
    hub.accessory_connections
        .send_replace([([1; 6], (info.clone(), true))].into());
    info.assign(Some(device)).unwrap();
    assert_eq!(sent(), Some([([1; 6], (info.clone(), true))].into()));
    hub.accessory_connections
        .send_replace([([1; 6], (info.clone(), true))].into());
    assert_eq!(sent(), None, "nothing changed for a client");
    let disconnected = AccessoryMap::from([([1; 6], (info, false))]);
    hub.accessory_connections.send_replace(disconnected.clone());
    assert_eq!(sent(), Some(disconnected));

    hub.forget_accessory([1; 6]).await.unwrap();
    assert_eq!(sent(), Some(AccessoryMap::new()));
    let missing = hub.forget_accessory([1; 6]).await;
    assert!(matches!(
        missing,
        Err(HubError::Accessory(AccessoryEditError::NotFound))
    ));
}

/// A tracker's task can be seconds behind with its messages. A lookback sent through them would
/// then replace the one that was set after it.
#[tokio::test]
async fn a_shot_lookback_never_waits_for_the_trackers_task() {
    let hub = hub();
    let tracker = crate::device_list::tests::device(1);
    let device = hub.device(tracker.uuid);
    let (commands, mut tracker_task) = mpsc::channel(4);
    hub.device_list.serve(tracker, commands);
    device.set_shot_lookback(10);
    device.set_shot_lookback(20);
    assert_eq!(device.shot_lookback().await, 20);
    assert!(tracker_task.try_recv().is_err(), "nothing can set 10 again");
}

#[tokio::test]
async fn only_the_markers_of_a_screen_that_the_hub_tracks_can_be_lit() {
    let hub = hub();
    let past_the_last = ScreenId::new(odyssey_common::MAX_SCREEN_ID + 1);
    let refused = [
        hub.hold_markers(past_the_last).map(drop),
        hub.subscribe_events_for_screen(past_the_last).map(drop),
    ];
    for refused in refused {
        assert!(matches!(refused, Err(HubError::OutOfRange(_))));
    }
    assert_eq!(*hub.marker_demand.subscribe().borrow(), [0; 6]);

    let hold = hub.hold_markers(ScreenId::new(1)).unwrap();
    assert_eq!(*hub.marker_demand.subscribe().borrow(), [0, 1, 0, 0, 0, 0]);
    drop(hold);
    assert_eq!(*hub.marker_demand.subscribe().borrow(), [0; 6]);
}
