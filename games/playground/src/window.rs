//! The window effect: the screen is a pane of glass, and the scene is drawn for the point the
//! player's eyes are at.

use bevy::camera::{CameraProjection, SubCameraView};
use bevy::math::Vec3A;
use bevy::prelude::*;

/// Every scene is laid out for a screen this wide. Real screens are scaled to it, so the
/// composition is the same on a monitor and on a projector.
pub(crate) const WIDTH: f32 = 1.6;
pub(crate) const NEAR: f32 = 0.05;
const FAR: f32 = 400.0;
/// The eye the scene is composed for: two screen heights back, looking slightly down.
pub(crate) const DESIGN_EYE: Vec3 = Vec3::new(0.0, 0.08, 2.0);

/// Rate at which the average of the measured eye follows it.
const FOLLOW: f32 = 7.0;
/// Seconds the view takes to glide to the eye.
const GLIDE: f32 = 0.25;
/// A glide ends when this share of the slack is left.
const SETTLED: f32 = 0.2;

/// Limits of the view in the lagoon. Past them the scene would show its edges.
const REACH_MIN: Vec3 = Vec3::new(-1.1, -0.2, 0.9);
const REACH_MAX: Vec3 = Vec3::new(1.1, 0.75, 4.5);

/// Width of the window as a share of its height. The scenes divide by it, and a minimized window can
/// have no width, so it is never close to 0.
pub(crate) fn aspect(window: &Window) -> f32 {
    (window.width() / window.height().max(1.0)).max(0.1)
}

/// The point the scene is drawn for, in world units. It rests while the measured eye stays within
/// a slack distance, because tracking noise would otherwise shake the whole scene. When the player
/// moves farther, it glides after them.
#[derive(Resource, Debug, Clone, Copy)]
pub(crate) struct Eye {
    pub(crate) position: Vec3,
    /// Scene units per world unit. The lagoon is built in world units and the ranges in meters.
    pub(crate) unit: f32,
    average: Vec3,
    velocity: Vec3,
    gliding: bool,
}

impl Default for Eye {
    fn default() -> Self {
        Self::at(DESIGN_EYE, 1.0)
    }
}

impl Eye {
    pub(crate) const fn at(position: Vec3, unit: f32) -> Self {
        Self {
            position,
            unit,
            average: position,
            velocity: Vec3::ZERO,
            gliding: false,
        }
    }

    /// The same point in scene units.
    pub(crate) fn in_scene(&self) -> Vec3 {
        self.position * self.unit
    }

    /// Where the point `at` of the scene shows, as a fraction of the screen from its top-left
    /// corner.
    pub(crate) fn sees(&self, at: Vec3, aspect: f32) -> Vec2 {
        let from = self.in_scene();
        let glass = from + (at - from) * (from.z / (from.z - at.z));
        screen_point(glass / self.unit, aspect)
    }

    pub(crate) fn follow(&mut self, goal: Vec3, slack: f32, seconds: f32) {
        self.average = self.average.lerp(goal, 1.0 - (-FOLLOW * seconds).exp());
        let away = self.position.distance(self.average);
        self.gliding = away > slack || (self.gliding && away > slack * SETTLED);
        if !self.gliding {
            self.velocity = Vec3::ZERO;
            return;
        }
        // A critically damped spring, which starts and stops without a jerk.
        let stiffness = 2.0 / GLIDE;
        let decay = (-stiffness * seconds).exp();
        let offset = self.position - self.average;
        let push = (self.velocity + offset * stiffness) * seconds;
        self.position = self.average + (offset + push) * decay;
        self.velocity = (self.velocity - push * stiffness) * decay;
    }
}

pub(crate) fn within_lagoon(eye: Vec3) -> Vec3 {
    eye.clamp(REACH_MIN, REACH_MAX)
}

/// Distances from the glass and from the middle of the screen, in meters, of what players shoot at in
/// a dark room and what the view must not leave behind: a roach on a wall, the floor under the
/// nearest creature, and the raised key of the jailer.
const ROOM_SIDE: (f32, f32) = (6.0, 2.36);
const ROOM_FLOOR: (f32, f32) = (4.4, 1.25);
const ROOM_TOP: (f32, f32) = (6.4, 1.55);

/// Keeps everything that players have to shoot on the screen. Farther from the glass, or beside its
/// middle, they would see less of the room.
pub(crate) fn within_room(eye: Vec3, aspect: f32) -> Vec3 {
    let half = Vec2::new(WIDTH, WIDTH / aspect) / 2.0;
    // A wide window is low, and shows as much of the floor only from closer.
    let farthest = DESIGN_EYE.z * (16.0 / 9.0 / aspect).min(1.0);
    let z = eye.z.max(REACH_MIN.z).min(farthest);
    let reach = |half: f32, (away, needed): (f32, f32)| half - z * (needed - half) / away;
    let side = reach(half.x, ROOM_SIDE);
    // Not `clamp`, which panics if a very wide window leaves no room between the two.
    let y = eye
        .y
        .max(-reach(half.y, ROOM_FLOOR))
        .min(reach(half.y, ROOM_TOP));
    Vec3::new(eye.x.clamp(-side, side), y, z)
}

