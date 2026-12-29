//! How a model is turned and where it lands in a picture.

use super::devices::Part;
use super::mesh::Vec3;
use super::render::Camera;

/// Farthest a dragged view tips up or down, short of looking straight along the vertical.
pub(in crate::components) const MAX_PITCH: f32 = 1.4;

/// The way the drawing is turned, in radians.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(in crate::components) struct View {
    pub(in crate::components) yaw: f32,
    pub(in crate::components) pitch: f32,
}

impl Default for View {
    /// From the shooter's left, a little ahead and above, where the window of the ATS shows.
    fn default() -> Self {
        Self {
            yaw: 2.05,
            pitch: 0.24,
        }
    }
}

impl View {
    /// Turns the view with a drag of `dx`, `dy` pixels, as if it held the drawing.
    pub(in crate::components) fn turned(self, dx: f32, dy: f32) -> Self {
        const RADIANS_PER_PX: f32 = 0.012;
        Self {
            yaw: (self.yaw + dx * RADIANS_PER_PX).rem_euclid(std::f32::consts::TAU),
            pitch: (self.pitch + dy * RADIANS_PER_PX).clamp(-MAX_PITCH, MAX_PITCH),
        }
    }

    pub(in crate::components) fn axes(self) -> [Vec3; 3] {
        let (sy, cy) = self.yaw.sin_cos();
        let (sp, cp) = self.pitch.sin_cos();
        [
            [cy, 0.0, -sy],
            [-sp * sy, cp, -sp * cy],
            [cp * sy, sp, cp * cy],
        ]
    }
}

/// Fits `parts` into a picture of `size`, in the middle, with `room` left free on each side.
pub(in crate::components) fn fitted(
    parts: &[Part],
    view: View,
    size: [f32; 2],
    room: f32,
) -> Camera {
    let points = parts
        .iter()
        .flat_map(|part| part.skin.iter().flatten())
        .map(|corner| corner.at);
    let mut camera = Camera {
        axes: view.axes(),
        middle: bounds(points.clone()).map(|[low, high]| low.midpoint(high)),
        scale: 1.0,
        center: [0.0; 2],
    };
    let [across, down, _] = bounds(points.map(|point| camera.project(point)));
    let [width, height] = size;
    camera.scale = ((width - 2.0 * room) / (across[1] - across[0]))
        .min((height - 2.0 * room) / (down[1] - down[0]));
    camera.center = [
        width / 2.0 - across[0].midpoint(across[1]) * camera.scale,
        height / 2.0 - down[0].midpoint(down[1]) * camera.scale,
    ];
    camera
}

pub(in crate::components) fn bounds(points: impl Iterator<Item = Vec3>) -> [[f32; 2]; 3] {
    points.fold([[f32::MAX, f32::MIN]; 3], |bounds, point| {
        std::array::from_fn(|axis| {
            [
                bounds[axis][0].min(point[axis]),
                bounds[axis][1].max(point[axis]),
            ]
        })
    })
}
