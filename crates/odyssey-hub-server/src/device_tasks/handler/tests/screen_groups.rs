//! Switching between named screen groups, and what happens to a tracker when its group changes.

use odyssey_common::{MarkerPower, ScreenCalibration};
use odyssey_hub_common::config::{
    ExposureMode, ScreenExposurePreset, SharedExposure, TrackerGroups,
};
use odyssey_hub_server_interface::{self as wire, ScreenGroupsReply};
use tokio::sync::watch;

use super::super::GroupChoice;
use super::{
    ALL_CAPABILITIES, DeviceTaskMessage, FakeLink, FakeUnit, Harness, IDENTITY, Request,
    ScreenGroupStore, WAIT, device, hello, oneshot, start_handler_with_screens,
};
use crate::screen_group_store::screen_powers;

const BRIGHT: ScreenExposurePreset = ScreenExposurePreset {
    exposure_us: 2_000,
    gain: 2,
};
const DARK: ScreenExposurePreset = ScreenExposurePreset {
    exposure_us: 6_000,
    gain: 5,
};

fn screen(marker_power: MarkerPower) -> ScreenCalibration<f32> {
    ScreenCalibration {
        rotation: nalgebra::UnitQuaternion::identity(),
        homography: nalgebra::Matrix3::identity(),
        object_points: [nalgebra::Point3::origin(); odyssey_common::MARKER_PATTERN_LEN],
        marker_power,
        surface: None,
    }
}

struct Room {
    harness: Harness,
    link: FakeLink,
    store: ScreenGroupStore,
    groups: watch::Receiver<ScreenGroupsReply>,
}

impl Room {
    /// Screens 0 and 1 have low-power markers and screen 2 has high-power ones. Nothing is saved
    /// yet, so Odyssey sorts them into Low power (group 1) and High power (group 2).
    async fn open(presets: bool) -> Self {
        let link = FakeLink::spawn(
            FakeUnit {
                presets,
                ..FakeUnit::default()
            },
            hello(ALL_CAPABILITIES, IDENTITY),
        );
        let screens = [
            (0, screen(MarkerPower::Low)),
            (1, screen(MarkerPower::Low)),
            (2, screen(MarkerPower::High)),
        ];
        let store = ScreenGroupStore::default();
        let mut connected = device(false);
        connected.events_connected = true;
        let harness = start_handler_with_screens(
            connected,
            None,
            None,
            Some(link.device.clone()),
            screens.into_iter().collect(),
            store.clone(),
        );
        let (reply, answer) = oneshot::channel();
        harness
            .send(DeviceTaskMessage::SubscribeScreenGroups(reply))
            .await;
        let groups = tokio::time::timeout(WAIT, answer)
            .await
            .expect("handler answers")
            .expect("handler replies")
            .expect("groups are available");
        Self {
            harness,
            link,
            store,
            groups,
        }
    }

    async fn activate(
        &self,
        choice: GroupChoice,
        preset: Option<ScreenExposurePreset>,
    ) -> Result<(), String> {
        let (reply, answer) = oneshot::channel();
        self.harness
            .send(DeviceTaskMessage::ActivateScreenGroup {
                choice,
                preset,
                reply,
            })
            .await;
        tokio::time::timeout(WAIT, answer)
            .await
            .expect("handler answers")
            .expect("handler replies")
    }

    async fn take_exposure_from(&self, mode: ExposureMode) -> Result<(), String> {
        self.ask(|reply| DeviceTaskMessage::SetExposureMode { mode, reply })
            .await
    }

    async fn ask<T>(
        &self,
        message: impl FnOnce(oneshot::Sender<Result<T, String>>) -> DeviceTaskMessage,
    ) -> Result<T, String> {
        let (reply, answer) = oneshot::channel();
        self.harness.send(message(reply)).await;
        tokio::time::timeout(WAIT, answer)
            .await
            .expect("handler answers")
            .expect("handler replies")
    }

    /// What the tracker's settings show in this exposure or gain register.
    async fn configured(&self, address: u8) -> u8 {
        self.ask(|reply| DeviceTaskMessage::ReadRegister {
            port: 1,
            bank: 0xff,
            address,
            reply,
        })
        .await
        .expect("the register is readable")
    }

