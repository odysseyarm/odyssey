//! Moving a tracker between screens, and what happens to it when its group changes.

use std::sync::Arc;
use std::time::Duration;

use odyssey_common::{MarkerPower, ScreenCalibration, ScreenId};
use odyssey_hub_common::config::{
    CalibratedScreens, ExposureMode, ScreenExposurePreset, ScreenGroupError, ScreenGroupId,
    ScreenGroups, TrackerGroups,
};
use odyssey_hub_server_interface::tracker_screens_reply::Uses;
use odyssey_hub_server_interface::{self as wire, TrackerScreensReply};
use odyssey_protocol::pag7665::{Exposure, FRAME_RATE_REGISTER};
use odyssey_tracker_exposure::RETRY_DELAY_MILLIS;
use tokio::sync::watch;

use super::{
    ALL_CAPABILITIES, DeviceTaskMessage, FakeLink, FakeUnit, Harness, IDENTITY, Request,
    ScreenGroupStore, WAIT, WireError, device, hello, oneshot, start_handler_with_screens,
};
use crate::device_tasks::handler::check_exposure;
use crate::device_tasks::messages::TaskError;
use crate::device_tasks::transport_selection::TransportSelection;
use crate::look_alikes::calibrated_screens;
use crate::screen_group_store::wire_list;

mod any_order;

const EXPOSURE_RETRY_DELAY: Duration = Duration::from_millis(RETRY_DELAY_MILLIS);

