//! Which calibrated screens a tracker can mistake for each other, and which marker to move to fix it.
//!
//! A tracker knows a screen only by where its six markers are. It fits every screen it is on to what
//! its camera sees, so two screens are safe together only when neither ever fits the other's picture.
//! That is checked here with the tracker's own matcher (`odyssey-cv`), from many places in front of
//! the screen. The size of a screen doesn't help: a larger one farther away gives the same picture.

use std::collections::VecDeque;

use nalgebra::{Matrix3, Point2, Rotation3, UnitVector3, Vector3};
use odyssey_autocalib::placement::tracker_order;
use odyssey_common::{ScreenCalibration, ScreenId};
use odyssey_cv::foveated::identify_markers_from_screen_calibration;
use odyssey_hub_common::config::{CalibratedScreens, ScreenGroups};
use parking_lot::Mutex;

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
    pub screen: ScreenId,
    /// The first screen it looks like.
    pub like: ScreenId,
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
        .map(|(id, screen)| (id, screen.marker_power))
        .collect();
    let mut pairs = Vec::new();
    for (index, (a, first)) in calibrations.iter().enumerate() {
        for (b, second) in calibrations.iter().skip(index + 1) {
            // A tracker holds one exposure, so it never looks for both kinds of markers.
            if first.marker_power == second.marker_power && look_alike(first, second) {
                pairs.push((a, b));
            }
        }
    }
    CalibratedScreens::new(powers, pairs)
}

/// The screens to change so that a tracker can use every screen that should go together. Each fix
/// also keeps the screen different from all the others, with the fixes before it made.
pub(crate) fn look_alikes(groups: &ScreenGroups, calibrations: &Calibrations) -> Vec<LookAlike> {
    static LAST: Mutex<Option<(ScreenPairs, Calibrations, Vec<LookAlike>)>> = Mutex::new(None);
    type ScreenPairs = Vec<(ScreenId, ScreenId)>;

    let pairs = groups.kept_apart(&calibrated_screens(calibrations));
    if pairs.is_empty() {
        return Vec::new();
    }
    let mut last = LAST.lock();
    if let Some((known, screens, answer)) = &*last
        && *known == pairs
        && screens == calibrations
    {
        return answer.clone();
    }
    let mut fixed: Vec<(ScreenId, Screen)> = calibrations
        .iter()
        .map(|(id, screen)| (id, screen.clone()))
        .collect();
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
    if let Some((_, alike)) = KNOWN.lock().iter().find(|(other, _)| *other == key) {
        return *alike;
    }
    let alike = key[0] == key[1] || can_mistake(a, b) || can_mistake(b, a);
    let mut known = KNOWN.lock();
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
mod tests;
