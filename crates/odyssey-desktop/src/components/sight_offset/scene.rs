//! The solids of the sight offset drawing and how they land on the page.
//!
//! Everything is in millimeters from the sights: x to the right, y down and z toward the screen,
//! seen from behind the shooter.

/// Farthest a dragged view tips up or down, short of looking straight along the vertical.
const MAX_PITCH: f32 = 1.4;
/// Half the size of the drawn tracker. Only its position is known, so this is a stand-in.
const TRACKER_HALF: [f32; 3] = [17.0, 13.0, 26.0];
/// How far ahead of the middle of the slide the tracker is drawn, which no calibration measures.
const TRACKER_AHEAD: f32 = 45.0;
/// Dashes of the sight line, enough to run on past the front sight.
const DASHES: u8 = 18;

/// The way the drawing is turned, in radians.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct View {
    yaw: f32,
    pitch: f32,
}

impl Default for View {
    /// From behind, a little to the left and above.
    fn default() -> Self {
        Self {
            yaw: 0.62,
            pitch: 0.38,
        }
    }
}

impl View {
    /// Turns the view with a drag of `dx`, `dy` pixels, as if it held the drawing.
    pub(super) fn turned(self, dx: f32, dy: f32) -> Self {
        const RADIANS_PER_PX: f32 = 0.012;
        Self {
            yaw: (self.yaw + dx * RADIANS_PER_PX).rem_euclid(std::f32::consts::TAU),
            pitch: (self.pitch + dy * RADIANS_PER_PX).clamp(-MAX_PITCH, MAX_PITCH),
        }
    }

