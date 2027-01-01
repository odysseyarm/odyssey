//! Which light in one photo is which in another, and which six of them are the markers.

use nalgebra::{DVector, Matrix3, Point2, Point3, Vector3};
use odyssey_common::MARKER_PATTERN_LEN;

use super::{
    FLUX_SD, LIGHT_MISS, MAX_DEPTH_M, MAX_DIFFERENCE, MAX_SHIFT_M, MIN_LEAD, PHOTOS_TO_MISS_ONE,
    PhoneError, TINT_SD, TINT_SD_SHARE, long_side,
};
use crate::phone::{MarkerLight, Photo};
use crate::views::{Camera, Fit, MARKER_SD_M, Marker};

/// How different from the markers a light may be to count as a hidden one, in the units of
/// [`MAX_DIFFERENCE`]. One real marker comes to about 1.
const MAX_STRANGENESS: f64 = 2.5;
/// How much the colors of two markers may differ, squared and in units of what is expected.
const MAX_COLOR_DIFFERENCE: f64 = 9.0;
/// Lights closer together than this can't both be markers, in meters. A housing is about 6 cm long.
const MIN_APART_M: f64 = 0.04;
/// Without six markers to compare a light with, this many lights must look like it.
const FEWEST_TO_COMPARE: usize = 3;

/// A light that stays in place: the point its rays meet in, and its index among each photo's
/// lights.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct MeetingPoint {
    place: Point3<f64>,
    pub(super) lights: Vec<Option<usize>>,
    /// The light's pixel in each photo that shows it. The further photos from
    /// [`MeetingPoint::look_in`] come last.
    pixels: Vec<Option<Point2<f64>>>,
    /// Mean squared miss in pixels.
    miss: f64,
}

impl MeetingPoint {
    /// Looks for the light in a further `photo`, taken by `camera`.
    pub(super) fn look_in(&mut self, photo: &Photo, camera: &Camera) {
        let expected = camera.project(&self.place);
        let miss = |light: &MarkerLight| (light.center - expected).norm();
        let nearest = photo
            .lights
            .iter()
            .min_by(|a, b| miss(a).total_cmp(&miss(b)));
        let found = nearest.filter(|light| miss(light) <= LIGHT_MISS * long_side(photo));
        self.pixels.push(found.map(|light| light.center));
    }

    pub(super) fn marker(&self) -> Marker {
        Marker {
            start: self.place,
            pixels: self.pixels.clone(),
        }
    }
}

/// The points near the glass where rays toward lights in enough of the photos meet.
pub(super) fn meeting_points(
    photos: &[Photo],
    fit: &Fit,
    unknowns: &DVector<f64>,
    height_m: f64,
) -> Vec<MeetingPoint> {
    let cameras: Vec<Camera> = (0..photos.len()).map(|i| fit.camera(i, unknowns)).collect();
    let may_miss = usize::from(photos.len() >= PHOTOS_TO_MISS_ONE);
    let needed = photos.len() - may_miss;
    let mut points = Vec::new();
    // A light missing from at most `may_miss` photos is in two of the first `may_miss + 2`.
    for a in 0..(may_miss + 2).min(photos.len()) {
        for b in 0..a {
            for (i, j) in pairs_near(photos, a, b, height_m) {
                let mut lights = vec![None; photos.len()];
                (lights[a], lights[b]) = (Some(i), Some(j));
                let point = follow(photos, &cameras, lights, None)
                    .filter(|p| p.lights.iter().flatten().count() >= needed);
                points.extend(point);
            }
        }
    }

    // One light can't be part of two points. The better supported point keeps it.
    let seen_in = |p: &MeetingPoint| p.lights.iter().flatten().count();
    points.sort_by(|p, q| seen_in(q).cmp(&seen_in(p)).then(p.miss.total_cmp(&q.miss)));
    let mut kept: Vec<MeetingPoint> = Vec::new();
    for point in points {
        let shares = |other: &MeetingPoint| {
            let pairs = other.lights.iter().zip(&point.lights);
            pairs.into_iter().any(|(a, b)| a.is_some() && a == b)
        };
        if !kept.iter().any(shares) {
            kept.push(point);
        }
    }
    kept
}

