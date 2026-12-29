//! The players. The mouse and every tracker give the same two things, an aim and shots, so
//! nothing else in the game asks where they came from.

use bevy::ecs::system::NonSendMarker;
use bevy::prelude::*;
use bevy::state::state::StateTransitionSystems;
use bevy::window::{Monitor, OnMonitor, WindowMode};
use bevy::winit::WINIT_WINDOWS;
use odyssey_common::ScreenId;
use odyssey_hub_client::session::{Desktop, Session, SessionEvent};
use odyssey_hub_common::ScreenInfo;
use odyssey_hub_common::device::{Device, DeviceGate, DfuMode, EventsTransport};
use odyssey_hub_common::events::{Pose, TrackingEvent};
use odyssey_protocol::ProductId;

use crate::game::Screen;
use crate::plates::Sight;
use crate::range::Range;
use crate::rules::{Mode, Round};
use crate::settings::Settings;
use crate::window::{DESIGN_EYE, Eye, Pane, WIDTH, aspect, within_lagoon, within_room};
use crate::{Arguments, shotgun, theme};

/// A tracker that has sent no aim for this long is not aimed at the screen.
const AIM_TIMEOUT: f32 = 0.5;
/// An aim this far past an edge, as a fraction of the screen, still moves the view. The hub keeps
/// estimating a lowered gun for seconds, and the point behind it is not the player's eye.
const VIEW_MARGIN: f32 = 0.5;
/// Seconds the view holds still after the gun leaves the screen, before it returns to the center.
const VIEW_HOLD: f32 = 5.0;
/// Seconds after the last aim near the screen for which a tracker still counts as a player. Longer
/// than a player lowers the gun. Starting value.
const PLAYER_HOLD: f32 = 60.0;
/// Seconds after a page or a game opens in which it takes no shots from trackers, which players
/// fired at what was there before. Starting value.
const SETTLE: f32 = 0.7;
/// Slack of the view, per meter to the screen. Tracking noise turns the tracker about the
/// aimpoint, so it moves the measured eye farther from farther away. Tuned on synthetic marker
/// noise, not on a recording of a real tracker.
const VIEW_SLACK: f32 = 0.04;
/// Distance A and D move the view, in world units.
const KEYBOARD_LEAN: f32 = 0.45;
/// Start of a tracer, in meters below and behind the sights. The eye is on the sight line, so
/// this is outside the view and the tracer flies in from the edge of the screen.
const TRACER_DROP: f32 = 0.06;
const TRACER_BACK: f32 = 0.5;
/// Shift of a tracer's start toward the player's side, in meters, for a shot along the screen. It
/// exaggerates the angle of the shot. Height is left out, because aiming down would cancel
/// `TRACER_DROP`.
const TRACER_SIDE: f32 = 0.25;

/// The view of a range without a tracker or without true size. It is nearer than the lagoon's,
/// so that a wide part of the range fits.
const RANGE_EYE: Vec3 = Vec3::new(0.0, 0.08, 1.1);
/// Meters per world unit in a range when the size of the screen is unknown or not used.
const RANGE_UNIT: f32 = 0.75;
/// Lowest eye in a range, in meters from the center of the screen. The floor is below it.
const RANGE_LOWEST: f32 = -1.0;

pub(crate) type Uuid = [u8; 6];

/// The connection to Odyssey Desktop.
#[derive(Resource)]
pub(crate) struct Link(pub(crate) Session);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum View {
    /// No tracker plays, and A and D lean.
    Keyboard,
    Tracker(Uuid),
    /// A window can only be right for one pair of eyes, so it stays still for a group.
    Still,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Shooter {
    Mouse,
    Tracker(Uuid),
}

/// The screen the game plays on, as far as it is known.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Target {
    Screen(ScreenId),
    /// Several screens are calibrated, and the player has not chosen one.
    Ask,
    /// The screen named by the launch argument, or every screen, is not calibrated.
    Uncalibrated(Option<ScreenId>),
}

impl Default for Target {
    fn default() -> Self {
        Self::Uncalibrated(None)
    }
}