    /// Rotates a direction so x points right, y down and z away from the viewer.
    fn rotate(self, [x, y, z]: [f32; 3]) -> [f32; 3] {
        let (sin, cos) = self.yaw.sin_cos();
        let (x, z) = (x * cos - z * sin, x * sin + z * cos);
        let (sin, cos) = self.pitch.sin_cos();
        [x, y * cos - z * sin, y * sin + z * cos]
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Part {
    Body,
    Sight,
    Tracker,
    Lens,
}

/// A flat side, ready to paint: its outline in pixels, and its brightness from 0 to 1.
#[derive(Debug)]
pub(super) struct Face {
    pub(super) part: Part,
    pub(super) outline: Vec<[f32; 2]>,
    pub(super) light: f32,
}

/// The drawing in pixels, farthest first.
#[derive(Debug)]
pub(super) struct Scene {
    pub(super) faces: Vec<Face>,
    /// Dashes of the line from the sights toward the screen.
    pub(super) sight_line: Vec<[[f32; 2]; 2]>,
    /// From the sights across, then down, to the middle of the tracker.
    pub(super) offset: [[f32; 2]; 3],
    /// Where to write the distances across and down.
    pub(super) labels: [[f32; 2]; 2],
}

/// Eight corners, the four of the near end (low z) first, each end clockwise from the upper left.
struct Solid {
    part: Part,
    corners: [[f32; 3]; 8],
}

impl Solid {
    fn cuboid(part: Part, low: [f32; 3], high: [f32; 3]) -> Self {
        let [x0, y0, z0] = low;
        let [x1, y1, z1] = high;
        Self {
            part,
            corners: [
                [x0, y0, z0],
                [x1, y0, z0],
                [x1, y1, z0],
                [x0, y1, z0],
                [x0, y0, z1],
                [x1, y0, z1],
                [x1, y1, z1],
                [x0, y1, z1],
            ],
        }
    }

    /// Moves the lower corners back, for a grip.
    fn slanted(mut self, back: f32) -> Self {
        for corner in [2, 3, 6, 7] {
            self.corners[corner][2] -= back;
        }
        self
    }

    fn bounds(&self) -> [[f32; 2]; 3] {
        std::array::from_fn(|axis| {
            self.corners
                .iter()
                .fold([f32::MAX, f32::MIN], |[low, high], corner| {
                    [low.min(corner[axis]), high.max(corner[axis])]
                })
        })
    }

    /// Whether `self` has to be painted before `other`. Solids that a plane separates have a
    /// certain order; ones that overlap fall back to the distance of their middles.
    fn is_behind(&self, other: &Self, view: View) -> bool {
        let (mine, theirs) = (self.bounds(), other.bounds());
        for axis in 0..3 {
            let mut along = [0.0; 3];
            along[axis] = 1.0;
            let away = view.rotate(along)[2];
            if away.abs() < 1e-3 {
                continue;
            }
            if mine[axis][0] >= theirs[axis][1] {
                return away > 0.0;
            }
            if theirs[axis][0] >= mine[axis][1] {
                return away < 0.0;
            }
        }
        let depth = |bounds: [[f32; 2]; 3]| view.rotate(bounds.map(|[a, b]| a.midpoint(b)))[2];
        depth(mine) > depth(theirs)
    }
}

fn solids([x, y]: [f32; 2]) -> Vec<Solid> {
    let [w, h, l] = TRACKER_HALF;
    vec![
        Solid::cuboid(Part::Body, [-12.0, 6.0, -95.0], [12.0, 34.0, 95.0]),
        Solid::cuboid(Part::Body, [-11.0, 34.0, -88.0], [11.0, 112.0, -46.0]).slanted(20.0),
        Solid::cuboid(Part::Sight, [-9.0, 0.0, -90.0], [-3.0, 6.0, -82.0]),
        Solid::cuboid(Part::Sight, [3.0, 0.0, -90.0], [9.0, 6.0, -82.0]),
        Solid::cuboid(Part::Sight, [-1.5, 0.0, 82.0], [1.5, 6.0, 90.0]),
        Solid::cuboid(
            Part::Tracker,
            [x - w, y - h, TRACKER_AHEAD - l],
            [x + w, y + h, TRACKER_AHEAD + l],
        ),
    ]
}

/// Orders solids farthest first. Each step takes one that has nothing left behind it, or the
/// first of a cycle.
fn paint_order(mut solids: Vec<Solid>, view: View) -> Vec<Solid> {
    let mut ordered = Vec::with_capacity(solids.len());
    while !solids.is_empty() {
        let next = (0..solids.len())
            .find(|&at| {
                (0..solids.len())
                    .all(|other| other == at || !solids[other].is_behind(&solids[at], view))
            })
            .unwrap_or(0);
        ordered.push(solids.remove(next));
    }
    ordered
}

/// Draws a tracker whose middle is `tracker` millimeters right of and below the sights into a
/// `width` by `height` picture.
pub(super) fn scene(tracker: [f32; 2], view: View, [width, height]: [f32; 2]) -> Scene {
    let solids = solids(tracker);
    let mut bounds = [[0.0_f32, 0.0_f32]; 3];
    for solid in &solids {
        for (all, own) in bounds.iter_mut().zip(solid.bounds()) {
            *all = [all[0].min(own[0]), all[1].max(own[1])];
        }
    }
    let middle = bounds.map(|[low, high]| low.midpoint(high));
    // The farthest a corner gets from the vertical axis and from the middle height, so turning
    // sideways never changes the scale and tipping changes it smoothly.
    let (reach, rise) = solids.iter().flat_map(|solid| solid.corners).fold(
        (0.0_f32, 0.0_f32),
        |(reach, rise), [x, y, z]| {
            (
                reach.max((x - middle[0]).hypot(z - middle[2])),
                rise.max((y - middle[1]).abs()),
            )
        },
    );
    let (sin, cos) = view.pitch.sin_cos();
    let tall = rise * cos + reach * sin.abs();
    let scale = 0.94 * (width / (2.0 * reach)).min(height / (2.0 * tall));
    let project = |point: [f32; 3]| {
        let [x, y, _] = view.rotate(std::array::from_fn(|axis| point[axis] - middle[axis]));
        [width / 2.0 + x * scale, height / 2.0 + y * scale]
    };

    let mut faces = Vec::new();
    for solid in paint_order(solids, view) {
        for side in [
            [0, 1, 2, 3],
            [5, 4, 7, 6],
            [4, 5, 1, 0],
            [3, 2, 6, 7],
            [4, 0, 3, 7],
            [1, 5, 6, 2],
        ] {
            let corners = side.map(|corner| solid.corners[corner]);
            faces.extend(face(solid.part, &corners, view, project));
        }
        if solid.part == Part::Tracker {
            let front = TRACKER_AHEAD + TRACKER_HALF[2];
            let rim: Vec<_> = (0..20)
                .map(|step| {
                    let (sin, cos) = (-std::f32::consts::TAU * step as f32 / 20.0).sin_cos();
                    [tracker[0] + 8.0 * cos, tracker[1] + 8.0 * sin, front]
                })
                .collect();
            faces.extend(face(Part::Lens, &rim, view, project));
        }
    }

    // The distances run to the middle of the tracker in the plane it is drawn in.
    let sights = [0.0, 0.0, TRACKER_AHEAD];
    let corner = [tracker[0], 0.0, TRACKER_AHEAD];
    let end = [tracker[0], tracker[1], TRACKER_AHEAD];
    let halfway =
        |a: [f32; 3], b: [f32; 3]| project(std::array::from_fn(|axis| a[axis].midpoint(b[axis])));
    Scene {
        faces,
        sight_line: (0..DASHES)
            .map(|dash| f32::from(dash) * 14.0 - 82.0)
            .map(|start| [start, start + 8.0].map(|z| project([0.0, 0.0, z])))
            .collect(),
        offset: [sights, corner, end].map(project),
        labels: [halfway(sights, corner), halfway(corner, end)],
    }
}

/// One side of a solid, or `None` when it faces away.
fn face(
    part: Part,
    corners: &[[f32; 3]],
    view: View,
    project: impl Fn([f32; 3]) -> [f32; 2],
) -> Option<Face> {
    // Up, behind and to the left, so the top is brightest and the three visible sides differ.
    const LIGHT: [f32; 3] = [-0.35, -0.82, -0.45];
    let edge = |a: usize, b: usize| -> [f32; 3] {
        std::array::from_fn(|axis| corners[b][axis] - corners[a][axis])
    };
    let (a, b) = (edge(0, 1), edge(1, 2));
    // Clockwise on the page, which has y down, so this points out of the solid.
    let outward = [
        b[1] * a[2] - b[2] * a[1],
        b[2] * a[0] - b[0] * a[2],
        b[0] * a[1] - b[1] * a[0],
    ];
    if view.rotate(outward)[2] >= 0.0 {
        return None;
    }
    let length = outward.iter().map(|n| n * n).sum::<f32>().sqrt();
    let toward: f32 = outward.iter().zip(LIGHT).map(|(n, l)| n * l).sum::<f32>() / length;
    Some(Face {
        part,
        outline: corners.iter().map(|corner| project(*corner)).collect(),
        light: toward.midpoint(1.0),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const SIZE: [f32; 2] = [286.0, 190.0];

    fn view(yaw: f32, pitch: f32) -> View {
        View { yaw, pitch }
    }

    #[test]
    fn from_behind_the_tracker_is_on_its_own_side_and_height() {
        let straight = view(0.0, 0.0);
        let [sights, corner, end] = scene([-18.0, 72.0], straight, SIZE).offset;
        assert!(corner[0] < sights[0], "left of the sights stays left");
        assert!((corner[1] - sights[1]).abs() < 0.01);
        assert!(end[1] > corner[1], "below the sights stays below");
        let [sights, corner, end] = scene([4.0, -10.0], straight, SIZE).offset;
        assert!(corner[0] > sights[0]);
        assert!(end[1] < corner[1]);
    }

    #[test]
    fn a_box_shows_three_sides_and_the_lens_only_from_the_front() {
        let sides = |view, part| {
            scene([0.0, 63.5], view, SIZE)
                .faces
                .iter()
                .filter(|face| face.part == part)
                .count()
        };
        assert_eq!(sides(View::default(), Part::Tracker), 3);
        assert_eq!(sides(View::default(), Part::Lens), 0);
        assert_eq!(sides(view(3.6, 0.3), Part::Lens), 1);
    }

    #[test]
    fn the_nearer_solid_is_painted_last() {
        let covers_slide = |view| {
            let order = paint_order(solids([0.0, 63.5]), view);
            let at = |part| order.iter().position(|solid| solid.part == part).unwrap();
            // The grip is the only other part of the body, and it reaches lower.
            let slide = order
                .iter()
                .position(|solid| solid.part == Part::Body && solid.bounds()[1][1] < 50.0)
                .unwrap();
            at(Part::Tracker) > slide
        };
        assert!(covers_slide(view(0.3, -1.2)), "seen from below");
        assert!(!covers_slide(view(0.3, 1.2)), "seen from above");
    }

    #[test]
    fn every_offset_fits_from_every_side() {
        for tracker in [[0.0, 63.5], [-300.0, 300.0], [300.0, -300.0], [0.0, 0.0]] {
            for yaw in 0..12 {
                for pitch in [-MAX_PITCH, 0.0, 0.38, MAX_PITCH] {
                    let scene = scene(tracker, view(yaw as f32 * 0.55, pitch), SIZE);
                    for [x, y] in scene.faces.iter().flat_map(|face| &face.outline) {
                        assert!((0.0..=SIZE[0]).contains(x), "{tracker:?} {yaw} {pitch}");
                        assert!((0.0..=SIZE[1]).contains(y), "{tracker:?} {yaw} {pitch}");
                    }
                }
            }
        }
    }

    #[test]
    fn a_drag_turns_the_view_and_stops_before_it_flips() {
        let turned = View::default().turned(50.0, 10_000.0);
        assert!(turned.yaw > View::default().yaw);
        assert_eq!(turned.pitch, MAX_PITCH);
    }
}
