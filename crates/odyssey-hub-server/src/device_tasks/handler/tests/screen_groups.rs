//! Moving a tracker between screens, and what happens to it when its group changes.

use std::sync::Arc;

use odyssey_common::{MarkerPower, ScreenCalibration};
use odyssey_hub_common::config::{
    CalibratedScreens, ExposureMode, ScreenExposurePreset, ScreenGroupError, ScreenGroups,
    TrackerGroups,
};
use odyssey_hub_server_interface::{self as wire, ScreenGroupsReply};
use odyssey_protocol::pag7665::Exposure;
use tokio::sync::watch;

use super::{
    ALL_CAPABILITIES, DeviceTaskMessage, FakeLink, FakeUnit, Harness, IDENTITY, Request,
    ScreenGroupStore, WAIT, WireError, device, hello, oneshot, start_handler_with_screens,
};
use crate::device_tasks::handler::screen_groups::EXPOSURE_RETRY_DELAY;
use crate::device_tasks::transport_selection::TransportSelection;
use crate::look_alikes::calibrated_screens;

/// The screens in these tests look alike, so each has a group of its own.
const FIRST: u32 = 0x1_0000;
const HIGH_POWER: u32 = FIRST + 2;

const BRIGHT: ScreenExposurePreset = ScreenExposurePreset {
    exposure_us: 2_000,
    gain: 2,
};
const DARK: ScreenExposurePreset = ScreenExposurePreset {
    exposure_us: 6_000,
    gain: 5,
};

/// What a fake tracker has at first.
const FACTORY: ScreenExposurePreset = ScreenExposurePreset {
    exposure_us: 100,
    gain: 5,
};

/// A tracker that still has [`DARK`] from the last time it was here.
fn still_dark() -> FakeUnit {
    FakeUnit {
        presets: true,
        kept: Some((
            Exposure::from_micros(DARK.exposure_us).register(),
            DARK.gain,
        )),
        ..FakeUnit::default()
    }
}