/// The part of the screen that the window covers. Trackers aim at the screen, and the game is laid
/// out in the window.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(crate) enum Pane {
    #[default]
    Whole,
    /// In fractions of the screen from its top-left corner.
    Part(Rect),
    /// Wayland doesn't tell where a window is, so nobody knows where in it a tracker aims.
    Unknown,
}

impl Pane {
    /// Both in physical pixels of the desktop.
    pub(crate) fn new(window: Rect, screen: Rect) -> Self {
        if window.is_empty() || screen.is_empty() {
            return Self::Unknown;
        }
        let part = |corner: Vec2| (corner - screen.min) / screen.size();
        Self::Part(Rect::from_corners(part(window.min), part(window.max)))
    }

    /// An aim at the screen as a fraction of the window.
    pub(crate) fn aim(self, aim: Vec2) -> Option<Vec2> {
        match self {
            Self::Whole => Some(aim),
            Self::Part(part) => Some((aim - part.min) / part.size()),
            Self::Unknown => None,
        }
    }

    /// The center of the window as an aim at the screen.
    pub(crate) fn center(self) -> Option<Vec2> {
        match self {
            Self::Whole => Some(Vec2::splat(0.5)),
            Self::Part(part) => Some(part.center()),
            Self::Unknown => None,
        }
    }
}

/// The point on the glass at `aim`, a fraction of the screen from its top-left corner.
pub(crate) fn glass_point(aim: Vec2, aspect: f32) -> Vec3 {
    Vec3::new((aim.x - 0.5) * WIDTH, (0.5 - aim.y) * WIDTH / aspect, 0.0)
}

/// Inverse of [`glass_point`].
pub(crate) fn screen_point(glass: Vec3, aspect: f32) -> Vec2 {
    Vec2::new(0.5 + glass.x / WIDTH, 0.5 - glass.y * aspect / WIDTH)
}

/// The frustum from the eye through the four edges of the screen. The camera must face straight
/// at the glass, never at what the player looks at.
#[derive(Debug, Clone)]
pub(crate) struct WindowProjection {
    pub(crate) eye: Vec3,
    pub(crate) aspect: f32,
}

impl WindowProjection {
    /// Left, right, bottom and top of the frustum at `distance` in front of the eye.
    fn edges(&self, distance: f32) -> [f32; 4] {
        let half = Vec2::new(WIDTH, WIDTH / self.aspect) / 2.0;
        let k = distance / self.eye.z;
        [
            (-half.x - self.eye.x) * k,
            (half.x - self.eye.x) * k,
            (-half.y - self.eye.y) * k,
            (half.y - self.eye.y) * k,
        ]
    }
}

impl CameraProjection for WindowProjection {
    fn get_clip_from_view(&self) -> Mat4 {
        let [l, r, b, t] = self.edges(NEAR);
        // Infinite reversed depth, as Bevy's own perspective projection.
        Mat4::from_cols(
            Vec4::new(2.0 * NEAR / (r - l), 0.0, 0.0, 0.0),
            Vec4::new(0.0, 2.0 * NEAR / (t - b), 0.0, 0.0),
            Vec4::new((r + l) / (r - l), (t + b) / (t - b), 0.0, -1.0),
            Vec4::new(0.0, 0.0, NEAR, 0.0),
        )
    }

    fn get_clip_from_view_for_sub(&self, _: &SubCameraView) -> Mat4 {
        self.get_clip_from_view()
    }

    fn update(&mut self, width: f32, height: f32) {
        self.aspect = width / height;
    }

    fn far(&self) -> f32 {
        FAR
    }

