//! How the model is turned and where it lands in the picture.
//!
//! Everything is in millimeters from the sights: x to the right, y down and z toward the screen.

use super::model::{ATS_FRONT, MEASURE_Z, measures, mount};
use crate::components::art::devices::{Part, ats};
use crate::components::art::mesh::Vec3;
use crate::components::art::render::{Camera, Inks, Pixel, render};
use crate::components::art::view::{View, bounds};

/// Everything a picture depends on.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Shot {
    /// The middle of the ATS lens, right of and below the sights.
    pub(super) tracker: [f32; 2],
    pub(super) view: View,
    pub(super) inks: Inks,
    /// Size on the page, and pixels to each of its units.
    pub(super) size: [f32; 2],
    pub(super) density: f32,
}

pub(super) struct Picture {
    pub(super) pixels: Vec<Pixel>,
    /// Where to write the distances across and down.
    pub(super) labels: [[f32; 2]; 2],
}

impl Shot {
    pub(super) fn take(&self, pistol: &[Part], samples: usize) -> Picture {
        let mut rest = ats(self.tracker, ATS_FRONT);
        rest.extend(mount(self.tracker));
        rest.extend(measures(self.tracker));
        let camera = self.camera(pistol.iter().chain(&rest));
        let [x, y] = self.tracker;
        let label = |point: Vec3| {
            let [x, y, _] = camera.project(point);
            [x, y]
        };
        Picture {
            labels: [
                label([x / 2.0, 0.0, MEASURE_Z]),
                label([x, y / 2.0, MEASURE_Z]),
            ],
            pixels: render(
                pistol.iter().chain(&rest),
                &camera,
                &self.inks,
                self.size,
                self.density,
                samples,
            ),
        }
    }

    /// Fits the model and centers it. The scale stays within a narrow band as the view turns, so
    /// the pistol doesn't jump at the viewer when it is seen end on.
    fn camera<'a>(&self, parts: impl Iterator<Item = &'a Part> + Clone) -> Camera {
        /// Keeps the outline off the edge.
        const ROOM: f32 = 0.93;
        const BAND: f32 = 1.25;
        const LABEL_ROOM: f32 = 44.0;
        let points = parts
            .flat_map(|part| part.skin.iter().flatten())
            .map(|corner| corner.at);
        let middle = bounds(points.clone()).map(|[low, high]| low.midpoint(high));
        // The farthest from the vertical axis, and from the middle height.
        let (reach, rise) = points
            .clone()
            .fold((0.0_f32, 0.0_f32), |(reach, rise), [x, y, z]| {
                (
                    reach.max((x - middle[0]).hypot(z - middle[2])),
                    rise.max((y - middle[1]).abs()),
                )
            });
        let [width, height] = self.size;
        let (sin, cos) = self.view.pitch.sin_cos();
        let tall = rise * cos + reach * sin.abs();
        let from_every_side = (width / (2.0 * reach)).min(height / (2.0 * tall));
        let mut camera = Camera {
            axes: self.view.axes(),
            middle,
            scale: 1.0,
            center: [0.0; 2],
        };
        let [across, down, _] = bounds(points.map(|point| camera.project(point)));
        // How far to the side the distances are, from -1 to 1. Their labels go outside them.
        let [measured, _, _] = camera.project([self.tracker[0], 0.0, MEASURE_Z]);
        let half = (across[1] - across[0]) / 2.0;
        let aside = ((measured - across[0] - half) / half).clamp(-1.0, 1.0) * LABEL_ROOM;
        let from_here = ((width - aside.abs()) / (2.0 * half)).min(height / (down[1] - down[0]));
        camera.scale = ROOM * from_here.min(from_every_side * BAND);
        camera.center = [
            (width - aside) / 2.0 - across[0].midpoint(across[1]) * camera.scale,
            height / 2.0 - down[0].midpoint(down[1]) * camera.scale,
        ];
        camera
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::components::art::render::Color;
    use crate::components::art::view::MAX_PITCH;
    use crate::components::sight_offset::model::pistol;

    const RED: Color = [1.0, 0.0, 0.0];
    const GREEN: Color = [0.0, 1.0, 0.0];

    /// Everything black on white, but for the glass and the distances.
    fn shot(tracker: [f32; 2], yaw: f32, pitch: f32) -> Shot {
        let dark = [0.0; 3];
        Shot {
            tracker,
            view: View { yaw, pitch },
            inks: Inks {
                background: Some([1.0; 3]),
                outline: dark,
                line: 1.0,
                rim: 0.0,
                sheen: 0.12,
                slide: dark,
                frame: dark,
                grip: dark,
                recess: dark,
                tracker: dark,
                screw: dark,
                glass: RED,
                sight_line: dark,
                measure: GREEN,
            },
            size: [280.0, 200.0],
            density: 1.0,
        }
    }

    #[test]
    fn from_behind_the_tracker_is_on_its_own_side_and_height() {
        let pistol = pistol();
        let labels = |tracker| shot(tracker, 0.0, 0.0).take(&pistol, 1).labels;
        let [across, down] = labels([-18.0, 72.0]);
        assert!(down[0] < across[0], "left of the sights stays left");
        assert!(down[1] > across[1], "below the sights stays below");
        let [across, down] = labels([14.0, -20.0]);
        assert!(down[0] > across[0]);
        assert!(down[1] < across[1]);
    }

    #[test]
    fn the_lens_shows_from_the_front_only() {
        let pistol = pistol();
        let glass = |yaw| {
            shot([0.0, 63.5], yaw, 0.2)
                .take(&pistol, 1)
                .pixels
                .iter()
                .filter(|color| color[0] > color[1] + 0.2)
                .count()
        };
        assert_eq!(glass(0.6), 0);
        assert!(glass(3.7) > 20);
    }

    #[test]
    fn every_offset_fits_from_every_side() {
        let pistol = pistol();
        for tracker in [[0.0, 63.5], [-300.0, 300.0]] {
            for step in 0..4_u8 {
                for pitch in [-MAX_PITCH, 0.3, MAX_PITCH] {
                    let shot = shot(tracker, f32::from(step) * 1.6, pitch);
                    let pixels = shot.take(&pistol, 1).pixels;
                    let [width, height] = shot.size.map(|side| side as usize);
                    let edge = (0..width)
                        .flat_map(|x| [x, x + (height - 1) * width])
                        .chain((0..height).flat_map(|y| [y * width, y * width + width - 1]));
                    for at in edge {
                        assert_eq!(pixels[at], [1.0; 4], "{tracker:?} {step} {pitch}");
                    }
                }
            }
        }
    }

    #[test]
    fn a_drag_turns_the_view_and_stops_before_it_flips() {
        let turned = View::default().turned(50.0, 10_000.0);
        assert!(turned.yaw > View::default().yaw);
        assert!((turned.pitch - MAX_PITCH).abs() < 1e-6);
    }
}
