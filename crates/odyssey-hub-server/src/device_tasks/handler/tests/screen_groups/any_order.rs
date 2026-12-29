//! Changes the exposure in any order, over a link that loses requests and answers.

use std::collections::VecDeque;
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

use odyssey_protocol::pag7665::{EXPOSURE_REGISTER, GAIN_REGISTER};
use odyssey_protocol::v1::frame::{Item, Reader};
use odyssey_protocol::v1::{Channel, HostMsg, Response, UnitMsg};
use odyssey_usb::device::VmDevice;
use proptest::prelude::*;
use tokio::sync::{Notify, mpsc};

use super::super::{Reply, encode, respond};
use super::*;

/// Longer than every step of one change takes when none gets an answer.
const PATIENCE: Duration = Duration::from_secs(60);

/// What becomes of a request about the exposure.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Fate {
    Done,
    /// The tracker does it, and its answer is lost.
    AnswerLost,
    RequestLost,
    Busy,
    /// The tracker does it, and Odyssey ends before the answer.
    Quit,
}

/// The settings that a tracker uses or has saved.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Settings {
    preset: ScreenExposurePreset,
    auto: bool,
}

/// A tracker with a memory of its own.
struct Tracker {
    uses: Settings,
    /// What it uses after its power was off.
    flash: Settings,
    fates: VecDeque<Fate>,
    quit: Arc<Notify>,
}

impl Tracker {
    /// Does what `request` says and returns the answer, if it gets through.
    fn take(&mut self, request: &Request) -> Option<Result<Response, WireError>> {
        let about_exposure = match request {
            Request::SetTrackingExposure(_)
            | Request::SetAutoExposure(_)
            | Request::SupportedEndpoints => true,
            Request::ReadRegister(read) => {
                matches!(read.address, EXPOSURE_REGISTER | GAIN_REGISTER)
            }
            Request::WriteRegister(write) => {
                matches!(write.address, EXPOSURE_REGISTER | GAIN_REGISTER)
            }
            _ => false,
        };
        let fate = about_exposure
            .then(|| self.fates.pop_front())
            .flatten()
            .unwrap_or(Fate::Done);
        match fate {
            Fate::RequestLost => return None,
            Fate::Busy => return Some(Err(WireError::Busy)),
            Fate::Quit => self.quit.notify_one(),
            Fate::Done | Fate::AnswerLost => {}
        }
        let answer = match request {
            Request::SetTrackingExposure(set) => {
                self.uses = Settings {
                    preset: ScreenExposurePreset {
                        exposure_us: u16::from(set.exposure) * 100,
                        gain: set.gain,
                    },
                    auto: false,
                };
                Response::Ok
            }
            Request::SetAutoExposure(auto) => {
                self.uses.auto = *auto;
                Response::Ok
            }
            Request::GetAutoExposure => Response::AutoExposure(self.uses.auto),
            Request::WriteRegister(write) => {
                let preset = &mut self.uses.preset;
                match write.address {
                    EXPOSURE_REGISTER => {
                        preset.exposure_us = Exposure::from_register(write.data).micros();
                    }
                    GAIN_REGISTER => preset.gain = write.data,
                    _ => {}
                }
                Response::Ok
            }
            Request::ReadRegister(read) => {
                Response::Register(odyssey_protocol::ReadRegisterResponse {
                    bank: read.bank,
                    address: read.address,
                    data: if read.address == EXPOSURE_REGISTER {
                        Exposure::from_micros(self.uses.preset.exposure_us).register()
                    } else {
                        self.uses.preset.gain
                    },
                })
            }
            Request::FlashSettings => {
                self.flash = self.uses;
                Response::Ok
            }
            _ => {
                let unit = FakeUnit {
                    presets: true,
                    ..FakeUnit::default()
                };
                let UnitMsg::Response { result, .. } = respond(0, request, unit).remove(0) else {
                    unreachable!("it answers first");
                };
                return (fate == Fate::Done).then_some(result);
            }
        };
        (fate == Fate::Done).then_some(Ok(answer))
    }
}