/// A light that looks like the markers and that all photos but one show.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Hidden {
    /// The photo that doesn't.
    pub(super) photo: usize,
    /// Where the light would be in it, in pixels.
    pub(super) expected: Point2<f64>,
    /// How different it is from the markers, see [`MAX_STRANGENESS`].
    strangeness: f64,
}

/// The markers that may be hidden in one photo, the likeliest first.
///
/// If `six` were picked as the markers, one of them may then be another light that took its
/// place. If not, this is why there are too few.
pub(super) fn hidden(
    photos: &[Photo],
    fit: &Fit,
    unknowns: &DVector<f64>,
    height_m: f64,
    points: &[MeetingPoint],
    six: Option<&[usize; MARKER_PATTERN_LEN]>,
) -> Vec<Hidden> {
    let cameras: Vec<Camera> = (0..photos.len()).map(|i| fit.camera(i, unknowns)).collect();
    let used = |photo: usize, light: usize| points.iter().any(|p| p.lights[photo] == Some(light));
    // How different a point is from the markers. One of the six may be the light that took a
    // marker's place, so the one it differs most from is left out. Without `six`, how different it
    // is from the points it is closest to.
    let strangeness = |point: &MeetingPoint| {
        let mut all: Vec<f64> = match six {
            Some(six) => six
                .iter()
                .map(|&i| difference(photos, point, &points[i]))
                .collect(),
            None => points
                .iter()
                .map(|p| difference(photos, point, p))
                .collect(),
        };
        all.sort_by(f64::total_cmp);
        let compared = if six.is_some() {
            MARKER_PATTERN_LEN - 1
        } else {
            FEWEST_TO_COMPARE
        };
        let nearest = all.get(..compared)?;
        let depth = (point.place.z / MARKER_SD_M[2]).powi(2);
        Some(nearest.iter().sum::<f64>() / compared as f64 + depth)
    };
    let mut found = Vec::new();
    for hidden_in in 0..photos.len() {
        let mut others = (0..photos.len()).filter(|&photo| photo != hidden_in);
        let (Some(a), Some(b)) = (others.next(), others.next()) else {
            continue;
        };
        for (i, j) in pairs_near(photos, a, b, height_m) {
            if used(a, i) || used(b, j) {
                continue;
            }
            let mut lights = vec![None; photos.len()];
            (lights[a], lights[b]) = (Some(i), Some(j));
            let point = follow(photos, &cameras, lights, Some(hidden_in))
                .filter(|point| point.lights.iter().flatten().count() + 1 == photos.len());
            found.extend(point.and_then(|point| {
                Some(Hidden {
                    photo: hidden_in,
                    expected: cameras[hidden_in].project(&point.place),
                    strangeness: strangeness(&point).filter(|s| *s < MAX_STRANGENESS)?,
                })
            }));
        }
    }
    found.sort_by(|a, b| a.strangeness.total_cmp(&b.strangeness));
    found
}

/// The lights of photos `a` and `b` that appear close enough together on the glass to be the
/// same one near it.
fn pairs_near(
    photos: &[Photo],
    a: usize,
    b: usize,
    height_m: f64,
) -> impl Iterator<Item = (usize, usize)> {
    let near = move |first: &MarkerLight, second: &MarkerLight| {
        (first.on_screen - second.on_screen).norm() * height_m <= MAX_SHIFT_M
    };
    let firsts = photos[a].lights.iter().enumerate();
    firsts.flat_map(move |(i, first)| {
        let seconds = photos[b].lights.iter().enumerate();
        seconds
            .filter(move |(_, second)| near(first, second))
            .map(move |(j, _)| (i, j))
    })
}