/// Picks a screen from the launch argument, the screen in play, the saved choice and the
/// calibrations.
fn target(
    argument: Option<ScreenId>,
    held: Option<ScreenId>,
    saved: Option<ScreenId>,
    calibrated: [bool; ScreenId::COUNT],
) -> Target {
    let ready = |id: ScreenId| calibrated.get(id.index()) == Some(&true);
    if let Some(id) = argument {
        return if ready(id) {
            Target::Screen(id)
        } else {
            Target::Uncalibrated(Some(id))
        };
    }
    if let Some(id) = [held, saved].into_iter().flatten().find(|id| ready(*id)) {
        return Target::Screen(id);
    }
    let mut ids = ScreenId::all()
        .zip(calibrated)
        .filter_map(|(id, is)| is.then_some(id));
    match (ids.next(), ids.next()) {
        (None, _) => Target::Uncalibrated(None),
        (Some(only), None) => Target::Screen(only),
        _ => Target::Ask,
    }
}

/// Whether Odyssey Desktop lists the device as a tracker. Marker boards on USB and trackers that
/// wait for new firmware are on its list too.
fn is_tracker(device: &Device) -> bool {
    ProductId::from_u16(device.product_id).is_some_and(ProductId::is_tracker)
        && device.dfu != DfuMode::Bootloader
}

/// Aims are fractions of the window from its top-left corner, and may be outside it.
#[derive(Message, Debug, Clone, Copy)]
pub(crate) struct Shot {
    pub(crate) shooter: Shooter,
    pub(crate) aim: Vec2,
    /// Start of its tracer in world units, if the gun's position is known.
    pub(crate) from: Option<Vec3>,
    /// Seconds from the trigger break until the report of it. A moving target has moved since.
    pub(crate) ago: f32,
}

impl Shot {
    /// Whether it belongs to someone who plays. The mouse also clicks menus without playing.
    pub(crate) fn counts(&self, settings: &Settings) -> bool {
        self.shooter != Shooter::Mouse || settings.mouse_player
    }
}

/// Longest delay between a shot and its report that is believed, in seconds.
pub(crate) const LATEST: f32 = 0.3;

/// Seconds between two times of a device clock, which counts microseconds and wraps.
fn seconds_since(fired: u32, now: u32) -> f32 {
    // The nearest tracking to a shot can be newer than the shot.
    let micros = now.wrapping_sub(fired).cast_signed().max(0);
    (micros as f32 / 1e6).min(LATEST)
}

/// What a tracker has reported about the screen in play.
#[derive(Debug, Clone)]
struct Aim {
    latest: Option<TrackingEvent>,
    /// Seconds since that.
    silent: f32,
    /// Seconds since the last aim on or near the screen.
    away: f32,
    /// The last report was from another screen.
    elsewhere: bool,
}

impl Default for Aim {
    fn default() -> Self {
        Self {
            latest: None,
            silent: 0.0,
            away: f32::INFINITY,
            elsewhere: false,
        }
    }
}

impl Aim {
    fn track(&mut self, tracking: TrackingEvent) {
        self.latest = Some(tracking);
        self.silent = 0.0;
        self.elsewhere = false;
        if near_screen(&tracking) {
            self.away = 0.0;
        }
    }

    fn pass(&mut self, seconds: f32) {
        self.silent += seconds;
        self.away += seconds;
    }

    /// The latest report, while it is recent and from this screen.
    fn now(&self) -> Option<TrackingEvent> {
        self.latest
            .filter(|_| !self.elsewhere && self.silent < AIM_TIMEOUT)
    }

    /// Whether it was on or near the screen a moment ago.
    fn stays(&self) -> bool {
        self.away < VIEW_HOLD
    }

    /// Whether somebody plays with it. A tracker that lies on a table is connected too.
    fn plays(&self) -> bool {
        self.away < PLAYER_HOLD
    }
}

/// The last zero that the player asked for on the range.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Zero {
    /// Seconds left to aim at the center.
    Counting(f32),
    /// How it ended, and the seconds since.
    Ended { worked: bool, since: f32 },
}

#[derive(Debug, Clone)]
pub(crate) struct Tracker {
    pub(crate) uuid: Uuid,
    pub(crate) wireless: bool,
    pub(crate) gate: DeviceGate,
    aim: Aim,
    /// Tracking events per second, averaged.
    pub(crate) rate: f32,
    pub(crate) shots: u32,
    pub(crate) zero: Option<Zero>,
}

impl Tracker {
    pub(crate) fn new(uuid: Uuid) -> Self {
        Self {
            uuid,
            wireless: false,
            gate: DeviceGate::None,
            aim: Aim::default(),
            rate: 0.0,
            shots: 0,
            zero: None,
        }
    }