fn connect(tracker: &Arc<Mutex<Tracker>>) -> VmDevice {
    let tracker = Arc::clone(tracker);
    let (writer, mut written) = mpsc::channel::<Vec<u8>>(64);
    let (to_host, incoming) = mpsc::channel::<(Channel, Vec<u8>)>(64);
    tokio::spawn(async move {
        while let Some(transfer) = written.recv().await {
            for item in Reader::<HostMsg>::new(Channel::Control, &transfer) {
                let Item::Message(HostMsg::Request { id, body }) = item else {
                    continue;
                };
                let answer = tracker.lock().expect("no test holds it").take(&body);
                if let Some(result) = answer {
                    let key = body.key();
                    let answer = encode(&UnitMsg::Response { id, key, result });
                    let _ = to_host.send(answer).await;
                }
            }
        }
    });
    VmDevice::from_hello_channels(hello(ALL_CAPABILITIES, IDENTITY), writer, incoming)
}

/// What can happen to a tracker's exposure.
#[derive(Clone, Copy, Debug)]
enum Happening {
    GroupExposure(ScreenGroupId, ScreenExposurePreset),
    Move(ScreenGroupId),
    Mode(ExposureMode),
    Own(ScreenExposurePreset),
    WriteGain(u8),
    /// The tracker saves its settings.
    Save,
    /// The link drops and comes back.
    Reconnect,
    /// The tracker is turned off and on.
    Restart,
    Wait(u64),
}

/// A tracker, what Odyssey does with it, and what should come out.
struct Scene {
    tracker: Arc<Mutex<Tracker>>,
    store: ScreenGroupStore,
    harness: Harness,
    /// The exposure that the tracker has when no group replaces it.
    own: ScreenExposurePreset,
    mode: ExposureMode,
}

fn start(tracker: &Arc<Mutex<Tracker>>, store: &ScreenGroupStore) -> Harness {
    let screens = [
        screen(MarkerPower::Low),
        screen(MarkerPower::Low),
        screen(MarkerPower::High),
    ];
    let mut connected = device(false);
    connected.events_connected = true;
    start_handler_with_screens(
        connected,
        None,
        None,
        Some(connect(tracker)),
        ScreenId::all().zip(screens).collect(),
        store.clone(),
    )
}

