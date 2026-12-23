//! The players. The mouse and every tracker give the same two things, an aim and shots, so
//! nothing else in the game asks where they came from.

use bevy::prelude::*;
use odyssey_hub_common::ScreenInfo;
use odyssey_hub_common::device::{DeviceGate, EventsTransport};
use odyssey_hub_common::events::{Pose, TrackingEvent};

use crate::game::Screen;
use crate::hub::{Link, Update as HubUpdate, Uuid};
use crate::plates::Sight;
use crate::range::Range;
use crate::rules::{DESIGN_EYE, Mode, Round};
use crate::settings::Settings;
use crate::theme;
use crate::window::{Eye, WIDTH, within_lagoon};

/// A tracker that has sent no aim for this long is not aimed at the screen.
const AIM_TIMEOUT: f32 = 0.5;
/// An aim this far past an edge, as a fraction of the screen, still moves the view. The hub keeps
/// estimating a lowered gun for seconds, and the point behind it is not the player's eye.
const VIEW_MARGIN: f32 = 0.5;
/// Seconds the view holds still after the gun leaves the screen, before it returns to the center.
const VIEW_HOLD: f32 = 5.0;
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum View {
    /// The mouse plays alone, and A and D lean.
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

/// Aims are fractions of the screen from its top-left corner, and may be outside it.
#[derive(Message, Debug, Clone, Copy)]
pub(crate) struct Shot {
    pub(crate) shooter: Shooter,
    pub(crate) aim: Vec2,
    /// Start of its tracer in world units, if the gun's position is known.
    pub(crate) from: Option<Vec3>,
}

#[derive(Debug, Clone)]
pub(crate) struct Tracker {
    pub(crate) uuid: Uuid,
    pub(crate) wireless: bool,
    pub(crate) gate: DeviceGate,
    pub(crate) latest: Option<TrackingEvent>,
    /// Seconds since the last aim.
    pub(crate) silent: f32,
    /// Seconds since the last aim on or near the screen.
    away: f32,
    /// Tracking events per second, averaged.
    pub(crate) rate: f32,
    pub(crate) shots: u32,
    /// The result of the last zero, and the seconds since.
    pub(crate) zeroed: Option<(bool, f32)>,
}

impl Tracker {
    fn track(&mut self, tracking: TrackingEvent) {
        self.latest = Some(tracking);
        self.silent = 0.0;
        self.rate += 1.0;
        if near_screen(&tracking) {
            self.away = 0.0;
        }
    }

    pub(crate) fn aim(&self) -> Option<Vec2> {
        let latest = self.latest.filter(|_| self.silent < AIM_TIMEOUT)?;
        Some(Vec2::new(latest.aimpoint.x, latest.aimpoint.y))
    }

    pub(crate) fn rotation(&self) -> Quat {
        let Some(TrackingEvent { pose, .. }) = self.latest else {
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
    pub(crate) online: bool,
    pub(crate) glass: Option<Glass>,
    pub(crate) trackers: Vec<Tracker>,
    /// Names in the order people connected. Scores outlive a connection, and so do the name and
    /// color on them.
    players: Vec<(Uuid, String)>,
}

impl Hub {
    /// The mouse always works menus. In a game it is a player of its own if the setting says so,
    /// or if there is no tracker to play with.
    pub(crate) fn mouse_plays(&self, settings: &Settings) -> bool {
        settings.mouse_player || self.trackers.is_empty()
    }

    /// The camera and the choice of targets both follow this. It depends on who is connected,
    /// not on who aims at this moment.
    pub(crate) fn view(&self, settings: &Settings) -> View {
        match &self.trackers[..] {
            [] => View::Keyboard,
            [tracker]
                if !settings.mouse_player && settings.window_effect > 0 && self.glass.is_some() =>
            {
                View::Tracker(tracker.uuid)
            }
            _ => View::Still,
        }
    }

    pub(crate) fn present(&self, settings: &Settings) -> Vec<Shooter> {
        let trackers = self.trackers.iter().map(|t| Shooter::Tracker(t.uuid));
        let mouse = self.mouse_plays(settings).then_some(Shooter::Mouse);
        trackers.chain(mouse).collect()
    }

    /// The apparent size of things for the farthest player. `share` is the part of the screen's
    /// width that the window covers.
    pub(crate) fn sight(&self, share: f32) -> Option<Sight> {
        let distances = self
            .trackers
            .iter()
            .filter_map(|t| Some(t.latest?.distance));
        let farthest = distances.filter(|distance| *distance > 0.0);
        Some(Sight {
            width: self.glass?.size.x * share,
            farthest: farthest.max_by(f32::total_cmp)?,
        })
    }

    /// The only tracker, if the view follows it and it aimed near the screen recently.
    fn viewer(&self, settings: &Settings) -> Option<(Glass, TrackingEvent)> {
        let View::Tracker(uuid) = self.view(settings) else {
            return None;
        };
        let tracker = self.trackers.iter().find(|tracker| tracker.uuid == uuid);
        let recent = tracker.filter(|tracker| tracker.away < VIEW_HOLD)?;
        self.glass.zip(recent.latest)
    }

    /// Distance of the first player's sights from the screen, in meters.
    pub(crate) fn standing(&self) -> Option<f32> {
        let latest = self.trackers.iter().find_map(|tracker| tracker.latest);
        latest.map(|tracking| tracking.aim_pose.translation.z)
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
        .filter_map(|tracker| Some((Shooter::Tracker(tracker.uuid), tracker.aim()?)))
        .collect();
    if let Some(aim) = mouse.aim.filter(|_| mouse_plays || mouse.idle < 2.0) {
        aims.push((Shooter::Mouse, aim));
    }
    aims
}

pub(crate) struct PlayersPlugin;

impl Plugin for PlayersPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<Hub>()
            .init_resource::<Mouse>()
            .init_resource::<Eye>()
            .add_message::<Shot>()
            .add_systems(
                PreUpdate,
                ((read_hub, read_mouse), move_eye)
                    .chain()
                    .after(bevy::input::InputSystems),
            );
    }
}

fn read_hub(
    link: Option<Res<Link>>,
    time: Res<Time>,
    mut hub: ResMut<Hub>,
    mut shots: MessageWriter<Shot>,
) {
    let seconds = time.delta_secs();
    for tracker in &mut hub.trackers {
        tracker.silent += seconds;
        tracker.away += seconds;
        tracker.rate -= tracker.rate * seconds.min(1.0);
        if let Some((_, since)) = &mut tracker.zeroed {
            *since += seconds;
        }
    }
    for update in link.iter().flat_map(|link| link.drain()) {
        match update {
            HubUpdate::Online => hub.online = true,
            HubUpdate::Offline => {
                let players = std::mem::take(&mut hub.players);
                *hub = Hub {
                    players,
                    ..default()
                };
            }
            HubUpdate::Screen(info) => hub.glass = info.as_ref().and_then(Glass::new),
            HubUpdate::Devices(devices) => {
                hub.trackers
                    .retain(|t| devices.iter().any(|device| device.uuid == t.uuid));
                for device in devices {
                    hub.seat_player(device.uuid, device.name());
                    let known = hub.trackers.iter().position(|t| t.uuid == device.uuid);
                    let index = known.unwrap_or_else(|| {
                        hub.trackers.push(Tracker {
                            uuid: device.uuid,
                            wireless: false,
                            gate: device.gate,
                            latest: None,
                            silent: 0.0,
                            away: f32::INFINITY,
                            rate: 0.0,
                            shots: 0,
                            zeroed: None,
                        });
                        hub.trackers.len() - 1
                    });
                    let tracker = &mut hub.trackers[index];
                    tracker.wireless = device.events_transport == EventsTransport::Bluetooth;
                    tracker.gate = device.gate;
                }
            }
            HubUpdate::Zeroed(uuid, worked) => {
                if let Some(tracker) = hub.trackers.iter_mut().find(|t| t.uuid == uuid) {
                    tracker.zeroed = Some((worked, 0.0));
                }
            }
            HubUpdate::Tracking(uuid, tracking) => {
                if let Some(tracker) = hub.trackers.iter_mut().find(|t| t.uuid == uuid) {
                    tracker.track(tracking);
                }
            }
            HubUpdate::Shot(uuid, aimed) => {
                if let Some(tracker) = hub.trackers.iter_mut().find(|t| t.uuid == uuid) {
                    tracker.shots += 1;
                }
                debug!("shot from {uuid:02x?}");
                shots.write(Shot {
                    shooter: Shooter::Tracker(uuid),
                    aim: Vec2::new(aimed.aimpoint.x, aimed.aimpoint.y),
                    from: hub.glass.map(|glass| glass.tracer_start(&aimed)),
                });
            }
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
    mut eye: ResMut<Eye>,
) {
    let held = |key| f32::from(u8::from(keys.pressed(key)));
    let lean = held(KeyCode::KeyD) - held(KeyCode::KeyA);
    let steady = round.is_some_and(|round| round.mode == Mode::Steady);
    let ((wanted, slack), unit) = match *screen.get() {
        Screen::Range => {
            let glass = hub.glass.filter(|_| range.true_size);
            let unit = glass.map_or(RANGE_UNIT, |glass| glass.size.x / WIDTH);
            (hub.range_eye(&settings, range.true_size, lean), unit)
        }
        Screen::Playing if steady => ((Some(DESIGN_EYE), 0.0), 1.0),
        _ => {
            let eye = hub.eye(&settings, lean).map(within_lagoon);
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
mod tests {
    use super::*;

    /// Aims at the center of a 2 m by 1 m screen from 1 m to its right. The tracker's own pose is
    /// elsewhere, because only the sight line matters to a player.
    fn tracker(id: u8) -> Tracker {
        let pose = Pose {
            rotation: Default::default(),
            translation: Default::default(),
        };
        let mut aim_pose = pose;
        let sights = Vec3::new(2.0, -0.5, 2.0);
        let back = (sights - Vec3::new(1.0, -0.5, 0.0)).normalize();
        let axes = [Vec3::Y.cross(back), Vec3::Y, back];
        for row in 0..3 {
            aim_pose.translation[row] = sights[row];
            for (column, axis) in axes.iter().enumerate() {
                aim_pose.rotation[(row, column)] = axis[row];
            }
        }
        let mut latest = TrackingEvent {
            timestamp: 1,
            aimpoint: Default::default(),
            pose,
            aim_pose,
            distance: 2.2,
            screen_id: 0,
        };
        (latest.aimpoint.x, latest.aimpoint.y) = (0.5, 0.5);
        Tracker {
            uuid: [id; 6],
            wireless: false,
            gate: DeviceGate::None,
            latest: Some(latest),
            silent: 0.0,
            away: 0.0,
            rate: 0.0,
            shots: 0,
            zeroed: None,
        }
    }

    fn hub(trackers: Vec<Tracker>) -> Hub {
        let glass = Glass {
            center: Vec3::new(1.0, -0.5, 0.0),
            size: Vec2::new(2.0, 1.0),
        };
        Hub {
            online: true,
            glass: Some(glass),
            trackers,
            players: Vec::new(),
        }
    }

    #[test]
    fn a_player_who_leaves_keeps_their_name_and_color() {
        let mut hub = hub(vec![tracker(1), tracker(2), tracker(3)]);
        for (id, name) in [(1, "Lite"), (2, "Lite"), (3, "")] {
            hub.seat_player([id; 6], name);
        }
        let shown = |hub: &Hub| {
            [1, 2, 3].map(|id| {
                let shooter = Shooter::Tracker([id; 6]);
                (hub.name(shooter), hub.color(shooter))
            })
        };
        let before = shown(&hub);
        assert_eq!(
            before.clone().map(|(name, _)| name),
            ["Lite", "Lite 2", "Player 3"]
        );
        assert_eq!(
            before.clone().map(|(_, color)| color)[..],
            theme::PLAYERS[..3]
        );
        hub.trackers.clear();
        hub.seat_player([2; 6], "Lite");
        assert_eq!(shown(&hub), before);
    }

    #[test]
    fn the_view_follows_a_lone_player_and_nobody_else() {
        let solo = Settings::default();
        let joined = Settings {
            mouse_player: true,
            ..solo.clone()
        };
        let off = Settings {
            window_effect: 0,
            ..solo.clone()
        };
        let mut away = tracker(2);
        away.silent = 60.0;
        for (case, hub, settings, moves) in [
            ("one tracker", hub(vec![tracker(1)]), &solo, true),
            ("mouse joined", hub(vec![tracker(1)]), &joined, false),
            ("effect off", hub(vec![tracker(1)]), &off, false),
            (
                "three trackers",
                hub(vec![tracker(1), tracker(2), tracker(3)]),
                &solo,
                false,
            ),
            (
                "second tracker not aiming",
                hub(vec![tracker(1), away]),
                &solo,
                false,
            ),
        ] {
            for lean in [-1.0, 0.0, 1.0] {
                let eye = hub.eye(settings, lean).unwrap();
                assert_eq!(
                    eye.distance(DESIGN_EYE) > 0.1,
                    moves,
                    "{case}, lean {lean}: {eye}"
                );
            }
        }
        assert!(hub(vec![]).eye(&solo, 1.0).unwrap().x > 0.1);
    }

    #[test]
    fn the_view_holds_while_the_gun_is_lowered_and_then_returns_to_the_center() {
        let settings = Settings::default();
        let mut hub = hub(vec![tracker(1)]);
        let aimed = hub.trackers[0].latest.unwrap();
        let following = hub.eye(&settings, 0.0);
        assert!(following.unwrap().distance(DESIGN_EYE) > 0.1);
        for (x, y, moves) in [
            (0.5, 1.4, true),
            (0.5, 1.6, false),
            (0.5, -0.6, false),
            (1.6, 0.5, false),
            (f32::NAN, 0.5, false),
        ] {
            let mut tracking = aimed;
            (tracking.aimpoint.x, tracking.aimpoint.y) = (x, y);
            hub.trackers[0].away = 1.0;
            hub.trackers[0].track(tracking);
            assert_eq!(hub.eye(&settings, 0.0).is_some(), moves, "({x}, {y})");
            assert_eq!(hub.trackers[0].away == 0.0, moves, "({x}, {y})");
        }
        hub.trackers[0].away = VIEW_HOLD;
        assert_eq!(hub.eye(&settings, 0.0), Some(DESIGN_EYE));
        hub.trackers[0].track(aimed);
        assert_eq!(hub.eye(&settings, 0.0), following);
    }

    fn info(corners: [[f32; 2]; 4]) -> ScreenInfo {
        let mut info = ScreenInfo::default();
        for (bound, [x, y]) in info.bounds.iter_mut().zip(corners) {
            (bound.x, bound.y) = (x, y);
        }
        info
    }

    #[test]
    fn a_screen_is_centered_with_y_up() {
        let glass = Glass::new(&info([[0.0, 0.0], [2.0, 0.0], [0.0, 1.0], [2.0, 1.0]])).unwrap();
        assert_eq!(
            glass,
            Glass {
                center: Vec3::new(1.0, -0.5, 0.0),
                size: Vec2::new(2.0, 1.0)
            }
        );
    }

    #[test]
    fn the_eye_is_on_the_sight_line_and_tracers_start_below_it_on_the_players_side() {
        let glass = hub(vec![]).glass.unwrap();
        let tracking = tracker(1).latest.unwrap();
        // World units are 0.8 per meter here, and the aimpoint is the origin.
        let sights = Vec3::new(0.8, 0.0, 1.6);
        let eye = glass.eye(&tracking, 0.6);
        assert!(
            eye.distance(sights + sights.normalize() * 0.48) < 1e-5,
            "{eye}"
        );
        let start = glass.tracer_start(&tracking);
        let side = Vec3::X * sights.normalize().x * 0.2;
        let expected = sights + sights.normalize() * 0.4 - Vec3::Y * 0.048 + side;
        assert!(start.distance(expected) < 1e-5, "{start}");
    }

    #[test]
    fn an_empty_calibration_is_not_a_screen() {
        assert_eq!(Glass::new(&ScreenInfo::default()), None);
    }
}