    async fn write_register(&self, address: u8, data: u8) -> Result<(), String> {
        self.ask(|reply| DeviceTaskMessage::WriteRegister {
            port: 0,
            bank: 0,
            address,
            data,
            reply,
        })
        .await
    }

    async fn flash(&self) -> Result<(), String> {
        self.ask(|reply| DeviceTaskMessage::FlashSettings { reply })
            .await
    }

    fn add_group(&self, name: &str, screens: &[u8]) -> u32 {
        let calibrated = screen_powers(&self.harness.context.screen_calibrations.load());
        self.store
            .edit(|groups| groups.save_group(None, name, MarkerPower::Low, screens, &calibrated))
            .expect("the group is valid")
    }

    fn share(&self, id: u32, exposure: ScreenExposurePreset) -> SharedExposure {
        let calibrated = screen_powers(&self.harness.context.screen_calibrations.load());
        self.store
            .edit(|groups| groups.share_exposure(id, exposure, &calibrated, |_uuid| false))
            .expect("the group exists")
    }

    fn unshare(&self, before: &SharedExposure) {
        let calibrated = screen_powers(&self.harness.context.screen_calibrations.load());
        self.store
            .edit(|groups| groups.unshare_exposure(before, &calibrated, |_uuid| false))
            .expect("the group exists");
    }

    fn remove_group(&self, id: u32) {
        let calibrated = screen_powers(&self.harness.context.screen_calibrations.load());
        self.store
            .remove(id, &calibrated)
            .expect("another group is left");
    }

    fn undo_remove_group(&self, id: u32) {
        let calibrated = screen_powers(&self.harness.context.screen_calibrations.load());
        self.store
            .undo_remove(id, &calibrated)
            .expect("it was removed last");
    }

    /// Waits until the published groups match.
    async fn sees(&mut self, matches: impl FnMut(&ScreenGroupsReply) -> bool) -> ScreenGroupsReply {
        tokio::time::timeout(WAIT, self.groups.wait_for(matches))
            .await
            .expect("the groups change in time")
            .expect("handler is running")
            .clone()
    }

    /// The exposure and gain sent to the tracker since the last call.
    fn exposures(&mut self) -> Vec<(u8, u8)> {
        self.link
            .requests()
            .into_iter()
            .filter_map(|request| match request {
                Request::SetTrackingExposure(set) => Some((set.exposure, set.gain)),
                _ => None,
            })
            .collect()
    }
}

#[tokio::test]
async fn two_groups_with_the_same_markers_keep_their_own_exposure() {
    let mut room = Room::open(true).await;
    let evening = room.add_group("Evening", &[0, 1]);

    room.activate(GroupChoice::Id(1), Some(BRIGHT))
        .await
        .unwrap();
    room.activate(GroupChoice::Id(evening), Some(DARK))
        .await
        .unwrap();
    room.activate(GroupChoice::Id(1), None).await.unwrap();

    assert_eq!(room.exposures(), [(20, 2), (60, 5), (20, 2)]);
    let reply = room.sees(|reply| reply.active_group == Some(1)).await;
    let names: Vec<_> = reply.groups.iter().map(|group| &*group.name).collect();
    assert_eq!(names, ["Low power", "High power", "Evening"]);
}

#[tokio::test]
async fn removing_the_group_in_use_moves_the_tracker_to_another_one() {
    let mut room = Room::open(true).await;
    room.activate(GroupChoice::Id(1), Some(BRIGHT))
        .await
        .unwrap();
    let evening = room.add_group("Evening", &[1]);
    room.activate(GroupChoice::Id(evening), Some(DARK))
        .await
        .unwrap();
    room.exposures();

    room.remove_group(evening);

    let reply = room.sees(|reply| reply.active_group == Some(1)).await;
    assert_eq!(reply.apply_error, None);
    assert!(reply.groups.iter().all(|group| group.id != evening));
    room.harness.barrier().await;
    assert_eq!(room.exposures(), [(20, 2)]);

    room.undo_remove_group(evening);

    room.sees(|reply| reply.active_group == Some(evening)).await;
    room.harness.barrier().await;
    assert_eq!(room.exposures(), [(60, 5)]);
}