/// The screens in these tests look alike, so each has a group of its own.
const FIRST: ScreenGroupId = ScreenGroupId::new(0x1_0000);
/// Has the same low-power markers as the first.
const SECOND: ScreenGroupId = ScreenGroupId::new(0x1_0001);
const HIGH_POWER: ScreenGroupId = ScreenGroupId::new(0x1_0002);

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
    groups: watch::Receiver<TrackerScreensReply>,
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
            screen(MarkerPower::Low),
            screen(MarkerPower::Low),
            screen(MarkerPower::High),
        ];
        let mut connected = device(false);
        connected.events_connected = true;
        let harness = start_handler_with_screens(
            connected,
            None,
            None,
            Some(link.device.clone()),
            ScreenId::all().zip(screens).collect(),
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

    async fn follow(&self) -> Result<(), TaskError> {
        self.ask(|reply| DeviceTaskMessage::FollowScreenGroup { reply })
            .await
    }

    async fn take_exposure_from(&self, mode: ExposureMode) -> Result<(), TaskError> {
        self.ask(|reply| DeviceTaskMessage::SetExposureMode { mode, reply })
            .await
    }

    async fn ask<T>(
        &self,
        message: impl FnOnce(oneshot::Sender<Result<T, TaskError>>) -> DeviceTaskMessage,
    ) -> Result<T, TaskError> {
        self.harness.ask(message).await
    }

    /// What the tracker's settings show in this exposure or gain register.
    async fn configured(&self, address: u8) -> u8 {
        self.ask(|reply| DeviceTaskMessage::ReadRegister {
            port: odyssey_protocol::Port::Wf,
            bank: 0xff,
            address,
            reply,
        })
        .await
        .expect("the register is readable")
    }

    fn saved(&self) -> TrackerGroups {
        let groups = self.store.current();
        groups.tracker(super::UUID).expect("it was here").clone()
    }

    async fn write_register(&self, address: u8, data: u8) -> Result<(), TaskError> {
        self.ask(|reply| DeviceTaskMessage::WriteRegister {
            port: odyssey_protocol::Port::Nf,
            bank: 0,
            address,
            data,
            reply,
        })
        .await
    }

    async fn flash(&self) -> Result<(), TaskError> {
        self.ask(|reply| DeviceTaskMessage::FlashSettings { reply })
            .await
    }

    /// The group as clients get it in the list.
    fn listed(&self, id: ScreenGroupId) -> wire::ScreenGroup {
        let screens = self.harness.context.screen_calibrations.load();
        let list = wire_list(&self.store.current(), &screens);
        let mut groups = list.groups.into_iter();
        groups
            .find(|group| group.id == id.get())
            .expect("it is listed")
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

    fn move_a_marker_of(&self, screen: ScreenId) {
        let calibrations = &self.harness.context.screen_calibrations;
        let mut screens = (*calibrations.load()).clone();
        let calibration = screens.get_mut(screen).expect("it is calibrated");
        calibration.object_points[0].x = 1.0;
        calibrations.store(Arc::new(screens));
    }

    fn move_all(&self, id: ScreenGroupId) {
        self.edit(|groups, screens| groups.move_all(id, screens));
    }

    fn set_exposure(&self, id: ScreenGroupId, exposure: ScreenExposurePreset) {
        self.edit(|groups, screens| groups.set_exposure(id, exposure, screens));
    }

    /// Waits until the published groups match.
    async fn sees(
        &mut self,
        matches: impl FnMut(&TrackerScreensReply) -> bool,
    ) -> TrackerScreensReply {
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

/// Whether the tracker uses every screen of `group`.
fn uses(reply: &TrackerScreensReply, group: ScreenGroupId) -> bool {
    reply.uses == Some(Uses::Group(group.into()))
}

async fn subscribe(harness: &Harness) -> watch::Receiver<TrackerScreensReply> {
    let (reply, answer) = oneshot::channel();
    harness
        .send(DeviceTaskMessage::SubscribeTrackerScreens(reply))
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
    room.set_exposure(FIRST, BRIGHT);
    room.set_exposure(SECOND, DARK);

    for (group, name) in [
        (FIRST, "Screen 1"),
        (SECOND, "Screen 2"),
        (FIRST, "Screen 1"),
    ] {
        room.move_all(group);
        room.follow().await.unwrap();
        room.sees(|reply| uses(reply, group)).await;
        assert_eq!(room.listed(group).name, name);
    }

    assert_eq!(room.exposures(), [(20, 2), (60, 5), (20, 2)]);
}

#[tokio::test]
async fn only_a_change_to_the_tracker_itself_is_sent_for_it() {
    let mut room = Room::open(true).await;
    room.groups.borrow_and_update();

    // The list of groups has these.
    for (group, exposure) in [(HIGH_POWER, DARK), (FIRST, BRIGHT)] {
        room.set_exposure(group, exposure);
        room.follow().await.unwrap();
        assert!(!room.groups.has_changed().unwrap());
    }

    room.move_all(HIGH_POWER);
    room.follow().await.unwrap();
    assert!(room.groups.has_changed().unwrap());
}

/// The tracker goes with its screen when that joins another one, and can then aim at both.
#[tokio::test]
async fn a_tracker_goes_with_its_screen() {
    let mut room = Room::open(true).await;
    room.set_exposure(FIRST, BRIGHT);
    room.set_exposure(SECOND, DARK);
    room.move_all(SECOND);
    room.follow().await.unwrap();
    room.exposures();

    // Its markers are elsewhere now, but the exposures still keep the screens apart.
    room.move_a_marker_of(ScreenId::new(1));
    room.follow().await.unwrap();
    assert_eq!(room.exposures(), []);

    room.set_exposure(SECOND, BRIGHT);
    let reply = room.sees(|reply| uses(reply, FIRST)).await;
    assert_eq!(reply.apply_error, None);
    assert_eq!(room.listed(FIRST).screen_ids, [0, 1]);
    room.harness.barrier().await;
    assert_eq!(room.exposures(), [(20, 2)]);
}

/// A tracker with screens that someone chose follows only those, with the exposure of their group.
#[tokio::test]
async fn a_tracker_uses_only_the_screens_someone_chose() {
    let mut room = Room::open(true).await;
    room.move_a_marker_of(ScreenId::new(1));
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
        let ids: Vec<_> = chosen.iter().copied().map(ScreenId::new).collect();
        room.edit(|groups, screens| groups.choose_screens(&[super::UUID], &ids, screens));
        room.follow().await.unwrap();
        let chosen: Vec<u32> = chosen.iter().copied().map(u32::from).collect();
        let reply = room.sees(|reply| reply.chosen_screens == chosen).await;
        let group = match reply.uses.expect("the tracker has screens") {
            Uses::Group(id) => room.listed(id.into()),
            Uses::Chosen(group) => group,
        };
        assert_eq!(group.screen_ids, uses);
        assert_eq!(room.exposures(), sent);
    }
}

/// A tracker that never saved a group still shows and keeps the choice.
#[tokio::test]
async fn a_new_tracker_keeps_where_its_exposure_comes_from() {
    let mut room = Room::open(true).await;
    let shown = |mode: wire::ExposureMode| {
        move |reply: &TrackerScreensReply| reply.exposure_mode == i32::from(mode)
    };

    let reply = room.sees(shown(wire::ExposureMode::Group)).await;
    assert!(reply.presets_supported, "a new tracker follows its group");
    room.take_exposure_from(ExposureMode::Group).await.unwrap();
    let known = room.store.current().tracker(super::UUID).cloned();
    let mut new = TrackerGroups::new(super::UUID);
    new.own = Some(FACTORY);
    assert_eq!(known, Some(new));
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
    let Some(Uses::Group(group)) = reply.uses else {
        panic!("it uses {:?}", reply.uses);
    };
    assert_eq!(room.listed(group.into()).preset, None);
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
    // The frame rate limits the exposure that every tracker of the group shares.
    let frame_rate = room.write_register(FRAME_RATE_REGISTER, 1).await;
    assert_eq!(frame_rate, Err(TaskError::SharedExposure));

    // The second screen has no exposure, so the tracker goes back to its own.
    room.move_all(SECOND);
    room.follow().await.unwrap();
    assert_eq!(room.exposures(), [(1, 5)]);
    let reply = room.sees(|reply| uses(reply, SECOND)).await;
    assert_eq!(reply.apply_error, None);
}

/// Older firmware can't apply a group's exposure, so having one must not stop its tracking.
#[tokio::test]
async fn a_groups_exposure_leaves_older_firmware_alone() {
    let mut room = Room::open(false).await;
    room.set_exposure(FIRST, DARK);
    room.follow().await.unwrap();
    room.move_all(HIGH_POWER);
    let reply = room.sees(|reply| uses(reply, HIGH_POWER)).await;
    assert!(!reply.presets_supported);
    assert_eq!(reply.apply_error, None);
    assert_eq!(room.exposures(), []);
}

/// Nobody has set an exposure for either screen.
#[tokio::test]
async fn a_tracker_dims_for_high_power_markers_and_gets_its_own_exposure_back() {
    let mut room = Room::open(true).await;
    room.follow().await.unwrap();
    assert_eq!(room.exposures(), []);
    room.move_all(HIGH_POWER);
    room.follow().await.unwrap();
    assert_eq!(room.exposures(), [(5, 1)], "500 µs and gain 1");
    room.move_all(FIRST);
    room.follow().await.unwrap();
    assert_eq!(room.exposures(), [(1, 5)]);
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

/// A tracker keeps its own exposure wherever it goes, and stays when another one moves.
#[tokio::test]
async fn a_tracker_with_its_own_choices_keeps_them() {
    let mut room = Room::open(true).await;
    room.set_exposure(FIRST, BRIGHT);
    room.follow().await.unwrap();
    assert_eq!(room.exposures(), [(20, 2)]);

    room.edit(|groups, screens| groups.move_trackers(&[[9; 6]], HIGH_POWER, screens));
    room.follow().await.unwrap();
    room.sees(|reply| uses(reply, FIRST)).await;

    room.ask(|reply| DeviceTaskMessage::SetOwnExposure {
        preset: DARK,
        reply,
    })
    .await
    .unwrap();
    assert_eq!(room.exposures(), [(60, 5)]);
    room.set_exposure(SECOND, BRIGHT);
    room.move_all(SECOND);
    room.follow().await.unwrap();
    room.sees(|reply| uses(reply, SECOND)).await;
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
    assert_eq!(reply.uses, None, "it can't see these markers");
    for _ in 0..5 {
        room.sync().await;
    }
    assert_eq!(room.exposures(), [(60, 5)]);

    // A lower frame rate leaves more time for the exposure.
    room.write_register(FRAME_RATE_REGISTER, 1).await.unwrap();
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

    room.move_all(SECOND);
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
        away.own = Some(BRIGHT);
        away.replaced_by = Some(DARK);
    });
    let mut room = Room::open_saved(still_dark(), store).await;
    room.sync().await;
    assert_eq!(room.exposures(), [(20, 2)], "its group has no exposure");
    let saved = room.saved();
    assert_eq!((saved.own, saved.replaced_by), (Some(BRIGHT), None));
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
    // The other one stays, so this isn't a move of everyone.
    room.store.edit_tracker([9; 6], |_| {});
    room.set_exposure(FIRST, DARK);
    let (reply, answer) = oneshot::channel();
    room.harness
        .send(DeviceTaskMessage::FollowScreenGroup { reply })
        .await;
    let asked = |request: &Request| matches!(request, Request::SetTrackingExposure(_));
    assert!(room.link.receives(asked).await);
    room.edit(|groups, screens| groups.move_trackers(&[super::UUID], SECOND, screens));
    answer
        .await
        .expect("handler replies")
        .expect_err("nobody knows if it took it");
    room.sync().await;
    assert_eq!(room.saved().group, Some(SECOND));
    room.sees(|reply| uses(reply, SECOND)).await;
}

/// Also when the tracker doesn't say again what it supports.
#[tokio::test(start_paused = true)]
async fn a_cable_that_goes_in_gets_the_groups_exposure() {
    for loses_features in [false, true] {
        let room = Room::open(true).await;
        room.set_exposure(FIRST, BRIGHT);
        room.follow().await.expect("the tracker takes it");

        let tracker = FakeUnit {
            loses_features,
            ..still_dark()
        };
        let mut cable = FakeLink::spawn(tracker, hello(ALL_CAPABILITIES, IDENTITY));
        room.harness
            .plug_usb(&cable, TransportSelection::Automatic)
            .await;
        room.sync().await;
        let sent = cable.requests().into_iter();
        let exposures: Vec<_> = sent
            .filter_map(|request| match request {
                Request::SetTrackingExposure(set) => Some((set.exposure, set.gain)),
                _ => None,
            })
            .collect();
        assert_eq!(exposures, [(20, 2)]);
    }
}

#[test]
fn a_refused_exposure_names_what_the_sensor_takes() {
    let refusal = check_exposure(ScreenExposurePreset {
        exposure_us: 12_800,
        gain: 1,
    });
    assert_eq!(
        refusal.unwrap_err().to_string(),
        "Use an exposure from 100 to 12700 µs in steps of 100 µs, and a gain from 1 to 8."
    );
}