/// Finds the light two photos show in the others too, and checks that it is one point near
/// the glass. Leaves out the photo `skip`.
fn follow(
    photos: &[Photo],
    cameras: &[Camera],
    mut lights: Vec<Option<usize>>,
    skip: Option<usize>,
) -> Option<MeetingPoint> {
    let allowed = |photo: usize| LIGHT_MISS * long_side(&photos[photo]);
    let place = meet(photos, cameras, &lights)?;
    for (photo, light) in lights.iter_mut().enumerate() {
        if light.is_some() || skip == Some(photo) {
            continue;
        }
        let expected = cameras[photo].project(&place);
        // Two rays alone fix the point less well than all of them, so look a little wider.
        *light = photos[photo]
            .lights
            .iter()
            .map(|l| (l.center - expected).norm())
            .enumerate()
            .filter(|(_, miss)| *miss <= 3.0 * allowed(photo))
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(i, _)| i);
    }
    let place = meet(photos, cameras, &lights)?;
    let mut squares = 0.0;
    for (photo, light) in lights.iter().enumerate() {
        let Some(light) = light else { continue };
        let miss = (photos[photo].lights[*light].center - cameras[photo].project(&place)).norm();
        let meets = miss <= allowed(photo);
        if !meets {
            return None;
        }
        squares += miss * miss;
    }
    let seen = lights.iter().flatten().count();
    Some(MeetingPoint {
        place,
        pixels: photos
            .iter()
            .zip(&lights)
            .map(|(photo, light)| light.map(|l| photo.lights[l].center))
            .collect(),
        miss: squares / seen as f64,
        lights,
    })
}

/// The point closest to all rays toward `lights`, if it is near the glass.
fn meet(photos: &[Photo], cameras: &[Camera], lights: &[Option<usize>]) -> Option<Point3<f64>> {
    let (mut across, mut toward) = (Matrix3::zeros(), Vector3::zeros());
    for ((photo, camera), light) in photos.iter().zip(cameras).zip(lights) {
        let Some(light) = light else { continue };
        let (from, direction) = camera.ray(photo.lights[*light].center);
        // Removes the part along the ray, so only the distance from it counts.
        let off_ray = Matrix3::identity() - direction * direction.transpose();
        across += off_ray;
        toward += off_ray * from.coords;
    }
    let place = Point3::from(across.try_inverse()? * toward);
    (place.z.abs() <= MAX_DEPTH_M).then_some(place)
}

/// The six points that look like the same kind of light, or why there is no clear answer.
pub(super) fn six_alike(
    photos: &[Photo],
    points: &[MeetingPoint],
) -> Result<[usize; MARKER_PATTERN_LEN], PhoneError> {
    let differences: Vec<Vec<f64>> = points
        .iter()
        .map(|a| {
            let difference = |b: &MeetingPoint| {
                let fits = std::ptr::eq(a, b) || (a.place - b.place).norm() >= MIN_APART_M;
                if fits {
                    difference(photos, a, b)
                } else {
                    f64::INFINITY
                }
            };
            points.iter().map(difference).collect()
        })
        .collect();
    let mut search = Search {
        depths: points
            .iter()
            .map(|p| (p.place.z / MARKER_SD_M[2]).powi(2))
            .collect(),
        differences,
        best: None,
        next_best: f64::INFINITY,
    };
    search.extend(&mut Vec::new(), 0, 0.0);
    let (difference, six) = search.best.ok_or(PhoneError::Markers {
        found: points.len().min(MARKER_PATTERN_LEN - 1),
    })?;
    if search.next_best - difference < MIN_LEAD {
        return Err(PhoneError::LookAlikes);
    }
    Ok(six)
}

/// The first photo in which one of `six` doesn't look like the other five, such as another light
/// in the place of a hidden marker. [`six_alike`] goes by the mean over the photos, where two
/// clear lights make up for a wrong one.
pub(super) fn unlike_in(
    photos: &[Photo],
    points: &[MeetingPoint],
    six: &[usize; MARKER_PATTERN_LEN],
) -> Option<usize> {
    (0..photos.len()).find(|&photo| {
        let light = |&point: &usize| Some(&photos[photo].lights[points[point].lights[photo]?]);
        let lights: Vec<&MarkerLight> = six.iter().filter_map(light).collect();
        lights.iter().any(|light| {
            // The light itself counts as 0.
            let sum: f64 = lights
                .iter()
                .map(|other| light_difference(light, other))
                .sum();
            sum > MAX_DIFFERENCE * (lights.len() - 1) as f64
        })
    })
}