impl Scene {
    fn tracker(&self) -> MutexGuard<'_, Tracker> {
        self.tracker.lock().expect("no test holds it")
    }

    fn new() -> Self {
        let factory = Settings {
            preset: FACTORY,
            auto: false,
        };
        let tracker = Arc::new(Mutex::new(Tracker {
            uses: factory,
            flash: factory,
            fates: VecDeque::new(),
            quit: Arc::default(),
        }));
        let store = ScreenGroupStore::default();
        Self {
            harness: start(&tracker, &store),
            tracker,
            store,
            own: FACTORY,
            mode: ExposureMode::Group,
        }
    }

    /// Returns nothing if Odyssey ends before it has the answer. It starts again then.
    async fn ask<T>(
        &mut self,
        message: impl FnOnce(oneshot::Sender<T>) -> DeviceTaskMessage,
    ) -> Option<T> {
        while self.harness.messages.try_recv().is_ok() {}
        let (reply, answer) = oneshot::channel();
        self.harness.send(message(reply)).await;
        let quit = Arc::clone(&self.tracker().quit);
        tokio::select! {
            answer = tokio::time::timeout(PATIENCE, answer) => {
                Some(answer.expect("the handler answers").expect("the handler goes on"))
            }
            () = quit.notified() => {
                self.harness.task.abort();
                self.harness = start(&self.tracker, &self.store);
                None
            }
        }
    }

    /// Someone changes the tracker's own exposure or where it comes from. If Odyssey ends before the
    /// answer, what it says after it started again counts.
    async fn change(
        &mut self,
        own: ScreenExposurePreset,
        mode: ExposureMode,
        message: impl FnOnce(Reply<()>) -> DeviceTaskMessage,
    ) {
        match self.ask(message).await {
            Some(Ok(())) => (self.own, self.mode) = (own, mode),
            Some(Err(_)) => {}
            None => {
                self.tracker().fates.clear();
                self.shown().await;
                let groups = self.store.current();
                let saved = groups.tracker(super::super::UUID).expect("it was here");
                if saved.own == Some(own) && saved.exposure == mode {
                    (self.own, self.mode) = (own, mode);
                }
            }
        }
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

    async fn connect_again(self) -> Self {
        let Harness { commands, task, .. } = self.harness;
        drop(commands);
        task.await.expect("the handler ends");
        let mut scene = Self {
            harness: start(&self.tracker, &self.store),
            ..self
        };
        scene.shown().await;
        scene
    }

    async fn happen(mut self, happening: Happening) -> Self {
        match happening {
            Happening::GroupExposure(group, preset) => {
                self.edit(|groups, screens| groups.set_exposure(group, preset, screens));
                let _ = self
                    .ask(|reply| DeviceTaskMessage::FollowScreenGroup { reply })
                    .await;
            }
            Happening::Move(group) => {
                self.edit(|groups, screens| groups.move_all(group, screens));
                let _ = self
                    .ask(|reply| DeviceTaskMessage::FollowScreenGroup { reply })
                    .await;
            }
            Happening::Mode(mode) => {
                self.change(self.own, mode, |reply| DeviceTaskMessage::SetExposureMode {
                    mode,
                    reply,
                })
                .await;
                if mode == ExposureMode::Group {
                    // It stays even if the group's exposure can't be used.
                    self.mode = self.shown().await.mode;
                }
            }
            Happening::Own(preset) => {
                self.change(preset, ExposureMode::Fixed, |reply| {
                    DeviceTaskMessage::SetOwnExposure { preset, reply }
                })
                .await;
            }
            Happening::WriteGain(gain) => {
                let own = ScreenExposurePreset { gain, ..self.own };
                self.change(own, self.mode, |reply| DeviceTaskMessage::WriteRegister {
                    port: odyssey_protocol::Port::Nf,
                    bank: 0,
                    address: GAIN_REGISTER,
                    data: gain,
                    reply,
                })
                .await;
            }
            Happening::Save => {
                let saved = self
                    .ask(|reply| DeviceTaskMessage::FlashSettings { reply })
                    .await;
                if saved == Some(Ok(())) {
                    let flash = self.tracker().flash;
                    assert_eq!(flash.preset, self.own, "it saves its own");
                }
            }
            Happening::Reconnect => return self.connect_again().await,
            Happening::Restart => {
                let flash = self.tracker().flash;
                self.tracker().uses = flash;
                let groups = self.store.current();
                let saved = groups.tracker(super::super::UUID).expect("it was here");
                let from_odyssey =
                    [saved.replaced_by, saved.unconfirmed].contains(&Some(flash.preset));
                if self.mode == ExposureMode::Group && !from_odyssey {
                    // It can have been set elsewhere.
                    self.own = flash.preset;
                }
                return self.connect_again().await;
            }
            Happening::Wait(time) => tokio::time::sleep(Duration::from_millis(time)).await,
        }
        self
    }

    /// What clients see. It also makes the tracker follow its group, as every report does.
    async fn shown(&mut self) -> Shown {
        let screens = loop {
            if let Some(screens) = self.ask(DeviceTaskMessage::SubscribeTrackerScreens).await {
                break screens.expect("the groups are available");
            }
        };
        let reply = screens.borrow().clone();
        Shown {
            mode: reply.exposure_mode().into(),
            error: reply.apply_error,
        }
    }

    /// Lets everything get through for a while. Then the tracker has what it should have.
    async fn check(&mut self) {
        self.tracker().fates.clear();
        let mut shown = self.shown().await;
        for _ in 0..3 {
            tokio::time::sleep(EXPOSURE_RETRY_DELAY).await;
            shown = self.shown().await;
        }
        assert_eq!(shown.error, None);
        assert_eq!(shown.mode, self.mode);
        let screens = calibrated_screens(&self.harness.context.screen_calibrations.load());
        let groups = self.store.current();
        let saved = groups.tracker(super::super::UUID).cloned();
        assert_eq!(saved.and_then(|saved| saved.unconfirmed), None);
        let group = groups.group_of(super::super::UUID);
        let resolved = groups.resolved(&screens);
        let shared = crate::screen_group_store::usable_group(&resolved, group)
            .and_then(|group| group.exposure);
        let uses = self.tracker().uses;
        assert_eq!(uses.auto, self.mode == ExposureMode::Auto, "auto exposure");
        match self.mode {
            ExposureMode::Group => assert_eq!(uses.preset, shared.unwrap_or(self.own)),
            ExposureMode::Fixed => assert_eq!(uses.preset, self.own),
            // Auto exposure starts from any values.
            ExposureMode::Auto => {}
        }
    }
}

