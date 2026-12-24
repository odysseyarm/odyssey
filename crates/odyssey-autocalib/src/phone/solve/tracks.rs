//! Which light in one photo is which in another, and which six of them are the markers.

use nalgebra::{DVector, Matrix3, Point2, Point3, Vector3};
use odyssey_common::MARKER_PATTERN_LEN;

use super::{
    Camera, FLUX_SD, Fit, LIGHT_MISS, MARKER_SD_M, MAX_DEPTH_M, MAX_DIFFERENCE, MAX_SHIFT_M,
    MIN_LEAD, Marker, PHOTOS_TO_MISS_ONE, PhoneError, TINT_SD, TINT_SD_SHARE, long_side,
};
use crate::phone::Photo;

/// A light that stays in place: the point its rays meet in, and its index among each photo's
/// lights.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct MeetingPoint {
    place: Point3<f64>,
    pub(super) lights: Vec<Option<usize>>,
    /// The light's pixel in each photo that shows it.
    pixels: Vec<Option<Point2<f64>>>,
    /// Mean squared miss in pixels.
    miss: f64,
}

impl MeetingPoint {
    pub(super) fn marker(&self) -> Marker {
        Marker {
            start: self.place,
            lights: self.lights.clone(),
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
            for (i, first) in photos[a].lights.iter().enumerate() {
                for (j, second) in photos[b].lights.iter().enumerate() {
                    let shift = (first.on_screen - second.on_screen).norm() * height_m;
                    if shift > MAX_SHIFT_M {
                        continue;
                    }
                    let mut lights = vec![None; photos.len()];
                    (lights[a], lights[b]) = (Some(i), Some(j));
                    let point = follow(photos, &cameras, lights)
                        .filter(|p| p.lights.iter().flatten().count() >= needed);
                    points.extend(point);
                }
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

/// Finds the light two photos show in the others too, and checks that it is one point near
/// the glass.
fn follow(
    photos: &[Photo],
    cameras: &[Camera],
    mut lights: Vec<Option<usize>>,
) -> Option<MeetingPoint> {
    let allowed = |photo: usize| LIGHT_MISS * long_side(&photos[photo]);
    let place = meet(photos, cameras, &lights)?;
    for (photo, light) in lights.iter_mut().enumerate() {
        if light.is_some() {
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
        .map(|a| points.iter().map(|b| difference(photos, a, b)).collect())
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

/// How different two lights look in the photos that show both, squared and in units of what is
/// expected of two markers. Light is compared within a photo only, since exposure and white
/// balance change between photos.
fn difference(photos: &[Photo], a: &MeetingPoint, b: &MeetingPoint) -> f64 {
    let (mut sum, mut count) = (0.0, 0.0);
    for (photo, lights) in photos.iter().zip(a.lights.iter().zip(&b.lights)) {
        let (Some(a), Some(b)) = lights else { continue };
        let (a, b) = (&photo.lights[*a], &photo.lights[*b]);
        sum += ((a.flux - b.flux) / FLUX_SD).powi(2);
        let strength = a
            .tint
            .iter()
            .chain(&b.tint)
            .fold(0.0, |most: f64, t| most.max(t.abs()));
        let tint_sd = TINT_SD.hypot(TINT_SD_SHARE * strength);
        for (a, b) in a.tint.iter().zip(b.tint) {
            sum += ((a - b) / tint_sd).powi(2);
        }
        count += 1.0;
    }
    if count > 0.0 {
        sum / count
    } else {
        f64::INFINITY
    }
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