    /// Whether Odyssey Desktop streams it. Otherwise it says there what to do.
    pub(crate) fn ready(&self) -> bool {
        self.gate == DeviceGate::None
    }

    /// The latest report, while the tracker is aimed at this screen.
    pub(crate) fn aimed(&self) -> Option<TrackingEvent> {
        self.aim.now()
    }

    pub(crate) const fn counting(&self) -> bool {
        matches!(self.zero, Some(Zero::Counting(_)))
    }

    /// Ends a countdown without a zero.
    pub(crate) fn stop_counting(&mut self) {
        self.zero = self.zero.filter(|_| !self.counting());
    }

    pub(crate) fn rotation(&self) -> Quat {
        let Some(TrackingEvent { pose, .. }) = self.aim.latest else {
            return Quat::IDENTITY;
        };
        Quat::from_mat3(&Mat3::from_cols(
            axis(&pose, 0),
            axis(&pose, 1),
            axis(&pose, 2),
        ))
    }
}

fn near_screen(tracking: &TrackingEvent) -> bool {
    let near = -VIEW_MARGIN..=1.0 + VIEW_MARGIN;
    near.contains(&tracking.aimpoint.x) && near.contains(&tracking.aimpoint.y)
}

/// The device's own X, Y or Z axis: right, up, or back toward the shooter.
fn axis(pose: &Pose, index: usize) -> Vec3 {
    let axis = pose.rotation.column(index);
    Vec3::new(axis[0], axis[1], axis[2])
}

/// A calibrated screen: center in the frame poses use, and size, in meters.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Glass {
    pub(crate) center: Vec3,
    pub(crate) size: Vec2,
}

impl Glass {
    fn new(info: &ScreenInfo) -> Option<Self> {
        // Corners are top left, top right, bottom left and bottom right, with y downward.
        let [tl, tr, bl, br] = info.bounds.map(|corner| Vec2::new(corner.x, -corner.y));
        let size = Vec2::new(tl.distance(tr), tl.distance(bl));
        let center = ((tl + tr + bl + br) / 4.0).extend(0.0);
        (size.min_element() > 0.01).then_some(Self { center, size })
    }

    /// The part of the screen that the window covers.
    fn within(self, pane: Pane) -> Self {
        let Pane::Part(part) = pane else { return self };
        let off = (part.center() - 0.5) * self.size;
        Self {
            center: self.center + Vec3::new(off.x, -off.y, 0.0),
            size: self.size * part.size(),
        }
    }

    /// A point `up` and `back` from the start of the player's sight line, in meters along the
    /// gun's own axes. The result is in world units.
    fn beside_sights(self, tracking: &TrackingEvent, up: f32, back: f32) -> Vec3 {
        let pose = &tracking.aim_pose;
        let start = pose.translation;
        let sights = Vec3::new(start.x, start.y, start.z);
        let at = sights + axis(pose, 1) * up + axis(pose, 2) * back;
        (at - self.center) * (WIDTH / self.size.x)
    }

    fn tracer_start(self, tracking: &TrackingEvent) -> Vec3 {
        let side = axis(&tracking.aim_pose, 2).x * TRACER_SIDE * WIDTH / self.size.x;
        self.beside_sights(tracking, -TRACER_DROP, TRACER_BACK) + Vec3::X * side
    }

    /// While someone aims, their eye is behind the sights on the sight line, `reach` meters away.
    fn eye(self, tracking: &TrackingEvent, reach: f32) -> Vec3 {
        self.beside_sights(tracking, 0.0, reach)
    }
}

#[derive(Resource, Debug, Default)]
pub(crate) struct Hub {
    pub(crate) desktop: Desktop,
    /// Every screen by id, `None` while it is not calibrated.
    screens: [Option<Glass>; ScreenId::COUNT],
    pub(crate) target: Target,
    /// The last screen the game played on. It stays in play while it is calibrated, also after
    /// the hub restarts.
    held: Option<ScreenId>,
    /// The screen that aims and shots count on. `None` also while the player is asked.
    chosen: Option<ScreenId>,
    /// The window's part of the chosen screen.
    pub(crate) glass: Option<Glass>,
    pub(crate) pane: Pane,
    pub(crate) trackers: Vec<Tracker>,
    /// Names in the order people connected. Scores outlive a connection, and so do the name and
    /// color on them.
    players: Vec<(Uuid, String)>,
}

