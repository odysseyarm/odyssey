//! Which calibrated screens a tracker can mistake for each other, and which marker to move to fix it.
//!
//! A tracker knows a screen only by where its six markers are. It fits every screen it is on to what
//! its camera sees, so two screens are safe together only when neither ever fits the other's picture.
//! That is checked here with the tracker's own matcher (`odyssey-cv`), from many places in front of
//! the screen. The size of a screen doesn't help: a larger one farther away gives the same picture.

use std::collections::VecDeque;
use std::sync::Mutex;

use nalgebra::{Matrix3, Point2, Rotation3, UnitVector3, Vector3};
use odyssey_autocalib::placement::tracker_order;
use odyssey_common::ScreenCalibration;
use odyssey_cv::foveated::identify_markers_from_screen_calibration;
use odyssey_hub_common::config::{CalibratedScreens, ScreenGroups};

use crate::screen_watch::Calibrations;

/// Where the camera stands in front of the markers. Distances are in multiples of the markers'
/// extent. Sideways and up are in multiples of the distance.
const DISTANCES: [f64; 4] = [0.9, 1.3, 1.9, 2.8];
const SIDEWAYS: [f64; 9] = [-1.0, -0.75, -0.5, -0.25, 0.0, 0.25, 0.5, 0.75, 1.0];
const UP: [f64; 5] = [-0.5, -0.25, 0.0, 0.25, 0.5];

/// How far a marker may have to move, in multiples of the picture's width, shortest first.
const MOVES: [f64; 9] = [0.15, 0.175, 0.2, 0.225, 0.25, 0.275, 0.3, 0.325, 0.35];
/// Nobody places a marker exactly, so a move also has to work when it ends up this much shorter or
/// longer.
const PLACING_ERROR: f64 = 0.1;
/// Markers stay this far apart, in multiples of the picture's width. A marker case needs the room.
const MIN_SPACING: f64 = 0.08;
/// A marker this close to two edges, in multiples of the picture's width, can slide along either.
const CORNER: f64 = 0.1;

/// Every answer to keep. Six screens have fifteen pairs.
const REMEMBERED: usize = 64;

type Screen = ScreenCalibration<f32>;

/// A screen that looks like an earlier one to a tracker that should be able to use both.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct LookAlike {
    pub screen: u8,
    /// The first screen it looks like.
    pub like: u8,
    /// `None` when no single marker makes the difference.
    pub fix: Option<MarkerMove>,
}

/// Moving one marker of a screen along the edge it is on.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct MarkerMove {
    /// Its index in the calibration.
    pub marker: usize,
    /// Where it goes, in the screen's plane, in meters.
    pub to: Point2<f64>,
    pub distance_m: f64,
}

/// The calibrated screens and which of them look alike.
pub(crate) fn calibrated_screens(calibrations: &Calibrations) -> CalibratedScreens {
    let powers = calibrations
        .iter()
        .map(|(id, screen)| (*id, screen.marker_power))
        .collect();
    let mut pairs = Vec::new();
    for (index, (a, first)) in calibrations.iter().enumerate() {
        for (b, second) in &calibrations[index + 1..] {
            // A tracker holds one exposure, so it never looks for both kinds of markers.
            if first.marker_power == second.marker_power && look_alike(first, second) {
                pairs.push((*a, *b));
            }
        }
    }
    CalibratedScreens::new(powers, pairs)
}