    fn get_frustum_corners(&self, z_near: f32, z_far: f32) -> [Vec3A; 8] {
        let corners = |z: f32| {
            let [l, r, b, t] = self.edges(z.abs());
            [[r, b, z], [r, t, z], [l, t, z], [l, b, z]].map(Vec3A::from)
        };
        let ([a, b, c, d], [e, f, g, h]) = (corners(z_near), corners(z_far));
        [a, b, c, d, e, f, g, h]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn project(eye: Vec3, point: Vec3) -> Vec2 {
        let clip = WindowProjection {
            eye,
            aspect: 16.0 / 9.0,
        }
        .get_clip_from_view()
            * (point - eye).extend(1.0);
        clip.truncate().truncate() / clip.w
    }

    #[test]
    fn a_point_on_the_glass_never_moves_on_the_screen() {
        for eye in [
            DESIGN_EYE,
            Vec3::new(-0.9, 0.5, 1.1),
            Vec3::new(1.0, -0.1, 4.0),
        ] {
            for aim in [
                Vec2::ZERO,
                Vec2::ONE,
                Vec2::new(0.5, 0.5),
                Vec2::new(0.2, 0.9),
            ] {
                let ndc = project(eye, glass_point(aim, 16.0 / 9.0));
                let want = Vec2::new(aim.x * 2.0 - 1.0, 1.0 - aim.y * 2.0);
                assert!(ndc.distance(want) < 1e-5, "{eye} {aim}: {ndc}");
            }
        }
    }

    #[test]
    fn a_point_shows_where_the_eye_sees_it_through_the_glass() {
        let aspect = 16.0 / 9.0;
        for unit in [1.0, 2.5] {
            let eye = Eye::at(Vec3::new(-0.4, 0.3, 1.5), unit);
            for aim in [Vec2::new(0.2, 0.9), Vec2::splat(0.5), Vec2::new(1.3, -0.2)] {
                let glass = glass_point(aim, aspect) * unit;
                for along in [0.5, 1.0, 4.0] {
                    let at = eye.in_scene().lerp(glass, along);
                    let shown = eye.sees(at, aspect);
                    assert!(shown.distance(aim) < 1e-4, "{unit} {aim} {along}: {shown}");
                }
            }
        }
    }

    #[test]
    fn a_minimized_window_still_has_a_shape() {
        for (width, height, want) in [
            (1600, 900, 16.0 / 9.0),
            (900, 1600, 9.0 / 16.0),
            (0, 0, 0.1),
            (0, 900, 0.1),
            (1600, 0, 1600.0),
        ] {
            let window = Window {
                resolution: (width, height).into(),
                ..default()
            };
            let shape = aspect(&window);
            assert!((shape - want).abs() < 1e-5, "{width}x{height}: {shape}");
        }
    }

    #[test]
    fn an_aim_at_the_screen_lands_in_the_window() {
        let screen = Rect::new(1920.0, 0.0, 3840.0, 1080.0);
        let pane = Pane::new(Rect::new(2400.0, 270.0, 3360.0, 810.0), screen);
        for (aim, at) in [
            (Vec2::new(0.25, 0.25), Vec2::ZERO),
            (Vec2::new(0.75, 0.75), Vec2::ONE),
            (Vec2::ZERO, Vec2::splat(-0.5)),
        ] {
            assert!(pane.aim(aim).unwrap().distance(at) < 1e-5, "{aim}");
        }
        let corner = Pane::new(Rect::new(1920.0, 0.0, 2880.0, 540.0), screen);
        let center = corner.center().unwrap();
        assert!(center.distance(Vec2::splat(0.25)) < 1e-5, "{center}");
        assert!(corner.aim(center).unwrap().distance(Vec2::splat(0.5)) < 1e-5);
        assert_eq!(Pane::new(Rect::default(), screen), Pane::Unknown);
    }

    #[test]
    fn far_points_move_with_the_player() {
        let far = Vec3::new(0.0, 0.0, -20.0);
        let step = project(Vec3::new(0.4, 0.0, 2.0), far) - project(Vec3::new(0.0, 0.0, 2.0), far);
        assert!(step.x > 0.4, "{step}");
    }

    #[test]
    fn the_view_never_reaches_the_glass() {
        let mut eye = Eye::default();
        for _ in 0..500 {
            eye.follow(within_lagoon(Vec3::new(9.0, 9.0, 0.0)), 0.0, 0.016);
        }
        assert!(
            eye.position.distance(Vec3::new(1.1, 0.75, 0.9)) < 1e-3,
            "{}",
            eye.position
        );
    }

    #[test]
    fn the_view_rests_through_noise_and_follows_a_lean() {
        const SLACK: f32 = 0.08;
        let mut eye = Eye::default();
        for frame in 0..600 {
            let noise = Vec3::X * 0.15 * (frame as f32 * 1.7).sin();
            eye.follow(DESIGN_EYE + noise, SLACK, 1.0 / 60.0);
        }
        assert_eq!(eye.position, DESIGN_EYE);

        let leaned = DESIGN_EYE + Vec3::X * 0.25;
        let mut fastest = 0.0_f32;
        for _ in 0..60 {
            let before = eye.position;
            eye.follow(leaned, SLACK, 1.0 / 60.0);
            fastest = fastest.max(eye.position.distance(before));
        }
        assert!(eye.position.distance(leaned) < SLACK * 0.5, "{eye:?}");
        assert!(fastest < 0.03, "the view jumped {fastest}");

        let resting = eye.position;
        for _ in 0..60 {
            eye.follow(leaned + Vec3::Y * 0.05, SLACK, 1.0 / 60.0);
        }
        assert_eq!(eye.position, resting);
    }
}