#[tokio::test]
async fn a_tracker_without_presets_switches_screens_but_not_exposure() {
    let mut room = Room::open(false).await;

    room.activate(GroupChoice::Id(2), None).await.unwrap();

    let reply = room.sees(|reply| reply.active_group == Some(2)).await;
    assert!(!reply.presets_supported);
    room.activate(GroupChoice::Id(2), Some(DARK))
        .await
        .expect_err("this tracker can't take a group's exposure");
    assert_eq!(room.exposures(), []);
}

/// A tracker that never saved a group still shows and keeps the choice.
#[tokio::test]
async fn a_new_tracker_keeps_where_its_exposure_comes_from() {
    let mut room = Room::open(true).await;
    let shown = |mode: wire::ExposureMode| {
        move |reply: &ScreenGroupsReply| reply.exposure_mode == i32::from(mode)
    };

    let reply = room.sees(shown(wire::ExposureMode::Group)).await;
    assert!(reply.presets_supported, "a new tracker follows its group");
    room.take_exposure_from(ExposureMode::Group).await.unwrap();
    assert!(room.store.current().tracker(super::UUID).is_none());
    for (mode, wire) in [
        (ExposureMode::Auto, wire::ExposureMode::Auto),
        (ExposureMode::Fixed, wire::ExposureMode::Fixed),
    ] {
        room.take_exposure_from(mode).await.unwrap();
        room.sees(shown(wire)).await;
        let saved = room.store.current();
        assert_eq!(saved.tracker(super::UUID).unwrap().exposure, mode);
    }
    assert_eq!(room.exposures(), []);

    // The group has no exposure, so the tracker keeps its own until there is one.
    room.take_exposure_from(ExposureMode::Group).await.unwrap();
    let reply = room.sees(shown(wire::ExposureMode::Group)).await;
    assert_eq!(room.exposures(), []);
    assert!(reply.groups.iter().all(|group| group.preset.is_none()));
}

/// Auto exposure can be on in a tracker that was set up on another computer.
#[tokio::test]
async fn a_new_tracker_starts_without_auto_exposure() {
    let mut room = Room::open(true).await;
    assert!(
        room.link
            .requests()
            .iter()
            .any(|request| matches!(request, Request::SetAutoExposure(false)))
    );
}

/// What a group shares reaches a tracker that never saved anything, and its own values stay safe.
#[tokio::test]
async fn a_tracker_uses_what_its_group_shares() {
    let mut room = Room::open(true).await;
    room.share(1, DARK);
    room.take_exposure_from(ExposureMode::Group).await.unwrap();
    assert_eq!(room.exposures(), [(60, 5)]);
    let own = |room: &Room| {
        let saved = room.store.current();
        let tracker = saved.tracker(super::UUID).unwrap().clone();
        (tracker.own, tracker.preset(1))
    };
    let factory = ScreenExposurePreset {
        exposure_us: 100,
        gain: 5,
    };
    assert_eq!(own(&room), (Some(factory), None));

    // Its own value for the group sets it apart until the next time someone shares one.
    room.activate(GroupChoice::Id(1), Some(BRIGHT))
        .await
        .unwrap();
    assert_eq!(own(&room), (Some(factory), Some(BRIGHT)));
    room.exposures();
    room.share(1, DARK);
    room.take_exposure_from(ExposureMode::Group).await.unwrap();
    assert_eq!(room.exposures(), [(60, 5)]);
    assert_eq!(own(&room), (Some(factory), None));
}

/// Undoing a shared exposure gives a tracker on its group's the exposure it had before.
#[tokio::test]
async fn undoing_a_shared_exposure_gives_a_tracker_its_own_back() {
    let mut room = Room::open(true).await;
    let before = room.share(1, DARK);
    room.take_exposure_from(ExposureMode::Group).await.unwrap();
    assert_eq!(room.exposures(), [(60, 5)]);

    room.unshare(&before);
    room.take_exposure_from(ExposureMode::Group).await.unwrap();

    // The group has no exposure again, and the fake tracker started at 100 µs and gain 5.
    assert_eq!(room.exposures(), [(1, 5)]);
    let reply = room
        .sees(|reply| reply.groups.iter().all(|group| group.preset.is_none()))
        .await;
    assert_eq!(
        reply.exposure_mode,
        i32::from(wire::ExposureMode::Group),
        "it still follows its group"
    );
    let saved = room.store.current();
    let tracker = saved.tracker(super::UUID).unwrap();
    assert_eq!((tracker.exposure, tracker.own), (ExposureMode::Group, None));
}