/// The screens to change so that a tracker can use every screen that should go together. Each fix
/// also keeps the screen different from all the others, with the fixes before it made.
pub(crate) fn look_alikes(groups: &ScreenGroups, calibrations: &Calibrations) -> Vec<LookAlike> {
    static LAST: Mutex<Option<(ScreenPairs, Calibrations, Vec<LookAlike>)>> = Mutex::new(None);
    type ScreenPairs = Vec<(u8, u8)>;

    let pairs = groups.kept_apart(&calibrated_screens(calibrations));
    if pairs.is_empty() {
        return Vec::new();
    }
    let mut last = LAST
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some((known, screens, answer)) = &*last
        && *known == pairs
        && screens == calibrations
    {
        return answer.clone();
    }
    let mut fixed = calibrations.clone();
    let mut answer: Vec<LookAlike> = Vec::new();
    for index in 0..fixed.len() {
        let (screen, calibration) = fixed[index].clone();
        let Some((like, _)) = pairs.iter().find(|(_, second)| *second == screen) else {
            continue;
        };
        let others: Vec<&Screen> = fixed
            .iter()
            .filter(|(id, other)| {
                *id != screen && other.marker_power == calibration.marker_power
                    // A later one that changes too will be compared with this one then.
                    && (*id < screen || pairs.iter().all(|(_, second)| second != id))
            })
            .map(|(_, other)| other)
            .collect();
        let found = find_move(&calibration, &others);
        if let Some((_, moved)) = &found {
            fixed[index].1 = moved.clone();
        }
        answer.push(LookAlike {
            screen,
            like: *like,
            fix: found.map(|(fix, _)| fix),
        });
    }
    *last = Some((pairs, calibrations.clone(), answer.clone()));
    answer
}

/// Whether a tracker can take one screen for the other.
fn look_alike(a: &Screen, b: &Screen) -> bool {
    static KNOWN: Mutex<VecDeque<([Layout; 2], bool)>> = Mutex::new(VecDeque::new());

    let key = [Layout::of(a), Layout::of(b)];
    let known = || {
        KNOWN
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    };
    if let Some((_, alike)) = known().iter().find(|(other, _)| *other == key) {
        return *alike;
    }
    let alike = key[0] == key[1] || can_mistake(a, b) || can_mistake(b, a);
    let mut known = known();
    if known.len() == REMEMBERED {
        known.pop_front();
    }
    known.push_back((key, alike));
    alike
}

/// All that a tracker knows a screen by.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Layout {
    markers: [nalgebra::Point3<f32>; odyssey_common::MARKER_PATTERN_LEN],
    rotation: nalgebra::UnitQuaternion<f32>,
}

impl Layout {
    const fn of(screen: &Screen) -> Self {
        Self {
            markers: screen.object_points,
            rotation: screen.rotation,
        }
    }
}

/// Whether the tracker finds `other` in what its camera sees of `shown`, from anywhere in front of
/// it.
fn can_mistake(shown: &Screen, other: &Screen) -> bool {
    let markers = shown.object_points.map(|p| p.coords.cast::<f64>());
    let center = markers.iter().sum::<Vector3<f64>>() / markers.len() as f64;
    let extent = 2.0
        * markers
            .iter()
            .map(|marker| (marker - center).norm())
            .fold(0.0, f64::max);
    let down = shown.rotation.cast::<f64>() * Vector3::y();
    DISTANCES.iter().any(|distance| {
        SIDEWAYS.iter().any(|x| {
            UP.iter().any(|y| {
                // The screen's plane has x to the right and y down as someone in front of it sees
                // it, so they are at negative z.
                let camera = center + Vector3::new(*x, *y, -1.0) * (distance * extent);
                sees(&markers, camera, center, down).is_some_and(|(seen, gravity)| {
                    identify_markers_from_screen_calibration(&seen, gravity, other, 0.0).is_some()
                })
            })
        })
    })
}

/// The markers and gravity in the picture of a camera that is held level and points at `target`.
fn sees(
    markers: &[Vector3<f64>],
    camera: Vector3<f64>,
    target: Vector3<f64>,
    down: Vector3<f64>,
) -> Option<(Vec<Point2<f32>>, UnitVector3<f32>)> {
    let forward = (target - camera).try_normalize(1e-6)?;
    let right = down.cross(&forward).try_normalize(1e-6)?;
    let to_camera = Rotation3::from_matrix_unchecked(
        Matrix3::from_columns(&[right, forward.cross(&right), forward]).transpose(),
    );
    let seen = markers
        .iter()
        .map(|marker| {
            let at = to_camera * (marker - camera);
            (at.z > 0.0).then(|| Point2::new((at.x / at.z) as f32, (at.y / at.z) as f32))
        })
        .collect::<Option<_>>()?;
    Some((
        seen,
        UnitVector3::try_new((to_camera * down).cast::<f32>(), 1e-6)?,
    ))
}