impl Hub {
    pub(crate) fn online(&self) -> bool {
        self.desktop == Desktop::Connected
    }

    /// Starts over when Odyssey Desktop comes or goes. Players keep their seats.
    fn follow(&mut self, desktop: Desktop) {
        if self.desktop != desktop {
            *self = Self {
                desktop,
                held: self.held,
                pane: self.pane,
                players: std::mem::take(&mut self.players),
                ..default()
            };
        }
    }

    /// Takes the trackers from the connected devices.
    fn set_devices(&mut self, devices: &[Device]) {
        let listed = |uuid| devices.iter().any(|d| d.uuid == uuid && is_tracker(d));
        self.trackers.retain(|tracker| listed(tracker.uuid));
        for device in devices.iter().filter(|device| is_tracker(device)) {
            self.seat_player(device.uuid, device.name());
            let known = self.trackers.iter().position(|t| t.uuid == device.uuid);
            let index = known.unwrap_or_else(|| {
                self.trackers.push(Tracker::new(device.uuid));
                self.trackers.len() - 1
            });
            let tracker = &mut self.trackers[index];
            tracker.wireless = device.events_transport == EventsTransport::Bluetooth;
            tracker.gate = device.gate;
        }
    }

    /// Takes the calibrated screens. Any other screen isn't calibrated.
    fn set_screens(&mut self, infos: &[ScreenInfo]) {
        self.screens = [None; ScreenId::COUNT];
        for info in infos {
            if let Some(screen) = self.screens.get_mut(info.id.index()) {
                *screen = Glass::new(info);
            }
        }
    }

    pub(crate) fn calibrated(&self) -> [bool; ScreenId::COUNT] {
        self.screens.map(|screen| screen.is_some())
    }

    /// Reports whether there is more than one screen to choose from.
    pub(crate) fn several_screens(&self) -> bool {
        self.screens.iter().flatten().count() > 1
    }

    /// Whether the game has played on a screen since it started.
    pub(crate) const fn had_screen(&self) -> bool {
        self.held.is_some()
    }

    /// Calibrates the screens `ids` after a game on the screen `held`.
    #[cfg(test)]
    pub(crate) fn calibrate(&mut self, ids: &[ScreenId], held: Option<ScreenId>) {
        for id in ids {
            self.screens[id.index()] = Some(Glass {
                center: Vec3::ZERO,
                size: Vec2::ONE,
            });
        }
        self.held = held;
    }

    /// Takes the player's choice of screen.
    pub(crate) fn play_on(&mut self, id: ScreenId) {
        self.held = Some(id);
    }

    /// Picks the screen again. A change drops every aim, because it was on another screen.
    /// While the player is `asked`, no aim or shot can be trusted.
    fn retarget(&mut self, argument: Option<ScreenId>, saved: Option<ScreenId>, asked: bool) {
        self.target = target(argument, self.held, saved, self.calibrated());
        if let Target::Screen(id) = self.target {
            self.held = Some(id);
        }
        let chosen = match self.target {
            Target::Screen(id) if !asked => Some(id),
            _ => None,
        };
        self.glass = chosen
            .and_then(|id| self.screens[id.index()])
            .map(|glass| glass.within(self.pane));
        if chosen == self.chosen {
            return;
        }
        info!("playing on screen id {:?}", chosen.map(ScreenId::get));
        self.chosen = chosen;
        for tracker in &mut self.trackers {
            tracker.aim = Aim::default();
        }
    }

    fn on_screen(&self, tracking: &TrackingEvent) -> bool {
        self.chosen == Some(tracking.screen_id)
    }

    pub(crate) fn tracker(&mut self, uuid: Uuid) -> Option<&mut Tracker> {
        self.trackers.iter_mut().find(|t| t.uuid == uuid)
    }

    /// Notes how a zero ended. The answer to an earlier request does not end a new countdown.
    fn zeroed(&mut self, uuid: Uuid, worked: bool) {
        if let Some(tracker) = self.tracker(uuid).filter(|tracker| !tracker.counting()) {
            tracker.zero = Some(Zero::Ended { worked, since: 0.0 });
        }
    }