/// A tracker in another group stays there and takes that group's exposure.
#[tokio::test]
async fn sharing_an_exposure_leaves_trackers_in_their_group() {
    let mut room = Room::open(true).await;
    room.activate(GroupChoice::Id(2), Some(BRIGHT))
        .await
        .unwrap();
    room.take_exposure_from(ExposureMode::Auto).await.unwrap();
    room.exposures();

    room.share(1, DARK);
    room.take_exposure_from(ExposureMode::Group).await.unwrap();

    let reply = room
        .sees(|reply| reply.exposure_mode == i32::from(wire::ExposureMode::Group))
        .await;
    assert_eq!(reply.active_group, Some(2));
    assert_eq!(room.exposures(), [(20, 2)]);
}

/// Older firmware can't apply a group's exposure, so a shared one must not stop its tracking.
#[tokio::test]
async fn a_shared_exposure_leaves_older_firmware_alone() {
    let mut room = Room::open(false).await;
    room.share(1, DARK);
    room.take_exposure_from(ExposureMode::Auto).await.unwrap();
    room.take_exposure_from(ExposureMode::Group).await.unwrap();
    let reply = room
        .sees(|reply| reply.exposure_mode == i32::from(wire::ExposureMode::Group))
        .await;
    assert_eq!(reply.active_group, Some(1));
    assert_eq!(reply.apply_error, None);
    assert_eq!(room.exposures(), []);
}

/// The tracker holds one exposure at a time, so its own has to survive a group's.
#[tokio::test]
async fn a_groups_exposure_never_replaces_the_trackers_own_for_good() {
    let mut room = Room::open(true).await;
    room.activate(GroupChoice::Id(1), Some(DARK)).await.unwrap();
    assert_eq!(room.exposures(), [(60, 5)]);

    // The fake tracker started at 100 µs and gain 5, and its settings still say so.
    assert_eq!(room.configured(0x67).await, 0x81);
    room.write_register(0x67, 0x80 | 8).await.unwrap();
    room.write_register(0x68, 3).await.unwrap();
    assert_eq!(room.configured(0x67).await, 0x80 | 8);
    assert_eq!(room.exposures(), [], "the group's exposure stays in use");

    room.flash().await.unwrap();
    assert_eq!(
        room.exposures(),
        [(8, 3), (60, 5)],
        "the tracker saves its own, then goes back to the group's"
    );

    room.take_exposure_from(ExposureMode::Fixed).await.unwrap();
    assert_eq!(room.exposures(), [(8, 3)]);
    let saved = room.store.current();
    assert_eq!(saved.tracker(super::UUID).unwrap().own, None);
}

#[test]
fn a_tracker_that_stayed_on_still_reports_the_groups_exposure() {
    let mut saved = TrackerGroups::new(super::UUID);
    saved.note_own(BRIGHT);
    saved.replaced_by = Some(DARK);
    saved.note_own(DARK);
    assert_eq!(saved.own, Some(BRIGHT));
    let changed_elsewhere = ScreenExposurePreset {
        exposure_us: 900,
        gain: 1,
    };
    saved.note_own(changed_elsewhere);
    assert_eq!(saved.own, Some(changed_elsewhere));
}

#[tokio::test]
async fn a_removed_or_empty_group_is_refused() {
    let room = Room::open(true).await;
    let empty = room.add_group("Empty", &[]);

    room.activate(GroupChoice::Id(empty), None)
        .await
        .expect_err("the group has no screen");
    room.activate(GroupChoice::Id(99), None)
        .await
        .expect_err("the group doesn't exist");
}

#[tokio::test]
async fn an_older_client_still_switches_by_marker_power() {
    let mut room = Room::open(true).await;

    room.activate(GroupChoice::Power(MarkerPower::High), Some(DARK))
        .await
        .unwrap();

    let saved = room.store.current();
    let tracker = saved
        .tracker(super::UUID)
        .expect("the choice is remembered");
    assert_eq!(tracker.active, Some(2));
    assert_eq!(tracker.exposure, ExposureMode::Group);
    room.sees(|reply| reply.active_group == Some(2)).await;
}