/// The shortest move of one marker that makes `screen` different from all `others`, and the screen
/// after it.
fn find_move(screen: &Screen, others: &[&Screen]) -> Option<(MarkerMove, Screen)> {
    let (width, _) = screen.picture_size()?;
    let width = f64::from(width);
    let slides = slides(screen)?;
    MOVES.iter().find_map(|distance| {
        let distance_m = distance * width;
        slides.iter().find_map(|&(marker, along)| {
            let at = |distance_m: f64| moved(screen, marker, along * distance_m, width);
            let there = at(distance_m)?;
            let works = [there.clone(), at(distance_m * (1.0 - PLACING_ERROR))?, {
                at(distance_m * (1.0 + PLACING_ERROR))?
            }]
            .iter()
            .all(|screen| others.iter().all(|other| !look_alike(screen, other)));
            let from = screen.object_points[marker].xy().cast::<f64>();
            works.then(|| {
                let to = from + along * distance_m;
                let fix = MarkerMove {
                    marker,
                    to,
                    distance_m,
                };
                (fix, there)
            })
        })
    })
}

/// Which markers can slide where: along the nearest edge of the picture, in both directions.
fn slides(screen: &Screen) -> Option<Vec<(usize, nalgebra::Vector2<f64>)>> {
    let corners = screen.bounds()?;
    let top_left = corners.top_left.cast::<f64>();
    let across = corners.top_right.cast() - top_left;
    let down = corners.bottom_left.cast() - top_left;
    let (width, height) = (across.norm(), down.norm());
    let mut slides = Vec::new();
    for (marker, point) in screen.object_points.iter().enumerate() {
        let from_corner = point.xy().cast::<f64>() - top_left;
        let (x, y) = (
            from_corner.dot(&across) / width,
            from_corner.dot(&down) / height,
        );
        let to_side = x.abs().min((width - x).abs());
        let to_top_or_bottom = y.abs().min((height - y).abs());
        let near = CORNER * width;
        let corner = to_side < near && to_top_or_bottom < near;
        if corner || to_top_or_bottom <= to_side {
            slides.extend([(marker, across / width), (marker, -across / width)]);
        }
        if corner || to_side < to_top_or_bottom {
            slides.extend([(marker, down / height), (marker, -down / height)]);
        }
    }
    Some(slides)
}

/// `screen` with one marker elsewhere, in the order the tracker needs. `None` when the marker would
/// be past the outermost ones or too close to another, or the screen couldn't be calibrated then.
fn moved(screen: &Screen, marker: usize, by: nalgebra::Vector2<f64>, width: f64) -> Option<Screen> {
    let mut markers = screen.object_points.map(|p| p.xy().cast::<f64>());
    let to = markers[marker] + by;
    let [low, high] = [f64::min, f64::max].map(|pick| {
        let start = screen
            .bounds()
            .map(|corners| corners.points().map(nalgebra::OPoint::cast::<f64>));
        let corners = start.into_iter().flatten();
        corners
            .chain(markers)
            .reduce(|a, b| Point2::new(pick(a.x, b.x), pick(a.y, b.y)))
            .unwrap_or(to)
    });
    let inside = to.x >= low.x && to.x <= high.x && to.y >= low.y && to.y <= high.y;
    let free = markers
        .iter()
        .enumerate()
        .all(|(other, at)| other == marker || (at - to).norm() >= MIN_SPACING * width);
    if !inside || !free {
        return None;
    }
    markers[marker] = to;
    let order = tracker_order(&markers).ok()?.order;
    let mut moved = screen.clone();
    let mut points = screen.object_points;
    points[marker].coords.x = to.x as f32;
    points[marker].coords.y = to.y as f32;
    moved.object_points = order.map(|n| points[n]);
    Some(moved)
}