    /// Takes a report. One for another screen means the tracker is not aimed at this one.
    fn track(&mut self, uuid: Uuid, tracking: TrackingEvent) {
        let on_screen = self.on_screen(&tracking);
        let chosen = self.chosen.is_some();
        let Some(tracker) = self.tracker(uuid) else {
            return;
        };
        if on_screen {
            tracker.rate += 1.0;
            tracker.aim.track(tracking);
        } else {
            tracker.aim.elsewhere = chosen;
        }
    }

    /// Where in the window the tracker aims.
    pub(crate) fn aim(&self, tracker: &Tracker) -> Option<Vec2> {
        self.in_window(&tracker.aimed()?)
    }

    fn in_window(&self, tracking: &TrackingEvent) -> Option<Vec2> {
        let TrackingEvent { aimpoint, .. } = tracking;
        self.pane.aim(Vec2::new(aimpoint.x, aimpoint.y))
    }

    /// The shot to play, unless the tracker was aimed at another screen when it fired.
    fn shot(&mut self, uuid: Uuid, aimed: &TrackingEvent) -> Option<Shot> {
        if !self.on_screen(aimed) {
            return None;
        }
        let aim = self.in_window(aimed)?;
        let mut ago = 0.0;
        if let Some(tracker) = self.tracker(uuid) {
            tracker.shots += 1;
            // Some reports carry no time.
            let latest = tracker.aim.latest.filter(|now| now.timestamp != 0);
            ago = latest.map_or(0.0, |now| seconds_since(aimed.timestamp, now.timestamp));
        }
        Some(Shot {
            shooter: Shooter::Tracker(uuid),
            aim,
            from: self.glass.map(|glass| glass.tracer_start(aimed)),
            ago,
        })
    }

    /// The trackers that can play on this screen. One that has aimed at another screen for a while
    /// plays over there. No aim or shot counts while the game has no screen, or while nobody knows
    /// where on it the window is.
    fn able(&self) -> impl Iterator<Item = &Tracker> {
        let playable = self.chosen.is_some() && self.pane != Pane::Unknown;
        let trackers = self.trackers.iter().filter(move |_| playable);
        trackers
            .filter(|tracker| tracker.ready() && (!tracker.aim.elsewhere || tracker.aim.stays()))
    }

    /// The trackers that play on this screen, from their first aim at it.
    fn here(&self) -> impl Iterator<Item = &Tracker> {
        self.able().filter(|tracker| tracker.aim.plays())
    }

    /// The camera and the choice of targets both follow this. It depends on who plays here,
    /// not on who aims at this moment.
    pub(crate) fn view(&self, settings: &Settings) -> View {
        let mut here = self.here();
        match (here.next(), here.next()) {
            (None, _) => View::Keyboard,
            (Some(tracker), None)
                if !settings.mouse_player && settings.window_effect > 0 && self.glass.is_some() =>
            {
                View::Tracker(tracker.uuid)
            }
            _ => View::Still,
        }
    }

    /// Everyone who can play now. The mouse is a player only if the setting says so, also when
    /// nobody else can play.
    pub(crate) fn present(&self, settings: &Settings) -> Vec<Shooter> {
        with_mouse(self.here(), settings)
    }

    /// Everyone who can play as soon as they aim at this screen.
    pub(crate) fn invited(&self, settings: &Settings) -> Vec<Shooter> {
        with_mouse(self.able(), settings)
    }

    /// The apparent size of things for the farthest player.
    pub(crate) fn sight(&self) -> Option<Sight> {
        let distances = self.here().filter_map(|t| Some(t.aim.latest?.distance));
        let farthest = distances.filter(|distance| *distance > 0.0);
        Some(Sight {
            width: self.glass?.size.x,
            farthest: farthest.max_by(f32::total_cmp)?,
        })
    }

    /// The only tracker, if the view follows it and it aimed near the screen recently.
    fn viewer(&self, settings: &Settings) -> Option<(Glass, TrackingEvent)> {
        let View::Tracker(uuid) = self.view(settings) else {
            return None;
        };
        let tracker = self.trackers.iter().find(|tracker| tracker.uuid == uuid);
        let recent = tracker.filter(|tracker| tracker.aim.stays())?;
        self.glass.zip(recent.aim.latest)
    }

    /// Distance of the first player's sights from the screen, in meters. While nobody plays, it is
    /// that of the last one who did, so that the view stays where it is.
    pub(crate) fn standing(&self) -> Option<f32> {
        let aimed = self.able().filter(|tracker| tracker.aim.latest.is_some());
        let last = aimed.min_by(|a, b| a.aim.away.total_cmp(&b.aim.away));
        let latest = self.here().next().or(last)?.aim.latest?;
        Some(latest.aim_pose.translation.z)
    }