struct Shown {
    mode: ExposureMode,
    error: Option<String>,
}

/// Groups and trackers take different ones, because one that both have says nothing about where
/// it comes from.
fn preset(gains: std::ops::RangeInclusive<u8>) -> impl Strategy<Value = ScreenExposurePreset> {
    (1..=20_u16, gains).prop_map(|(steps, gain)| ScreenExposurePreset {
        exposure_us: steps * 100,
        gain,
    })
}

fn happening() -> impl Strategy<Value = Happening> {
    let group = || prop::sample::select(vec![FIRST, SECOND, HIGH_POWER]);
    let modes = vec![ExposureMode::Group, ExposureMode::Fixed, ExposureMode::Auto];
    prop_oneof![
        3 => (group(), preset(2..=4)).prop_map(|(group, set)| Happening::GroupExposure(group, set)),
        3 => group().prop_map(Happening::Move),
        3 => prop::sample::select(modes).prop_map(Happening::Mode),
        2 => preset(5..=8).prop_map(Happening::Own),
        1 => (5..=8_u8).prop_map(Happening::WriteGain),
        2 => Just(Happening::Save),
        2 => Just(Happening::Reconnect),
        1 => Just(Happening::Restart),
        1 => (0..5000_u64).prop_map(Happening::Wait),
    ]
}

fn fates() -> impl Strategy<Value = Vec<Fate>> {
    let fate = prop_oneof![
        6 => Just(Fate::Done),
        1 => Just(Fate::AnswerLost),
        1 => Just(Fate::RequestLost),
        1 => Just(Fate::Busy),
        1 => Just(Fate::Quit),
    ];
    prop::collection::vec(fate, 0..7)
}

/// Makes `happenings` happen, each with what becomes of the requests from then on. Whatever that
/// was, the tracker has the right exposure in the end, and never loses its own.
fn check(happenings: Vec<(Happening, Vec<Fate>)>) {
    tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .start_paused(true)
        .build()
        .expect("it needs nothing")
        .block_on(async {
            let mut scene = Scene::new();
            scene.shown().await;
            for (happening, fates) in happenings {
                scene.tracker().fates = fates.into();
                scene = scene.happen(happening).await;
            }
            scene.check().await;
        });
}