#[cfg(test)]
mod tests {
    use nalgebra::{Point3, UnitQuaternion};
    use odyssey_common::MarkerPower;
    use odyssey_cv::foveated::identify_markers;

    use super::*;

    type Places = [[f64; 2]; 6];

    /// Marker positions in multiples of the picture's width and height.
    const EDGES: Places = [
        [0.2, 0.0],
        [0.5, 0.0],
        [0.8, 0.0],
        [0.2, 1.0],
        [0.5, 1.0],
        [0.8, 1.0],
    ];
    const TOP_AND_SIDES: Places = [
        [0.22, -0.04],
        [0.52, -0.03],
        [0.80, -0.04],
        [1.01, 0.08],
        [1.02, 0.42],
        [-0.02, 0.38],
    ];
    const TV: [f64; 2] = [1.22, 0.69];
    const PROJECTOR: [f64; 2] = [2.21, 1.25];

    fn screen(places: Places, [width, height]: [f64; 2]) -> Screen {
        let markers = places.map(|[x, y]| Point2::new(x * width, y * height));
        let order = tracker_order(&markers).unwrap().order;
        Screen {
            rotation: UnitQuaternion::identity(),
            homography: Matrix3::new_nonuniform_scaling(&nalgebra::Vector2::new(
                1.0 / width as f32,
                1.0 / height as f32,
            )),
            object_points: order
                .map(|n| Point3::new(markers[n].x as f32, markers[n].y as f32, 0.0)),
            marker_power: MarkerPower::Low,
            surface: None,
        }
    }

    fn numbered(screens: impl IntoIterator<Item = Screen>) -> Calibrations {
        (0..).zip(screens).collect()
    }

    fn found(screens: &Calibrations) -> Vec<LookAlike> {
        look_alikes(&ScreenGroups::default(), screens)
    }

    #[test]
    fn the_same_arrangement_looks_alike_on_any_screen() {
        let tv = screen(EDGES, TV);
        for (name, size) in [
            ("the same", TV),
            ("larger", PROJECTOR),
            ("16:10", [2.2, 1.375]),
            ("4:3", [2.0, 1.5]),
            ("21:9", [0.8, 0.335]),
        ] {
            assert!(look_alike(&tv, &screen(EDGES, size)), "{name}");
            assert!(look_alike(&screen(EDGES, size), &tv), "{name}");
        }
        assert!(!look_alike(&tv, &screen(TOP_AND_SIDES, PROJECTOR)));
        // A few centimeters are too little to be sure.
        let mut nudged = EDGES;
        nudged[1][0] += 0.05;
        assert!(look_alike(&tv, &screen(nudged, TV)));
    }

    #[test]
    fn a_tilted_screen_still_looks_like_itself() {
        let mut tilted = screen(EDGES, TV);
        tilted.rotation = UnitQuaternion::from_euler_angles(0.3, 0.0, 0.0);
        let mut larger = screen(EDGES, PROJECTOR);
        larger.rotation = tilted.rotation;
        assert!(look_alike(&tilted, &larger));
    }

    #[test]
    fn six_different_screens_are_all_fine() {
        let sizes = [TV, PROJECTOR, [1.0, 0.56], TV, [2.0, 1.12], TV];
        let places: [Places; 6] = [
            EDGES,
            [
                [0.2, 0.0],
                [0.35, 0.0],
                [0.8, 0.0],
                [0.2, 1.0],
                [0.65, 1.0],
                [0.8, 1.0],
            ],
            [
                [0.2, 0.0],
                [0.65, 0.0],
                [0.8, 0.0],
                [0.2, 1.0],
                [0.5, 0.7],
                [0.8, 1.0],
            ],
            [
                [0.2, 0.0],
                [0.5, 0.0],
                [0.8, 0.0],
                [0.2, 0.6],
                [0.5, 1.0],
                [0.8, 0.6],
            ],
            [
                [0.2, 0.0],
                [0.35, 0.0],
                [0.8, 0.0],
                [0.2, 1.0],
                [0.4, 0.6],
                [0.8, 0.6],
            ],
            [
                [0.2, 0.0],
                [0.65, 0.0],
                [0.8, 0.0],
                [0.2, 0.6],
                [0.65, 1.0],
                [0.8, 1.0],
            ],
        ];
        let screens = numbered(places.into_iter().zip(sizes).map(|(p, s)| screen(p, s)));
        assert_eq!(calibrated_screens(&screens).look_alikes(), []);
        assert_eq!(found(&screens), []);
    }