    /// Eye and slack for a range, in world units. With true size it has the real distance, also
    /// when the view stays centered for a group. `None` holds the view where it is.
    fn range_eye(&self, settings: &Settings, true_size: bool, lean: f32) -> (Option<Vec3>, f32) {
        let known = self.glass.zip(self.standing()).filter(|_| true_size);
        let Some((glass, standing)) = known else {
            let alone = f32::from(u8::from(self.view(settings) == View::Keyboard));
            return (
                Some(RANGE_EYE + Vec3::X * KEYBOARD_LEAN * lean * alone),
                0.0,
            );
        };
        let unit = glass.size.x / WIDTH;
        let reach = settings.eye_distance as f32 / 100.0;
        let slack = VIEW_SLACK * standing / unit;
        let centered = Vec3::new(0.0, RANGE_EYE.y, (standing + reach) / unit);
        let eye = match self.viewer(settings) {
            Some((_, tracking)) if !near_screen(&tracking) => return (None, slack),
            Some((glass, tracking)) => {
                let eye = glass.eye(&tracking, reach);
                let strength = settings.window_effect as f32 / 100.0;
                centered.with_z(eye.z).lerp(eye, strength)
            }
            None => centered,
        };
        let lowest = Vec3::new(f32::MIN, RANGE_LOWEST / unit, 0.2);
        (Some(eye.max(lowest)), slack)
    }

    /// The point to draw the scene from. `lean` is the keyboard's, from -1 to 1. `None` holds the
    /// view where it is.
    fn eye(&self, settings: &Settings, lean: f32) -> Option<Vec3> {
        if self.view(settings) == View::Keyboard {
            return Some(DESIGN_EYE + Vec3::X * KEYBOARD_LEAN * lean);
        }
        let Some((glass, tracking)) = self.viewer(settings) else {
            return Some(DESIGN_EYE);
        };
        near_screen(&tracking).then(|| {
            let eye = glass.eye(&tracking, settings.eye_distance as f32 / 100.0);
            DESIGN_EYE.lerp(eye, settings.window_effect as f32 / 100.0)
        })
    }

    /// Slack of the view in world units.
    fn slack(&self, settings: &Settings) -> f32 {
        self.viewer(settings).map_or(0.0, |(glass, tracking)| {
            let meters = VIEW_SLACK * tracking.distance;
            meters * WIDTH / glass.size.x * settings.window_effect as f32 / 100.0
        })
    }

    fn seat(&self, uuid: Uuid) -> Option<usize> {
        self.players.iter().position(|(player, _)| *player == uuid)
    }

    fn seat_player(&mut self, uuid: Uuid, name: &str) {
        match self.seat(uuid) {
            Some(seat) => name.clone_into(&mut self.players[seat].1),
            None => self.players.push((uuid, name.to_owned())),
        }
    }

    pub(crate) fn color(&self, shooter: Shooter) -> Color {
        let seat = match shooter {
            Shooter::Mouse if self.players.is_empty() => 0,
            Shooter::Mouse => return theme::MOUSE,
            Shooter::Tracker(uuid) => self.seat(uuid).unwrap_or_default(),
        };
        theme::PLAYERS[seat % theme::PLAYERS.len()]
    }

    /// The tracker's name, numbered if an earlier one has the same name.
    pub(crate) fn name(&self, shooter: Shooter) -> String {
        let Shooter::Tracker(uuid) = shooter else {
            return "Mouse".into();
        };
        let seat = self.seat(uuid).unwrap_or_default();
        let Some((_, name)) = self.players.get(seat).filter(|(_, name)| !name.is_empty()) else {
            return format!("Player {}", seat + 1);
        };
        match self.players[..seat]
            .iter()
            .filter(|(_, other)| other == name)
            .count()
        {
            0 => name.clone(),
            earlier => format!("{name} {}", earlier + 1),
        }
    }
}

/// The people behind `trackers`, and the mouse if the settings make it a player.
fn with_mouse<'a>(
    trackers: impl Iterator<Item = &'a Tracker>,
    settings: &Settings,
) -> Vec<Shooter> {
    let mouse = settings.mouse_player.then_some(Shooter::Mouse);
    let trackers = trackers.map(|tracker| Shooter::Tracker(tracker.uuid));
    trackers.chain(mouse).collect()
}