/// A tracker that takes `exposure`, but the answer never arrives.
fn losing(exposure: u8) -> FakeUnit {
    FakeUnit {
        presets: true,
        loses: Some(exposure),
        ..FakeUnit::default()
    }
}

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
    /// yet, so the tracker is on screen 0.
    async fn open(presets: bool) -> Self {
        Self::open_with(FakeUnit {
            presets,
            ..FakeUnit::default()
        })
        .await
    }

    async fn open_with(unit: FakeUnit) -> Self {
        Self::open_saved(unit, ScreenGroupStore::default()).await
    }

    /// The tracker connects with what `store` remembers about it.
    async fn open_saved(unit: FakeUnit, store: ScreenGroupStore) -> Self {
        let link = FakeLink::spawn(unit, hello(ALL_CAPABILITIES, IDENTITY));
        let screens = [
            (0, screen(MarkerPower::Low)),
            (1, screen(MarkerPower::Low)),
            (2, screen(MarkerPower::High)),
        ];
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
        let groups = subscribe(&harness).await;
        Self {
            harness,
            link,
            store,
            groups,
        }
    }

    /// Brings the tracker in line with its group the way every marker report does.
    async fn sync(&self) {
        subscribe(&self.harness).await;
    }

    async fn follow(&self) -> Result<(), String> {
        self.ask(|reply| DeviceTaskMessage::FollowScreenGroup { reply })
            .await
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

    /// Changes the exposure the way a calibration does while someone tunes it.
    async fn calibrate_with(&self, preset: ScreenExposurePreset) {
        self.ask(|reply| DeviceTaskMessage::HoldExposure { reply })
            .await
            .expect("held");
        self.ask(|reply| DeviceTaskMessage::SetHeldExposure { preset, reply })
            .await
            .expect("the tracker takes it");
    }

    fn saved(&self) -> TrackerGroups {
        let groups = self.store.current();
        groups.tracker(super::UUID).expect("it was here").clone()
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

    fn edit(
        &self,
        edit: impl FnOnce(&mut ScreenGroups, &CalibratedScreens) -> Result<(), ScreenGroupError>,
    ) {
        let calibrated = calibrated_screens(&self.harness.context.screen_calibrations.load());
        self.store
            .edit(|groups| edit(groups, &calibrated))
            .expect("the group exists");
    }

    fn move_all(&self, id: u32) {
        self.edit(|groups, screens| groups.move_all(id, screens));
    }

    fn set_exposure(&self, id: u32, exposure: ScreenExposurePreset) {
        self.edit(|groups, screens| groups.set_exposure(id, exposure, screens));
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

async fn subscribe(harness: &Harness) -> watch::Receiver<ScreenGroupsReply> {
    let (reply, answer) = oneshot::channel();
    harness
        .send(DeviceTaskMessage::SubscribeScreenGroups(reply))
        .await;
    tokio::time::timeout(WAIT, answer)
        .await
        .expect("handler answers")
        .expect("handler replies")
        .expect("groups are available")
}

#[tokio::test]
async fn two_screens_with_the_same_markers_keep_their_own_exposure() {
    let mut room = Room::open(true).await;
    let second = FIRST + 1;
    room.set_exposure(FIRST, BRIGHT);
    room.set_exposure(second, DARK);

    for group in [FIRST, second, FIRST] {
        room.move_all(group);
        room.follow().await.unwrap();
    }

    assert_eq!(room.exposures(), [(20, 2), (60, 5), (20, 2)]);
    let reply = room.sees(|reply| reply.active_group == Some(FIRST)).await;
    let names: Vec<_> = reply.groups.iter().map(|group| &*group.name).collect();
    assert_eq!(names, ["Screen 1", "Screen 2", "Screen 3"]);
}

/// The tracker goes with its screen when that joins another one, and can then aim at both.
#[tokio::test]
async fn a_tracker_goes_with_its_screen() {
    let mut room = Room::open(true).await;
    let second = FIRST + 1;
    room.set_exposure(FIRST, BRIGHT);
    room.set_exposure(second, DARK);
    room.move_all(second);
    room.follow().await.unwrap();
    room.exposures();

    // Its markers are elsewhere now, but the exposures still keep the screens apart.
    let mut screens = room.harness.context.screen_calibrations.load().to_vec();
    screens[1].1.object_points[0].x = 1.0;
    let screens = Arc::new(screens.into_iter().collect());
    room.harness.context.screen_calibrations.store(screens);
    room.follow().await.unwrap();
    assert_eq!(room.exposures(), []);

    room.set_exposure(second, BRIGHT);
    let reply = room.sees(|reply| reply.active_group == Some(FIRST)).await;
    assert_eq!(reply.apply_error, None);
    assert_eq!(reply.groups[0].screen_ids, [0, 1]);
    room.harness.barrier().await;
    assert_eq!(room.exposures(), [(20, 2)]);
}

/// A tracker with screens that someone chose follows only those, with the exposure of their group.
#[tokio::test]
async fn a_tracker_uses_only_the_screens_someone_chose() {
    let mut room = Room::open(true).await;
    let mut screens = room.harness.context.screen_calibrations.load().to_vec();
    screens[1].1.object_points[0].x = 1.0;
    let screens = Arc::new(screens.into_iter().collect());
    room.harness.context.screen_calibrations.store(screens);
    room.set_exposure(FIRST, BRIGHT);
    room.set_exposure(HIGH_POWER, DARK);
    room.follow().await.unwrap();
    assert_eq!(room.exposures(), [(20, 2)]);

    for (chosen, uses, sent) in [
        (&[1][..], &[1][..], &[][..]),
        (&[2], &[2], &[(60, 5)]),
        // It stays near the screens it had.
        (&[], &[2], &[]),
        (&[0, 1], &[0, 1], &[(20, 2)]),
    ] {
        room.edit(|groups, screens| groups.choose_screens(&[super::UUID], chosen, screens));
        room.follow().await.unwrap();
        let chosen: Vec<u32> = chosen.iter().copied().map(u32::from).collect();
        let reply = room.sees(|reply| reply.chosen_screens == chosen).await;
        let group = reply
            .groups
            .iter()
            .find(|group| Some(group.id) == reply.active_group)
            .expect("the tracker has screens");
        assert_eq!(group.screen_ids, uses);
        assert_eq!(room.exposures(), sent);
    }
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
    let known = room.store.current().tracker(super::UUID).cloned();
    assert_eq!(known, Some(TrackerGroups::new(super::UUID)));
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

/// A group's exposure reaches a tracker that never saved anything, and its own values stay safe.
#[tokio::test]
async fn a_tracker_follows_its_groups_exposure() {
    let mut room = Room::open(true).await;
    room.set_exposure(FIRST, DARK);
    room.follow().await.unwrap();
    room.set_exposure(FIRST, BRIGHT);
    room.follow().await.unwrap();
    assert_eq!(room.exposures(), [(60, 5), (20, 2)]);
    assert_eq!(room.saved().own, Some(FACTORY));

    // High power has no exposure, so the tracker goes back to its own.
    room.move_all(HIGH_POWER);
    room.follow().await.unwrap();
    assert_eq!(room.exposures(), [(1, 5)]);
    let reply = room
        .sees(|reply| reply.active_group == Some(HIGH_POWER))
        .await;
    assert_eq!(reply.apply_error, None);
}

/// Older firmware can't apply a group's exposure, so having one must not stop its tracking.
#[tokio::test]
async fn a_groups_exposure_leaves_older_firmware_alone() {
    let mut room = Room::open(false).await;
    room.set_exposure(FIRST, DARK);
    room.follow().await.unwrap();
    room.move_all(HIGH_POWER);
    let reply = room
        .sees(|reply| reply.active_group == Some(HIGH_POWER))
        .await;
    assert!(!reply.presets_supported);
    assert_eq!(reply.apply_error, None);
    assert_eq!(room.exposures(), []);
}

/// The tracker holds one exposure at a time, so its own has to survive a group's.
#[tokio::test]
async fn a_groups_exposure_never_replaces_the_trackers_own_for_good() {
    let mut room = Room::open(true).await;
    room.set_exposure(FIRST, DARK);
    room.follow().await.unwrap();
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
    room.write_register(0x68, 2).await.unwrap();
    let own = room.store.current().tracker(super::UUID).unwrap().own;
    let edited = ScreenExposurePreset {
        exposure_us: 800,
        gain: 2,
    };
    assert_eq!(own, Some(edited), "kept for the next time it connects");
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

/// A tracker keeps its own exposure wherever it goes, and stays when another one moves.
#[tokio::test]
async fn a_tracker_with_its_own_choices_keeps_them() {
    let mut room = Room::open(true).await;
    room.set_exposure(FIRST, BRIGHT);
    room.follow().await.unwrap();
    assert_eq!(room.exposures(), [(20, 2)]);

    room.edit(|groups, screens| groups.move_trackers(&[[9; 6]], HIGH_POWER, screens));
    room.follow().await.unwrap();
    room.sees(|reply| reply.active_group == Some(FIRST)).await;

    room.ask(|reply| DeviceTaskMessage::SetOwnExposure {
        preset: DARK,
        reply,
    })
    .await
    .unwrap();
    assert_eq!(room.exposures(), [(60, 5)]);
    room.set_exposure(FIRST + 1, BRIGHT);
    room.move_all(FIRST + 1);
    room.follow().await.unwrap();
    room.sees(|reply| reply.active_group == Some(FIRST + 1))
        .await;
    assert_eq!(room.exposures(), []);
    let saved = room.store.current();
    let tracker = saved.tracker(super::UUID).unwrap();
    assert_eq!(
        (tracker.exposure, tracker.own),
        (ExposureMode::Fixed, Some(DARK))
    );
}

/// Every try stops the tracker's reports for a moment.
#[tokio::test]
async fn an_exposure_the_tracker_refuses_is_not_sent_again_until_something_changes() {
    let mut room = Room::open_with(FakeUnit {
        presets: true,
        refuses: Some((60, WireError::InvalidArgument)),
        ..FakeUnit::default()
    })
    .await;
    room.set_exposure(FIRST, DARK);
    let reply = room.sees(|reply| reply.apply_error.is_some()).await;
    assert_eq!(reply.active_group, None, "it can't see these markers");
    for _ in 0..5 {
        room.sync().await;
    }
    assert_eq!(room.exposures(), [(60, 5)]);

    // A lower frame rate leaves more time for the exposure.
    room.write_register(0x13, 1).await.unwrap();
    room.sync().await;
    room.sync().await;
    assert_eq!(room.exposures(), [(60, 5)]);
    room.follow().await.expect_err("still refused");
    assert_eq!(room.exposures(), [(60, 5)], "someone asked for it");

    room.set_exposure(FIRST, BRIGHT);
    room.sees(|reply| reply.apply_error.is_none()).await;
    assert_eq!(room.exposures(), [(20, 2)]);
}

/// It still has the group's exposure then, which would pass for its own next time.
#[tokio::test(start_paused = true)]
async fn a_tracker_that_was_busy_gets_its_own_exposure_back_later() {
    let mut room = Room::open_with(FakeUnit {
        presets: true,
        refuses: Some((1, WireError::Busy)),
        ..FakeUnit::default()
    })
    .await;
    room.set_exposure(FIRST, DARK);
    room.follow().await.unwrap();
    assert_eq!(room.exposures(), [(60, 5)]);

    room.move_all(HIGH_POWER);
    room.follow().await.expect_err("the tracker is busy");
    room.sync().await;
    room.sync().await;
    assert_eq!(room.exposures(), [(1, 5)]);
    let replaced_by = |room: &Room| {
        let saved = room.store.current();
        saved.tracker(super::UUID).unwrap().replaced_by
    };
    assert_eq!(replaced_by(&room), Some(DARK));

    tokio::time::sleep(EXPOSURE_RETRY_DELAY).await;
    room.sync().await;
    assert_eq!(room.exposures(), [(1, 5)]);
    assert_eq!(replaced_by(&room), Some(DARK));
}

/// A battery-powered tracker stays on without its link, and then still has the group's exposure.
#[tokio::test]
async fn a_tracker_moved_while_it_was_away_gets_its_own_exposure_back() {
    let store = ScreenGroupStore::default();
    store.edit_tracker(super::UUID, |away| {
        away.note_own(BRIGHT);
        away.note_replaced_by(Some(DARK));
    });
    let mut room = Room::open_saved(still_dark(), store).await;
    room.sync().await;
    assert_eq!(room.exposures(), [(20, 2)], "its group has no exposure");
    let saved = room.saved();
    assert_eq!((saved.own, saved.replaced_by), (Some(BRIGHT), None));
}

/// The calibration's exposure is still in the tracker when it comes back. It must not pass for the
/// tracker's own.
#[tokio::test]
async fn a_calibration_that_lost_the_tracker_leaves_its_exposure_alone() {
    for (mode, group, expected) in [
        (ExposureMode::Group, None, &[(1, 5)][..]),
        (ExposureMode::Group, Some(BRIGHT), &[(20, 2)]),
        (ExposureMode::Auto, None, &[(1, 5)]),
        (ExposureMode::Fixed, None, &[(1, 5)]),
    ] {
        let room = Room::open(true).await;
        if mode != ExposureMode::Group {
            room.take_exposure_from(mode).await.unwrap();
        }
        room.calibrate_with(DARK).await;
        let Room { harness, store, .. } = room;
        drop(harness.commands);
        harness.task.await.expect("the handler ends");

        if let Some(preset) = group {
            let screens = calibrated_screens(&harness.context.screen_calibrations.load());
            store
                .edit(|groups| groups.set_exposure(FIRST, preset, &screens))
                .unwrap();
        }
        let mut room = Room::open_saved(still_dark(), store).await;
        room.sync().await;
        let sent = room.link.requests();
        let exposures: Vec<_> = sent
            .iter()
            .filter_map(|request| match request {
                Request::SetTrackingExposure(set) => Some((set.exposure, set.gain)),
                _ => None,
            })
            .collect();
        assert_eq!(exposures, expected, "{mode:?} {group:?}");
        let last = sent.iter().rev().find_map(|request| match request {
            Request::SetTrackingExposure(_) => Some(false),
            Request::SetAutoExposure(auto) => Some(*auto),
            _ => None,
        });
        assert_eq!(last, Some(mode == ExposureMode::Auto), "{mode:?}");
        let saved = room.saved();
        assert_eq!(saved.before_calibration, None);
        assert_eq!(saved.replaced_by, group);
        if mode == ExposureMode::Group {
            assert_eq!(saved.own, Some(FACTORY));
        }
    }
}

#[tokio::test]
async fn a_finished_calibration_leaves_nothing_to_put_back() {
    let mut room = Room::open(true).await;
    room.calibrate_with(DARK).await;
    assert!(room.saved().before_calibration.is_some());
    room.sync().await;
    assert_eq!(
        room.exposures(),
        [(60, 5)],
        "the calibration still needs it"
    );
    room.ask(|reply| DeviceTaskMessage::ReleaseExposure { reply })
        .await
        .unwrap();
    room.sync().await;
    assert_eq!(room.exposures(), [(1, 5)]);
    assert_eq!(room.saved(), TrackerGroups::new(super::UUID));
}

/// The tracker may have taken the group's exposure, so finding it there says nothing about its own.
#[tokio::test(start_paused = true)]
async fn a_lost_answer_does_not_make_the_groups_exposure_the_trackers_own() {
    let room = Room::open_with(losing(60)).await;
    room.set_exposure(FIRST, DARK);
    room.follow().await.expect_err("nobody knows if it took it");
    assert_eq!(room.saved().own, Some(FACTORY));

    let Room { harness, store, .. } = room;
    drop(harness.commands);
    harness.task.await.expect("the handler ends");
    let mut room = Room::open_saved(still_dark(), store).await;
    room.sync().await;
    assert_eq!(room.exposures(), [(60, 5)]);
    let saved = room.saved();
    assert_eq!((saved.own, saved.replaced_by), (Some(FACTORY), Some(DARK)));
    assert_eq!(saved.unconfirmed, None);
}

/// Otherwise the tracker stays on an exposure that its screen doesn't work with.
#[tokio::test(start_paused = true)]
async fn a_group_gets_its_exposure_back_when_changing_the_trackers_own_fails() {
    let mut room = Room::open_with(losing(60)).await;
    room.set_exposure(FIRST, BRIGHT);
    room.follow().await.unwrap();
    assert_eq!(room.exposures(), [(20, 2)]);
    room.ask(|reply| DeviceTaskMessage::SetOwnExposure {
        preset: DARK,
        reply,
    })
    .await
    .expect_err("nobody knows if it took it");
    tokio::time::sleep(EXPOSURE_RETRY_DELAY).await;
    room.sync().await;
    room.sync().await;
    assert_eq!(room.exposures(), [(60, 5), (20, 2)]);
    let saved = room.saved();
    assert_eq!(
        (saved.own, saved.exposure),
        (Some(FACTORY), ExposureMode::Group)
    );
    assert_eq!(saved.unconfirmed, None);
}

#[tokio::test(start_paused = true)]
async fn a_move_stays_when_it_happens_while_the_tracker_answers() {
    let mut room = Room::open_with(losing(60)).await;
    let second = FIRST + 1;
    // The other one stays, so this isn't a move of everyone.
    room.store.edit_tracker([9; 6], |_| {});
    room.set_exposure(FIRST, DARK);
    let (reply, answer) = oneshot::channel();
    room.harness
        .send(DeviceTaskMessage::FollowScreenGroup { reply })
        .await;
    let asked = |request: &Request| matches!(request, Request::SetTrackingExposure(_));
    assert!(room.link.receives(asked).await);
    room.edit(|groups, screens| groups.move_trackers(&[super::UUID], second, screens));
    answer
        .await
        .expect("handler replies")
        .expect_err("nobody knows if it took it");
    room.sync().await;
    assert_eq!(room.saved().group, Some(second));
    room.sees(|reply| reply.active_group == Some(second)).await;
}

/// Outside a group's exposure too, a tracker must not keep the calibration's.
#[tokio::test(start_paused = true)]
async fn a_calibration_that_could_not_be_undone_is_undone_later() {
    for mode in [ExposureMode::Fixed, ExposureMode::Auto] {
        let mut room = Room::open_with(losing(1)).await;
        room.take_exposure_from(mode).await.unwrap();
        room.calibrate_with(DARK).await;
        assert_eq!(room.exposures(), [(60, 5)]);
        room.ask(|reply| DeviceTaskMessage::ReleaseExposure { reply })
            .await
            .unwrap();
        room.sync().await;
        assert_eq!(
            room.exposures(),
            [(1, 5)],
            "{mode:?}: it waits before it tries again"
        );
        assert_eq!(room.saved().before_calibration, Some(FACTORY));
        tokio::time::sleep(EXPOSURE_RETRY_DELAY).await;
        room.sync().await;
        assert_eq!(room.exposures(), [(1, 5)], "{mode:?}");
    }
}

/// Another program can change the exposure of a tracker whose group has none.
#[tokio::test(start_paused = true)]
async fn a_lost_answer_does_not_bring_back_an_older_exposure_of_the_trackers_own() {
    let store = ScreenGroupStore::default();
    store.edit_tracker(super::UUID, |saved| saved.note_own(BRIGHT));
    let mut room = Room::open_saved(losing(1), store).await;
    room.calibrate_with(DARK).await;
    room.ask(|reply| DeviceTaskMessage::ReleaseExposure { reply })
        .await
        .unwrap();
    tokio::time::sleep(EXPOSURE_RETRY_DELAY).await;
    room.sync().await;
    room.sync().await;
    assert_eq!(room.exposures(), [(60, 5), (1, 5), (1, 5)]);
    assert_eq!(room.saved().own, Some(FACTORY));
}

/// The calibration goes on, so what it measures must not change when a cable goes in. It has to be
/// undone also when the tracker doesn't say again what it supports.
#[tokio::test(start_paused = true)]
async fn a_calibration_keeps_its_exposure_when_a_cable_goes_in() {
    for loses_features in [false, true] {
        a_cable_goes_in_during_a_calibration(loses_features).await;
    }
}

async fn a_cable_goes_in_during_a_calibration(loses_features: bool) {
    let room = Room::open(true).await;
    room.set_exposure(FIRST, BRIGHT);
    room.follow().await.expect("the tracker takes it");
    room.calibrate_with(DARK).await;

    let tracker = FakeUnit {
        loses_features,
        ..still_dark()
    };
    let mut cable = FakeLink::spawn(tracker, hello(ALL_CAPABILITIES, IDENTITY));
    room.harness
        .plug_usb(&cable, TransportSelection::Automatic)
        .await;
    room.sync().await;
    let mut exposures = || -> Vec<_> {
        let sent = cable.requests().into_iter();
        sent.filter_map(|request| match request {
            Request::SetTrackingExposure(set) => Some((set.exposure, set.gain)),
            _ => None,
        })
        .collect()
    };
    assert_eq!(exposures(), [(60, 5)]);

    room.ask(|reply| DeviceTaskMessage::ReleaseExposure { reply })
        .await
        .expect("released");
    room.sync().await;
    assert_eq!(exposures(), [(20, 2)], "its group's again");
    assert_eq!(room.saved().before_calibration, None);
}
