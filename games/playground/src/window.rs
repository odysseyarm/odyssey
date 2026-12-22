//! The window effect: the screen is a pane of glass, and the scene is drawn for the point the
//! player's eyes are at.

use bevy::camera::{CameraProjection, SubCameraView};
use bevy::math::Vec3A;
use bevy::prelude::*;

use crate::rules::DESIGN_EYE;

/// Every scene is laid out for a screen this wide. Real screens are scaled to it, so the
/// composition is the same on a monitor and on a projector.
pub(crate) const WIDTH: f32 = 1.6;
pub(crate) const NEAR: f32 = 0.05;
const FAR: f32 = 400.0;

/// Rate at which the view follows the eye. Slower lags behind the player, faster shows jitter.
const FOLLOW: f32 = 9.0;

/// Limits of the view in the lagoon. Past them the scene would show its edges.
const REACH_MIN: Vec3 = Vec3::new(-1.1, -0.2, 0.9);
const REACH_MAX: Vec3 = Vec3::new(1.1, 0.75, 4.5);

/// The point the scene is drawn for, in world units.
#[derive(Resource, Debug, Clone, Copy)]
pub(crate) struct Eye {
    pub(crate) position: Vec3,
}

impl Default for Eye {
    fn default() -> Self {
        Self {
            position: DESIGN_EYE,
        }
    }
}

impl Eye {
    pub(crate) fn follow(&mut self, wanted: Vec3, seconds: f32) {
        let goal = wanted.clamp(REACH_MIN, REACH_MAX);
        self.position = self.position.lerp(goal, 1.0 - (-FOLLOW * seconds).exp());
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
    fn far_points_move_with_the_player() {
        let far = Vec3::new(0.0, 0.0, -20.0);
        let step = project(Vec3::new(0.4, 0.0, 2.0), far) - project(Vec3::new(0.0, 0.0, 2.0), far);
        assert!(step.x > 0.4, "{step}");
    }

    #[test]
    fn the_view_never_reaches_the_glass() {
        let mut eye = Eye::default();
        for _ in 0..500 {
            eye.follow(Vec3::new(9.0, 9.0, 0.0), 0.016);
        }
        assert!(
            eye.position.distance(Vec3::new(1.1, 0.75, 0.9)) < 1e-3,
            "{}",
            eye.position
        );
    }
}