/// The page, the game, or the range that is open.
#[derive(Resource, Default)]
struct Page {
    /// Real seconds since it opened.
    open: f32,
}

impl Page {
    /// Whether the player saw it long enough before the shot to mean it.
    fn takes(&self, shot: &Shot) -> bool {
        self.open - shot.ago > SETTLE
    }
}

#[derive(Resource, Debug, Default)]
pub(crate) struct Mouse {
    aim: Option<Vec2>,
    /// Seconds since it moved.
    idle: f32,
}

/// The current aims. `mouse_plays` keeps the mouse's aim up while it is still.
pub(crate) fn aims(hub: &Hub, mouse: &Mouse, mouse_plays: bool) -> Vec<(Shooter, Vec2)> {
    let trackers = hub.trackers.iter();
    let mut aims: Vec<_> = trackers
        .filter_map(|tracker| Some((Shooter::Tracker(tracker.uuid), hub.aim(tracker)?)))
        .collect();
    if let Some(aim) = mouse.aim.filter(|_| mouse_plays || mouse.idle < 2.0) {
        aims.push((Shooter::Mouse, aim));
    }
    aims
}

/// The current aims of the people who play now.
pub(crate) fn playing_aims(hub: &Hub, mouse: &Mouse, settings: &Settings) -> Vec<(Shooter, Vec2)> {
    let mouse_plays = settings.mouse_player;
    let mut aims = aims(hub, mouse, mouse_plays);
    aims.retain(|(shooter, _)| *shooter != Shooter::Mouse || mouse_plays);
    aims
}

/// Reads the trackers and the mouse at the start of a frame. What uses a shot in `PreUpdate` runs
/// after this.
#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct ReadInput;

pub(crate) struct PlayersPlugin;

impl Plugin for PlayersPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<Hub>()
            .init_resource::<Mouse>()
            .init_resource::<Page>()
            .init_resource::<Eye>()
            .add_message::<Shot>()
            .add_systems(
                PreUpdate,
                (place_window, (read_hub, read_mouse), move_eye)
                    .chain()
                    .in_set(ReadInput)
                    .after(bevy::input::InputSystems),
            )
            .add_systems(
                StateTransition,
                open_page
                    .after(StateTransitionSystems::EnterSchedules)
                    .run_if(state_changed::<Screen>),
            );
    }
}

/// The click that chose a game in the menu must not fire in the game too.
fn open_page(mut page: ResMut<Page>, mut shots: ResMut<Messages<Shot>>) {
    page.open = 0.0;
    shots.clear();
}

/// Finds the part of the screen that the window covers. The calibrated screen is the whole
/// display.
fn place_window(
    // The windows of winit are only there on the main thread.
    _main: NonSendMarker,
    window: Single<(Entity, &Window, Option<&OnMonitor>)>,
    monitors: Query<&Monitor>,
    mut hub: ResMut<Hub>,
) {
    let (entity, window, monitor) = window.into_inner();
    let pane = if window.mode == WindowMode::Windowed {
        let corner = WINIT_WINDOWS.with_borrow(|windows| {
            let at = windows.get_window(entity)?.inner_position().ok()?;
            Some(Vec2::new(at.x as f32, at.y as f32))
        });
        let monitor = monitor.and_then(|on| monitors.get(on.0).ok());
        corner
            .zip(monitor)
            .map_or(Pane::Unknown, |(corner, monitor)| {
                let origin = monitor.physical_position.as_vec2();
                let size = Vec2::new(
                    monitor.physical_width as f32,
                    monitor.physical_height as f32,
                );
                Pane::new(
                    Rect::from_corners(corner, corner + window.physical_size().as_vec2()),
                    Rect::from_corners(origin, origin + size),
                )
            })
    } else {
        Pane::Whole
    };
    if hub.pane != pane {
        hub.pane = pane;
    }
}

