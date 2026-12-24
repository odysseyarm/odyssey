//! Calibrates a screen from a few phone photos of it.
//!
//! [`read_photo`] finds the screen and the markers in one photo, and [`solve()`] puts photos
//! from different places together. It first finds the screen from its dots ([`crate::pattern::detect`]). The markers
//! sit around the edge, so only a band around the screen is searched. In a phone photo each
//! marker's light is a small round spot, white in the middle with a violet rim, on the
//! marker's dark housing. The spot gives the position. The rim and the housing only confirm
//! that it is a marker, because the housing's outline is too soft to measure from.

use image::{Rgb, RgbImage};
use nalgebra::{Matrix3, Point2, Vector2};

use crate::camera::Intrinsics;
use crate::pattern::{DetectFailure, Detection, Pattern, detect, find_blobs, pixel_luma};
use crate::plane::apply_homography;

mod solve;

pub use solve::{PhoneError, PhoneFit, solve};

/// How far beyond the screen's edge a light may be, in screen heights.
const BAND_H: f64 = 0.25;
/// How far inside the edge a light may appear, in screen heights. A marker sits in front of
/// the glass by its own thickness, which shifts it inward when seen from the other side.
const INSIDE_H: f64 = 0.01;
/// Half-size of the neighborhood a light must stand out from, in screen heights. Small enough
/// to stay on the marker's housing, so a bright wall behind it doesn't hide the light.
const WINDOW_HALF_H: f64 = 0.02;
/// The widest a light may be, in screen heights.
const MAX_DIAMETER_H: f64 = 0.04;
/// The smallest radius used to look around a light, in pixels.
const MIN_RADIUS_PX: f64 = 1.5;
/// The least brightness of a light's middle, in 8-bit levels. The light overexposes the photo,
/// which sets it apart from a reflection on something dark and glossy.
const MIN_LIGHT: u8 = 205;
/// Directions sampled around a light.
const DIRECTIONS: usize = 24;
/// Where the violet rim is sampled, in radii of the light.
const RIM: [f64; 3] = [1.0, 1.2, 1.4];
/// How much red and blue must exceed green in the rim, in 8-bit levels.
const MIN_VIOLET: f64 = 8.0;
/// Where the housing is sampled, in radii of the light.
const HOUSING: [f64; 4] = [2.4, 2.8, 3.2, 3.6];
/// The housing is at most this share as bright as the light.
const MAX_HOUSING_SHARE: f64 = 0.5;
/// The share of directions that must stay dark across [`HOUSING`]. The light is off-center in
/// the housing, so some directions leave it early.
const MIN_DARK_SHARE: f64 = 0.6;

/// A marker's light in a photo.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MarkerLight {
    /// Center in the photo, in pixels.
    pub center: Point2<f64>,
    /// Where the light appears on the screen's plane, in screen heights from the screen's top
    /// left corner. A light in front of or behind the glass appears shifted.
    pub on_screen: Point2<f64>,
    /// Diameter in the photo, in pixels.
    pub diameter_px: f64,
}

/// What one photo shows.
#[derive(Debug, Clone)]
pub struct Photo {
    pub screen: Detection,
    /// The marker lights, clockwise from the top left. May hold too few or too many.
    pub lights: Vec<MarkerLight>,
    /// Width and height in pixels.
    pub size_px: (u32, u32),
}

/// Finds the screen showing `pattern` and the marker lights around it in `image`.
///
/// # Errors
///
/// Returns why the screen was not found.
pub fn read_photo(pattern: &Pattern, image: &RgbImage) -> Result<Photo, DetectFailure> {
    let intrinsics = nominal_intrinsics(image.width(), image.height());
    let screen = detect(pattern, image, &intrinsics)?;
    let lights = find_lights(image, &intrinsics, &screen.homography, pattern.aspect());
    Ok(Photo {
        screen,
        lights,
        size_px: image.dimensions(),
    })
}

/// Intrinsics for a photo from a phone whose lens is not known yet.
///
/// They have no distortion and a focal length typical of a phone's main camera. Finding the
/// screen and the lights does not depend on the focal length.
pub fn nominal_intrinsics(width: u32, height: u32) -> Intrinsics {
    /// Focal length over the photo's longer side.
    const FOCAL_SHARE: f64 = 0.75;
    let f = FOCAL_SHARE * f64::from(width.max(height));
    Intrinsics {
        width,
        height,
        fx: f,
        fy: f,
        cx: (f64::from(width) - 1.0) / 2.0,
        cy: (f64::from(height) - 1.0) / 2.0,
        k: [0.0; 6],
        p: [0.0; 2],
    }
}