/// How different two lights look in the photos that show both, squared and in units of what is
/// expected of two markers.
fn difference(photos: &[Photo], a: &MeetingPoint, b: &MeetingPoint) -> f64 {
    in_photos(photos, a, b, light_difference)
}

/// The same for two lights in one photo.
fn light_difference(a: &MarkerLight, b: &MarkerLight) -> f64 {
    ((a.flux - b.flux) / FLUX_SD).powi(2) + color_difference(a, b)
}

/// The mean of `compare` over the photos that show both lights. Light is compared within a photo
/// only, since exposure and white balance change between photos.
fn in_photos(
    photos: &[Photo],
    a: &MeetingPoint,
    b: &MeetingPoint,
    compare: impl Fn(&MarkerLight, &MarkerLight) -> f64,
) -> f64 {
    let (mut sum, mut count) = (0.0, 0.0);
    for (photo, lights) in photos.iter().zip(a.lights.iter().zip(&b.lights)) {
        let (Some(a), Some(b)) = lights else { continue };
        sum += compare(&photo.lights[*a], &photo.lights[*b]);
        count += 1.0;
    }
    if count > 0.0 {
        sum / count
    } else {
        f64::INFINITY
    }
}

/// The part of [`difference`] that comes from the color of two lights in one photo.
fn color_difference(a: &MarkerLight, b: &MarkerLight) -> f64 {
    let strength = a
        .tint
        .iter()
        .chain(&b.tint)
        .fold(0.0, |most: f64, t| most.max(t.abs()));
    let tint_sd = TINT_SD.hypot(TINT_SD_SHARE * strength);
    let tints = a.tint.iter().zip(b.tint);
    tints.map(|(a, b)| ((a - b) / tint_sd).powi(2)).sum()
}

/// Whether every light has about the color of most of the others. One photo alone doesn't decide,
/// because the color of a light a few pixels wide varies.
pub(super) fn one_color(photos: &[Photo], points: &[MeetingPoint]) -> bool {
    points.iter().all(|point| {
        let near = |other: &&MeetingPoint| {
            in_photos(photos, point, other, color_difference) <= MAX_COLOR_DIFFERENCE
        };
        // Counts the light itself too.
        2 * points.iter().filter(near).count() > points.len()
    })
}

/// Goes through all sets of six points, leaving out those that already differ too much.
struct Search {
    /// Between every two points.
    differences: Vec<Vec<f64>>,
    /// Squared distance of each point from the glass, in units of what is expected.
    depths: Vec<f64>,
    best: Option<(f64, [usize; MARKER_PATTERN_LEN])>,
    /// Difference of the second best set.
    next_best: f64,
}

impl Search {
    fn extend(&mut self, chosen: &mut Vec<usize>, from: usize, difference: f64) {
        let best = self.best.as_ref().map_or(MAX_DIFFERENCE, |b| b.0);
        // The next best set only matters when it is close to the best.
        if difference > MAX_DIFFERENCE || difference >= best + MIN_LEAD {
            return;
        }
        if let Ok(six) = <[usize; MARKER_PATTERN_LEN]>::try_from(chosen.as_slice()) {
            if self.best.is_none() || difference < best {
                self.next_best = self.best.as_ref().map_or(f64::INFINITY, |b| b.0);
                self.best = Some((difference, six));
            } else {
                self.next_best = self.next_best.min(difference);
            }
            return;
        }
        for point in from..self.depths.len() {
            // Squared differences between all pairs, over the count, are the squared
            // distances from the mean.
            let pairs: f64 = chosen.iter().map(|&c| self.differences[c][point]).sum();
            let more = pairs / MARKER_PATTERN_LEN as f64 + self.depths[point];
            chosen.push(point);
            self.extend(chosen, point + 1, difference + more);
            chosen.pop();
        }
    }
}