    #[test]
    fn only_screens_that_one_tracker_would_use_are_compared() {
        let mut high = screen(EDGES, PROJECTOR);
        high.marker_power = MarkerPower::High;
        assert_eq!(found(&numbered([screen(EDGES, TV), high])), []);
    }

    /// Makes the moves that were suggested.
    fn fixed(mut screens: Calibrations) -> Calibrations {
        for LookAlike { screen, fix, .. } in found(&screens) {
            let fix = fix.expect("one marker is enough");
            let (_, calibration) = screens.iter_mut().find(|(id, _)| *id == screen).unwrap();
            let marker = calibration.object_points[fix.marker].xy().cast::<f64>();
            assert!(((fix.to - marker).norm() - fix.distance_m).abs() < 1e-6);
            let (width, _) = calibration.picture_size().unwrap();
            *calibration = moved(calibration, fix.marker, fix.to - marker, width.into()).unwrap();
        }
        screens
    }

    #[test]
    fn the_suggested_moves_make_every_screen_different() {
        for (screens, change) in [
            (
                vec![screen(EDGES, TV), screen(EDGES, PROJECTOR)],
                vec![(1, 0)],
            ),
            (
                vec![screen(TOP_AND_SIDES, TV), screen(TOP_AND_SIDES, TV)],
                vec![(1, 0)],
            ),
            (
                vec![screen(EDGES, TV), screen(EDGES, TV), screen(EDGES, TV)],
                vec![(1, 0), (2, 0)],
            ),
        ] {
            let screens = numbered(screens);
            let asked: Vec<_> = found(&screens)
                .iter()
                .map(|found| (found.screen, found.like))
                .collect();
            assert_eq!(asked, change);
            assert_eq!(calibrated_screens(&fixed(screens)).look_alikes(), []);
        }
    }

    /// The check has to hold for the noise of a real camera, not only for perfect pictures.
    #[test]
    fn a_tracker_names_the_right_screen_after_the_move() {
        let screens = fixed(numbered([screen(EDGES, TV), screen(EDGES, PROJECTOR)]));
        let mut random = 1_u64;
        let mut noise = move || {
            // xorshift64, spread evenly over -1..1.
            random ^= random << 13;
            random ^= random >> 7;
            random ^= random << 17;
            (random >> 11) as f64 / (1_u64 << 52) as f64 - 1.0
        };
        let mut named = 0;
        for turn in 0..2_000 {
            let (id, shown) = &screens[turn % 2];
            let markers = shown.object_points.map(|p| p.coords.cast::<f64>());
            let center = markers.iter().sum::<Vector3<f64>>() / 6.0;
            let distance =
                (1.0 + 1.0 * (noise() + 1.0)) * 2.0 * f64::from(shown.picture_size().unwrap().0);
            let camera = center + Vector3::new(noise(), 0.5 * noise(), -1.0) * distance * 0.5;
            let Some((mut seen, gravity)) = sees(&markers, camera, center, Vector3::y()) else {
                continue;
            };
            for point in &mut seen {
                point.x += (0.002 * noise()) as f32;
                point.y += (0.002 * noise()) as f32;
            }
            if let Some((_, _, screen)) = identify_markers(&seen, gravity, &screens) {
                assert_eq!(screen, *id, "seen from {camera}");
                named += 1;
            }
        }
        assert!(named > 1_900, "only {named} of 2000 were recognized");
    }
}