/// Finds the marker lights around the screen, clockwise from the top left corner.
///
/// `homography` maps the pattern to undistorted pixels, as
/// [`Detection::homography`](crate::pattern::Detection::homography) does, and `aspect` is the
/// screen's width divided by its height.
pub fn find_lights(
    image: &RgbImage,
    intrinsics: &Intrinsics,
    homography: &Matrix3<f64>,
    aspect: f64,
) -> Vec<MarkerLight> {
    let Some(to_pattern) = homography.try_inverse() else {
        return Vec::new();
    };
    let Some(middle_height_px) = screen_height_px(homography, Point2::new(0.5, 0.5)) else {
        return Vec::new();
    };
    let window_half = (WINDOW_HALF_H * middle_height_px).min(f64::from(image.height())) as usize;
    let mut lights: Vec<MarkerLight> = find_blobs(image, intrinsics, window_half)
        .into_iter()
        .filter_map(|blob| {
            let uv = apply_homography(&to_pattern, blob.undistorted)?;
            let on_screen = Point2::new(uv.x * aspect, uv.y);
            if !in_band(on_screen, aspect) {
                return None;
            }
            let radius = (blob.area / std::f64::consts::PI).sqrt();
            let height_px = screen_height_px(homography, uv)?;
            let small = 2.0 * radius <= (MAX_DIAMETER_H * height_px).max(2.0 * MIN_RADIUS_PX);
            (small && is_marker(image, blob.raw, radius)).then_some(MarkerLight {
                center: blob.raw,
                on_screen,
                diameter_px: 2.0 * radius,
            })
        })
        .collect();
    let middle = Point2::new(aspect / 2.0, 0.5);
    // Angles from the top left corner, so the first light is the first one along the top.
    let start = (Point2::origin() - middle).y.atan2(-middle.x);
    let turn = |p: Point2<f64>| {
        let d = p - middle;
        (d.y.atan2(d.x) - start).rem_euclid(std::f64::consts::TAU)
    };
    lights.sort_by(|a, b| turn(a.on_screen).total_cmp(&turn(b.on_screen)));
    lights
}

/// Whether `p`, in screen heights, lies in the band around the screen where markers sit.
fn in_band(p: Point2<f64>, aspect: f64) -> bool {
    let outside = Vector2::new((-p.x).max(p.x - aspect), (-p.y).max(p.y - 1.0)).max();
    (-INSIDE_H..=BAND_H).contains(&outside)
}

/// The length in pixels of one screen height at `uv`.
fn screen_height_px(homography: &Matrix3<f64>, uv: Point2<f64>) -> Option<f64> {
    const STEP: f64 = 0.01;
    let above = apply_homography(homography, Point2::new(uv.x, uv.y - STEP))?;
    let below = apply_homography(homography, Point2::new(uv.x, uv.y + STEP))?;
    Some((below - above).norm() / (2.0 * STEP))
}

/// Whether the spot at `center` has a marker's violet rim and dark housing.
fn is_marker(image: &RgbImage, center: Point2<f64>, radius: f64) -> bool {
    let radius = radius.max(MIN_RADIUS_PX);
    let at = |direction: usize, radii: f64| {
        let angle = std::f64::consts::TAU * direction as f64 / DIRECTIONS as f64;
        pixel(
            image,
            center + radius * radii * Vector2::new(angle.cos(), angle.sin()),
        )
    };
    let Some(light) = pixel(image, center).map(pixel_luma) else {
        return false;
    };
    if light < MIN_LIGHT {
        return false;
    }

    let mut rim = [0.0; 3];
    let mut samples = 0.0;
    for color in (0..DIRECTIONS).flat_map(|d| RIM.iter().filter_map(move |&r| at(d, r))) {
        for (sum, channel) in rim.iter_mut().zip(color.0) {
            *sum += f64::from(channel);
        }
        samples += 1.0;
    }
    let [red, green, blue] = rim;
    if red.min(blue) - green < MIN_VIOLET * samples {
        return false;
    }

    let darkest_light = MAX_HOUSING_SHARE * f64::from(light);
    let dark = (0..DIRECTIONS)
        .filter(|&d| {
            HOUSING.iter().all(|&r| {
                at(d, r).is_some_and(|color| f64::from(pixel_luma(color)) <= darkest_light)
            })
        })
        .count();
    dark as f64 >= MIN_DARK_SHARE * DIRECTIONS as f64
}

/// The pixel nearest to `p`, or `None` outside the image.
fn pixel(image: &RgbImage, p: Point2<f64>) -> Option<Rgb<u8>> {
    let (x, y) = (p.x.round(), p.y.round());
    let inside =
        x >= 0.0 && y >= 0.0 && x < f64::from(image.width()) && y < f64::from(image.height());
    inside.then(|| *image.get_pixel(x as u32, y as u32))
}

#[cfg(test)]
mod tests;