fn read_hub(
    mut link: Option<ResMut<Link>>,
    // An aim gets older while a game waits.
    time: Res<Time<Real>>,
    arguments: Res<Arguments>,
    settings: Res<Settings>,
    screen: Res<State<Screen>>,
    mut hub: ResMut<Hub>,
    mut page: ResMut<Page>,
    mut shots: MessageWriter<Shot>,
) {
    if let Some(Link(session)) = link.as_deref_mut() {
        session.update();
        hub.follow(session.desktop());
        hub.set_screens(session.screens());
    }
    let asked = *screen.get() == Screen::Choose;
    hub.retarget(arguments.screen, settings.screen, asked);
    let seconds = time.delta_secs();
    page.open += seconds;
    for tracker in &mut hub.trackers {
        tracker.aim.pass(seconds);
        tracker.rate -= tracker.rate * seconds.min(1.0);
        if let Some(Zero::Ended { since, .. }) = &mut tracker.zero {
            *since += seconds;
        }
    }
    let Some(Link(session)) = link.as_deref_mut() else {
        return;
    };
    hub.set_devices(session.devices());
    for device in session.devices() {
        for tracking in session.new_aims(device.uuid) {
            hub.track(device.uuid, *tracking);
        }
    }
    while let Some(event) = session.next_event() {
        match event {
            SessionEvent::Shot { device, aim } => {
                let shot = aim.and_then(|aimed| hub.shot(device, &aimed));
                let shot = shot.filter(|shot| page.takes(shot));
                let screen = aim.map(|aimed| aimed.screen_id.get());
                let counted = shot.is_some();
                debug!("shot from {device:02x?} on screen id {screen:?}, counted: {counted}");
                if let Some(shot) = shot {
                    shots.write(shot);
                }
            }
            SessionEvent::Zeroed { device, worked } => hub.zeroed(device, worked),
            SessionEvent::ZeroSaved { .. } | SessionEvent::Battery { .. } => {}
        }
    }
}

fn read_mouse(
    window: Single<&Window>,
    buttons: Res<ButtonInput<MouseButton>>,
    time: Res<Time>,
    mut mouse: ResMut<Mouse>,
    mut shots: MessageWriter<Shot>,
) {
    let aim = window
        .cursor_position()
        .map(|cursor| cursor / window.size());
    mouse.idle = if aim == mouse.aim {
        mouse.idle + time.delta_secs()
    } else {
        0.0
    };
    mouse.aim = aim;
    if let Some(aim) = aim.filter(|_| buttons.just_pressed(MouseButton::Left)) {
        shots.write(Shot {
            shooter: Shooter::Mouse,
            aim,
            from: None,
            ago: 0.0,
        });
    }
}

fn move_eye(
    hub: Res<Hub>,
    settings: Res<Settings>,
    keys: Res<ButtonInput<KeyCode>>,
    time: Res<Time>,
    screen: Res<State<Screen>>,
    round: Option<Res<Round>>,
    range: Res<Range>,
    window: Single<&Window>,
    mut eye: ResMut<Eye>,
) {
    let held = |key| f32::from(u8::from(keys.pressed(key)));
    let lean = held(KeyCode::KeyD) - held(KeyCode::KeyA);
    let steady = round.is_some_and(|round| round.mode() == Mode::Steady);
    let ((wanted, slack), unit) = match *screen.get() {
        Screen::Shotgun if hub.glass.zip(hub.standing()).is_none() => {
            ((Some(shotgun::EYE), 0.0), RANGE_UNIT)
        }
        shown @ (Screen::Range | Screen::Shotgun) => {
            let mut settings = settings.clone();
            let mut true_size = range.true_size;
            if shown == Screen::Shotgun {
                // A target far away would leave a small screen when the player is not in front of
                // its middle.
                (true_size, settings.window_effect) = (true, 0);
            }
            let glass = hub.glass.filter(|_| true_size);
            let unit = glass.map_or(RANGE_UNIT, |glass| glass.size.x / WIDTH);
            (hub.range_eye(&settings, true_size, lean), unit)
        }
        Screen::Playing if steady => ((Some(DESIGN_EYE), 0.0), 1.0),
        shown => {
            let eye = hub.eye(&settings, lean).map(|eye| {
                if shown == Screen::Dungeon {
                    within_room(eye, aspect(&window))
                } else {
                    within_lagoon(eye)
                }
            });
            ((eye, hub.slack(&settings)), 1.0)
        }
    };
    if (eye.unit - unit).abs() > 1e-6 {
        *eye = Eye::at(wanted.unwrap_or(RANGE_EYE), unit);
    } else if let Some(wanted) = wanted {
        eye.follow(wanted, slack, time.delta_secs());
    }
}

#[cfg(test)]
pub(crate) mod tests;