/// Reports, which also make Odyssey try again, may not be coming.
#[tokio::test(start_paused = true)]
async fn a_busy_tracker_gets_the_exposure_a_little_later() {
    let mut scene = Scene::new();
    scene.shown().await;
    scene.tracker().fates = [Fate::Busy].into();
    scene = scene.happen(Happening::GroupExposure(FIRST, BRIGHT)).await;
    assert_eq!(scene.tracker().uses.preset, FACTORY);
    tokio::time::sleep(EXPOSURE_RETRY_DELAY + Duration::from_millis(1)).await;
    assert_eq!(scene.tracker().uses.preset, BRIGHT);
}

/// Auto exposure would go on, while Odyssey says that it is off.
#[test]
fn auto_exposure_goes_off_again_when_nobody_knows_that_it_is_on() {
    let lost = vec![Fate::AnswerLost];
    check(vec![(Happening::Mode(ExposureMode::Auto), lost)]);
}

/// Changing the exposure turns auto exposure off in the tracker.
#[test]
fn auto_exposure_comes_back_after_two_lost_answers() {
    // It says that it has the new one, and then gets its own back.
    let own_back = vec![Fate::Done, Fate::Done, Fate::AnswerLost];
    check(vec![
        (Happening::Mode(ExposureMode::Auto), vec![]),
        (Happening::Own(DARK), vec![Fate::AnswerLost]),
        (Happening::Wait(3000), own_back),
    ]);
}

/// Nothing else knows the tracker's own exposure once a group's has replaced it.
#[test]
fn a_groups_exposure_waits_until_the_trackers_own_is_known() {
    let lost = vec![Fate::RequestLost];
    check(vec![
        (Happening::GroupExposure(FIRST, BRIGHT), lost),
        (Happening::Mode(ExposureMode::Fixed), vec![]),
    ]);
}

#[test]
fn a_tracker_is_asked_again_whether_it_takes_a_groups_exposure() {
    check(vec![
        (Happening::Reconnect, vec![Fate::AnswerLost]),
        (Happening::GroupExposure(FIRST, BRIGHT), vec![]),
    ]);
}

/// The tracker may have the group's exposure, and must not save that.
#[test]
fn a_tracker_saves_its_own_exposure_after_a_lost_answer() {
    let lost = vec![Fate::AnswerLost];
    check(vec![
        (Happening::GroupExposure(FIRST, BRIGHT), lost),
        (Happening::Save, vec![]),
        (Happening::Restart, vec![]),
        (Happening::Mode(ExposureMode::Fixed), vec![]),
    ]);
}

/// Odyssey put back what it had chosen for the tracker, but doesn't know if that worked.
#[test]
fn a_restarted_tracker_keeps_its_own_exposure_on_the_way_to_its_group() {
    let lost = vec![Fate::RequestLost];
    check(vec![
        (Happening::Own(DARK), vec![]),
        (Happening::Restart, lost.clone()),
        (Happening::Mode(ExposureMode::Group), lost),
        (Happening::Reconnect, vec![]),
    ]);
}

/// What it had before it was restarted says nothing about what someone chose for it here.
#[test]
fn a_restarted_tracker_keeps_what_someone_chose_for_it() {
    check(vec![
        (Happening::Own(DARK), vec![]),
        (Happening::Restart, vec![Fate::Done, Fate::AnswerLost]),
        (Happening::Mode(ExposureMode::Group), vec![]),
    ]);
}

#[test]
fn a_gain_goes_back_when_nobody_knows_that_it_changed() {
    let lost = vec![Fate::AnswerLost];
    check(vec![(Happening::WriteGain(6), lost)]);
}

/// The tracker has the new gain then, so that is its own.
#[test]
fn a_gain_can_change_right_before_odyssey_ends() {
    check(vec![
        (Happening::WriteGain(6), vec![Fate::Quit]),
        (Happening::GroupExposure(FIRST, BRIGHT), vec![]),
    ]);
}

proptest! {
    #[test]
    fn a_tracker_always_gets_the_right_exposure_in_the_end(
        happenings in prop::collection::vec((happening(), fates()), 1..12),
    ) {
        check(happenings);
    }
}
