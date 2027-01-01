//! Calibrates a screen from a few phone photos of it.
//!
//! [`read_photo`] finds the screen from its dots ([`crate::pattern::detect`]) and the lights
//! around it. A marker's light is a small bright spot in a phone photo, often white in the middle
//! because it overexposes the photo. It looks violet, or faint and red on a phone with a strong
//! infrared filter. How bright and how big it looks depends on the phone and the room too, so a
//! light only has to stand out from what is right around it, and one photo can't tell a marker
//! from a standby light.
//!
//! [`solve()`] puts photos from different places together and tells them apart, or [`Survey`] lets a
//! person do it. The `phone_bench` example measures all of it on simulated photos.

use image::{Rgb, RgbImage};
use nalgebra::{Matrix2, Matrix3, Point2, Vector2};

use crate::camera::Intrinsics;
use crate::pattern::{DetectFailure, Detection, EdgeCheck, Pattern, check_edges, detect};
use crate::plane::{apply_homography, undistort_pixel};

pub(crate) mod held;
mod solve;

pub use held::{Held, can_be_down};
pub use solve::{
    MAX_DEPTH_M, PhoneError, PhoneFit, Survey, calibration, max_error_m, solve, viewing_angle,
};

/// How far beyond the picture's edge a light may be, in meters: across a wide bezel and to the
/// far side of a marker's housing.
const BAND_M: f64 = 0.12;
/// The same for a big picture, whose markers may sit farther away, in screen heights.
const BAND_H: f64 = 0.15;
/// How far inside the edge a light may appear, in meters. A marker in front of the glass shifts
/// inward when seen from the other side.
const INSIDE_M: f64 = 0.015;

/// Half the side of the square a light is compared with its surroundings on, in pixels. Spots
/// are searched at each of these sizes, because the light's size depends on the distance, the
/// lens and how far it overexposes the photo.
const SCALES: [usize; 6] = [1, 2, 3, 4, 6, 9];
/// How much brighter than its surroundings a spot must be, in 8-bit levels. Below this, noise
/// and compression make spots of their own.
const MIN_CONTRAST: f64 = 10.0;
/// The same in units of how much the surroundings vary, so a busy background asks for more.
const MIN_CONTRAST_TO_NOISE: f64 = 6.0;
/// Where the surroundings vary more than that, the spot must rise at least this share of its
/// contrast above their bright parts. A light at the edge of a dark housing on a bright wall
/// does, and a speck in a pattern does not.
const MIN_RISE_SHARE: f64 = 0.25;
/// The same in 8-bit levels, above what the noise of a bright wall reaches.
const MIN_RISE: f64 = 20.0;
/// The bright parts of the surroundings are what this share of them stays below.
const BRIGHT_PART: f64 = 0.9;
/// The least the surroundings are taken to vary, in 8-bit levels.
const MIN_NOISE: f64 = 1.0;
/// The widest a light may be: its own size in meters, and what blur adds in pixels.
const MAX_DIAMETER_M: f64 = 0.016;
const MAX_BLUR_PX: f64 = 5.0;
/// The smallest minor-to-major axis ratio of a light's image.
const MIN_AXIS_RATIO: f64 = 0.5;
/// The least [`MarkerLight::tint`] of a light that only stands out in red. Anything less red
/// stands out in brightness too, or is no light.
const MIN_REDNESS: f64 = 0.25;
/// At most this many spots are kept, the ones that stand out most.
const MAX_LIGHTS: usize = 40;

/// A marker's light in a photo.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MarkerLight {
    /// Center in the photo, in pixels.
    pub center: Point2<f64>,
    /// Where the light appears on the screen's plane, in screen heights from the screen's top
    /// left corner. A light in front of or behind the glass appears shifted.
    pub on_screen: Point2<f64>,
    /// Diameter in the photo at half its brightness, in pixels.
    pub diameter_px: f64,
    /// How much brighter than its surroundings it is, in 8-bit levels.
    pub contrast: f64,
    /// Its light over the area of the screen it covers, on a natural logarithmic scale. Close
    /// to the same for all six markers.
    pub flux: f64,
    /// Red and blue relative to green, as shares of its light. Close to the same for all six
    /// markers.
    pub tint: [f64; 2],
}

/// What one photo shows.
#[derive(Debug, Clone)]
pub struct Photo {
    pub screen: Detection,
    /// Lights around the screen, clockwise from the top left: the markers, and anything that
    /// looks like one.
    pub lights: Vec<MarkerLight>,
    /// Whether the screen shows the whole picture. A TV that crops it also enlarges it, so the
    /// picture is bigger than the screen.
    pub edges: EdgeCheck,
    /// Width and height in pixels.
    pub size_px: (u32, u32),
    /// How the phone was held, if something recorded it. The photo itself doesn't show it.
    pub held: Option<Held>,
}

/// Finds the screen showing `pattern`, `screen_height_m` meters high, and the lights around it
/// in `image`.
///
/// # Errors
///
/// Returns why the screen was not found.
pub fn read_photo(
    pattern: &Pattern,
    image: &RgbImage,
    screen_height_m: f64,
) -> Result<Photo, DetectFailure> {
    let intrinsics = nominal_intrinsics(image.width(), image.height());
    let screen = detect(pattern, image, &intrinsics)?;
    let lights = find_lights(
        image,
        &intrinsics,
        &screen.homography,
        pattern.aspect(),
        screen_height_m,
    );
    let edges = check_edges(pattern, image, &intrinsics, &screen.homography);
    Ok(Photo {
        edges,
        screen,
        lights,
        size_px: image.dimensions(),
        held: None,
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

/// Finds small lights around the screen, clockwise from the top left corner.
///
/// These are the marker lights and anything that looks like one. [`solve`] tells them apart by
/// comparing photos.
///
/// `homography` maps the pattern to undistorted pixels, as [`Detection::homography`] does, and
/// `aspect` is the screen's width divided by its height, which is `height_m` meters.
pub fn find_lights(
    image: &RgbImage,
    intrinsics: &Intrinsics,
    homography: &Matrix3<f64>,
    aspect: f64,
    height_m: f64,
) -> Vec<MarkerLight> {
    let Some(around) = Around::new(intrinsics, homography, aspect, height_m) else {
        return Vec::new();
    };
    let gray = Gray::new(image, mean);
    let lights_in = |levels: &Gray| -> Vec<MarkerLight> {
        spots(levels, |pixel| around.on_screen(pixel).is_some())
            .into_iter()
            .filter_map(|spot| around.light(image, levels, &gray, spot))
            .collect()
    };
    let mut lights = lights_in(&gray);
    // A strong infrared filter leaves only a faint red light, which is a third as strong in the
    // mean of the colors. JPEG keeps colors at half the resolution, so the mean comes first.
    for light in lights_in(&Gray::new(image, red)) {
        let is_same = |other: &MarkerLight| light.touches(other);
        if light.tint[0] >= MIN_REDNESS && !lights.iter().any(is_same) {
            lights.push(light);
        }
    }
    lights.sort_by(|a, b| b.contrast.total_cmp(&a.contrast));
    lights.truncate(MAX_LIGHTS);
    sort_clockwise(&mut lights, aspect);
    lights
}

/// Sorts `lights` around a screen that is `aspect` times as wide as high, clockwise from its top
/// left corner.
fn sort_clockwise(lights: &mut [MarkerLight], aspect: f64) {
    let middle = Point2::new(aspect / 2.0, 0.5);
    // Angles from the top left corner, so the first light is the first one along the top.
    let start = (Point2::origin() - middle).y.atan2(-middle.x);
    let turn = |p: Point2<f64>| {
        let d = p - middle;
        (d.y.atan2(d.x) - start).rem_euclid(std::f64::consts::TAU)
    };
    lights.sort_by(|a, b| turn(a.on_screen).total_cmp(&turn(b.on_screen)));
}

fn mean([r, g, b]: [f32; 3]) -> f32 {
    (r + g + b) / 3.0
}

fn red([r, _, _]: [f32; 3]) -> f32 {
    r
}

/// How much more red than green there is. Walls, housings and room light are about as green as
/// they are red, so a marker stands out from them even where it isn't brighter.
fn color([r, g, _]: [f32; 3]) -> f32 {
    r - g
}

impl MarkerLight {
    /// Whether this is the same light as `other` in one photo, found a second time.
    fn touches(&self, other: &Self) -> bool {
        (self.center - other.center).norm() <= self.diameter_px + other.diameter_px
    }
}

impl Photo {
    /// Looks for a marker at most `reach` pixels from `expected`, also by its color alone, which
    /// would find too much in the whole photo. Adds it to [`lights`](Self::lights) and returns
    /// whether there is one. `image` is the photo itself.
    fn look_closer(
        &mut self,
        pattern_aspect: f64,
        screen_height_m: f64,
        image: &RgbImage,
        expected: Point2<f64>,
        reach: f64,
    ) -> bool {
        // All that a spot of the largest size is compared with.
        let margin = reach.ceil() + (4 * SCALES[SCALES.len() - 1] + 6) as f64;
        let inside = |at: f64, size: u32| (margin..f64::from(size) - margin).contains(&at);
        if image.dimensions() != self.size_px
            || !inside(expected.x, image.width())
            || !inside(expected.y, image.height())
        {
            return false;
        }
        let (left, top) = ((expected.x - margin) as u32, (expected.y - margin) as u32);
        let side = 2 * margin as u32;
        let part = image::imageops::crop_imm(image, left, top, side, side).to_image();
        let corner = Vector2::new(f64::from(left), f64::from(top));
        let intrinsics = nominal_intrinsics(image.width(), image.height());
        let Some(around) = Around::new(
            &intrinsics,
            &self.screen.homography,
            pattern_aspect,
            screen_height_m,
        ) else {
            return false;
        };
        let around = Around { corner, ..around };
        let near = |pixel: Point2<f64>| (pixel + corner - expected).norm() <= reach;
        let gray = Gray::new(&part, mean);
        let found = [&gray, &Gray::new(&part, red), &Gray::new(&part, color)]
            .into_iter()
            .flat_map(|levels| {
                spots(levels, near)
                    .into_iter()
                    .filter_map(|spot| around.light(&part, levels, &gray, spot))
                    .collect::<Vec<_>>()
            })
            .filter(|light| (light.center - expected).norm() <= reach)
            .filter(|light| !self.lights.iter().any(|other| light.touches(other)))
            .min_by(|a, b| {
                let miss = |light: &MarkerLight| (light.center - expected).norm();
                miss(a).total_cmp(&miss(b))
            });
        self.lights.extend(found);
        sort_clockwise(&mut self.lights, pattern_aspect);
        found.is_some()
    }
}

/// Where things in a photo are on the screen and around it.
struct Around<'a> {
    intrinsics: &'a Intrinsics,
    homography: &'a Matrix3<f64>,
    to_pattern: Matrix3<f64>,
    aspect: f64,
    height_m: f64,
    /// Where the part of the photo that is looked at begins, in pixels.
    corner: Vector2<f64>,
}

impl<'a> Around<'a> {
    fn new(
        intrinsics: &'a Intrinsics,
        homography: &'a Matrix3<f64>,
        aspect: f64,
        height_m: f64,
    ) -> Option<Self> {
        Some(Self {
            intrinsics,
            homography,
            to_pattern: homography.try_inverse()?,
            aspect,
            height_m,
            corner: Vector2::zeros(),
        })
    }

    /// Where `pixel` is in the picture, as shares of its width and height.
    fn in_pattern(&self, pixel: Point2<f64>) -> Option<Point2<f64>> {
        let pixel = undistort_pixel(self.intrinsics, pixel + self.corner)?;
        apply_homography(&self.to_pattern, pixel)
    }

    /// Where `pixel` is on the screen's plane in screen heights, if markers sit there.
    fn on_screen(&self, pixel: Point2<f64>) -> Option<Point2<f64>> {
        let uv = self.in_pattern(pixel)?;
        let point = Point2::new(uv.x * self.aspect, uv.y);
        in_band(point, self.aspect, self.height_m).then_some(point)
    }

    /// `spot` of `levels` as a light, if it is small enough and stands out.
    /// `gray` has the mean of the colors of `image`.
    fn light(
        &self,
        image: &RgbImage,
        levels: &Gray,
        gray: &Gray,
        spot: Spot,
    ) -> Option<MarkerLight> {
        let in_picture = |pixel| {
            self.in_pattern(pixel)
                .is_some_and(|uv| (0.0..=1.0).contains(&uv.x) && (0.0..=1.0).contains(&uv.y))
        };
        let shape = Shape::measure(image, levels, gray, spot, in_picture)?;
        let place = self.on_screen(shape.center)?;
        let uv = Point2::new(place.x / self.aspect, place.y);
        let px_per_m = screen_height_px(self.homography, uv)? / self.height_m;
        let small = shape.diameter <= MAX_DIAMETER_M * px_per_m + MAX_BLUR_PX;
        small.then(|| MarkerLight {
            center: shape.center + self.corner,
            on_screen: place,
            diameter_px: shape.diameter,
            contrast: shape.contrast,
            flux: (shape.flux / (px_per_m * px_per_m)).ln(),
            tint: shape.tint,
        })
    }
}

/// Whether `p`, in screen heights, lies in the band around the screen where markers sit.
fn in_band(p: Point2<f64>, aspect: f64, height_m: f64) -> bool {
    let outside = (-p.x).max(p.x - aspect).max(-p.y).max(p.y - 1.0);
    (-INSIDE_M / height_m..=(BAND_M / height_m).max(BAND_H)).contains(&outside)
}

/// The length in pixels of one screen height at `uv`.
fn screen_height_px(homography: &Matrix3<f64>, uv: Point2<f64>) -> Option<f64> {
    const STEP: f64 = 0.01;
    let above = apply_homography(homography, Point2::new(uv.x, uv.y - STEP))?;
    let below = apply_homography(homography, Point2::new(uv.x, uv.y + STEP))?;
    Some((below - above).norm() / (2.0 * STEP))
}

/// How bright each pixel is, with sums for fast means over boxes.
struct Gray {
    width: usize,
    height: usize,
    levels: Vec<f32>,
    /// `sums[(y, x)]` is the sum above and to the left of pixel `(x, y)`.
    sums: Vec<f64>,
}

impl Gray {
    /// `level` takes a pixel's red, green and blue to its brightness.
    fn new(image: &RgbImage, level: impl Fn([f32; 3]) -> f32) -> Self {
        let (width, height) = (image.width() as usize, image.height() as usize);
        let levels: Vec<f32> = image
            .pixels()
            .map(|Rgb(pixel)| level(pixel.map(f32::from)))
            .collect();
        let stride = width + 1;
        let mut sums = vec![0.0; stride * (height + 1)];
        for y in 0..height {
            let mut row = 0.0;
            for x in 0..width {
                row += f64::from(levels[y * width + x]);
                sums[(y + 1) * stride + x + 1] = sums[y * stride + x + 1] + row;
            }
        }
        Self {
            width,
            height,
            levels,
            sums,
        }
    }

    fn at(&self, x: usize, y: usize) -> f64 {
        f64::from(self.levels[y * self.width + x])
    }

    /// Sum over the square of half-side `half` around `(x, y)`, which must fit the image.
    fn sum(&self, x: usize, y: usize, half: usize) -> f64 {
        let stride = self.width + 1;
        let (x0, x1, y0, y1) = (x - half, x + half + 1, y - half, y + half + 1);
        self.sums[y1 * stride + x1] + self.sums[y0 * stride + x0]
            - self.sums[y0 * stride + x1]
            - self.sums[y1 * stride + x0]
    }

    /// How much brighter the square of half-side `half` is than the frame around it, which is
    /// as wide again on each side.
    fn center_surround(&self, x: usize, y: usize, half: usize) -> f64 {
        let area = |half: usize| ((2 * half + 1) * (2 * half + 1)) as f64;
        let (inner, outer) = (self.sum(x, y, half), self.sum(x, y, 2 * half + 1));
        inner / area(half) - (outer - inner) / (area(2 * half + 1) - area(half))
    }
}

/// A bright spot and the scale it stands out most at.
#[derive(Debug, Clone, Copy)]
struct Spot {
    x: usize,
    y: usize,
    half: usize,
    response: f64,
}

/// Local maxima of the center-surround contrast over position and scale, for pixels where
/// `wanted` holds.
fn spots(gray: &Gray, wanted: impl Fn(Point2<f64>) -> bool) -> Vec<Spot> {
    let mut found: Vec<Spot> = Vec::new();
    for half in SCALES {
        let margin = 2 * half + 2;
        if gray.width <= 2 * margin || gray.height <= 2 * margin {
            continue;
        }
        for y in margin..gray.height - margin {
            for x in margin..gray.width - margin {
                // Half the final contrast, because the square is wider than the light's peak.
                let response = gray.center_surround(x, y, half);
                if response < 0.5 * MIN_CONTRAST {
                    continue;
                }
                let is_peak = [
                    (-1, 0),
                    (1, 0),
                    (0, -1),
                    (0, 1),
                    (-1, -1),
                    (1, 1),
                    (-1, 1),
                    (1, -1),
                ]
                .iter()
                .all(|&(dx, dy): &(isize, isize)| {
                    let (nx, ny) = (x.wrapping_add_signed(dx), y.wrapping_add_signed(dy));
                    let other = gray.center_surround(nx, ny, half);
                    response > other || (response >= other && (dy, dx) > (0, 0))
                });
                if is_peak && wanted(Point2::new(x as f64, y as f64)) {
                    found.push(Spot {
                        x,
                        y,
                        half,
                        response,
                    });
                }
            }
        }
    }
    found.sort_by(|a, b| b.response.total_cmp(&a.response));
    let mut kept: Vec<Spot> = Vec::new();
    for spot in found {
        let clear = kept.iter().all(|k| {
            let reach = 2 * k.half.max(spot.half) + 1;
            k.x.abs_diff(spot.x) > reach || k.y.abs_diff(spot.y) > reach
        });
        if clear {
            kept.push(spot);
        }
    }
    kept
}

/// The measured image of a light.
struct Shape {
    center: Point2<f64>,
    diameter: f64,
    contrast: f64,
    /// Its brightness times its area, which come out the same whether the light sits on a dark
    /// housing or partly on a bright wall.
    flux: f64,
    tint: [f64; 2],
}

impl Shape {
    /// Measures `spot` of `gray` against the pixels around it, or `None` if it is not a small
    /// round light. `mean` is the brightness its flux is in, which makes lights comparable.
    /// `in_picture` tells which pixels show the picture, whose bright border says nothing
    /// about a light beside it.
    fn measure(
        image: &RgbImage,
        gray: &Gray,
        mean: &Gray,
        spot: Spot,
        in_picture: impl Fn(Point2<f64>) -> bool,
    ) -> Option<Self> {
        let inner = 2 * spot.half + 1;
        let outer = 2 * inner + 1;
        let window = |half: usize| {
            let columns = spot.x.saturating_sub(half)..(spot.x + half + 1).min(gray.width);
            let rows = spot.y.saturating_sub(half)..(spot.y + half + 1).min(gray.height);
            rows.flat_map(move |y| columns.clone().map(move |x| (x, y)))
        };
        let offset = |(x, y): (usize, usize)| {
            Vector2::new(x as f64 - spot.x as f64, y as f64 - spot.y as f64)
        };

        // The surroundings: a ring outside the light.
        let whole_ring: Vec<(usize, usize)> = window(outer)
            .filter(|&p| (inner as f64..=outer as f64).contains(&offset(p).norm()))
            .collect();
        let beside: Vec<(usize, usize)> = whole_ring
            .iter()
            .copied()
            .filter(|&(x, y)| !in_picture(Point2::new(x as f64, y as f64)))
            .collect();
        // A marker in front of the glass can be all in front of the picture.
        let ring = if 4 * beside.len() < whole_ring.len() {
            whole_ring
        } else {
            beside
        };
        let mut levels: Vec<f64> = ring.iter().map(|&(x, y)| gray.at(x, y)).collect();
        let background = median(&mut levels)?;
        let mut spreads: Vec<f64> = levels.iter().map(|l| (l - background).abs()).collect();
        // 1.48 turns the median distance into a standard deviation.
        let noise = (1.48 * median(&mut spreads)?).max(MIN_NOISE);
        let peak_of = |levels: &Gray| {
            let levels = window(spot.half).map(|(x, y)| levels.at(x, y));
            levels.fold(0.0, f64::max)
        };
        let peak = peak_of(gray);
        let contrast = peak - background;
        let brightest = ((levels.len() - 1) as f64 * BRIGHT_PART) as usize;
        let bright = *levels.select_nth_unstable_by(brightest, f64::total_cmp).1;
        let is_busy = contrast < MIN_CONTRAST_TO_NOISE * noise
            && peak - bright < (MIN_RISE_SHARE * contrast).max(MIN_RISE);
        if contrast < MIN_CONTRAST || is_busy {
            return None;
        }

        // A bright wall may be brighter than half the light.
        let level = (background + 0.5 * contrast).max(f64::midpoint(bright, peak));
        let above_half = lone_area(gray, spot, level, inner)?;

        // The light itself: what rises clearly above the surroundings, bright parts included.
        let floor = (background + (0.1 * contrast).max(2.0 * noise))
            .max(bright + 0.1 * (peak - bright))
            .min(level);
        let disc: Vec<(usize, usize)> = window(inner)
            .filter(|&p| offset(p).norm() <= inner as f64 + 0.5)
            .collect();
        let (mut sum, mut first, mut second) = (0.0, Vector2::zeros(), Matrix2::zeros());
        for &(x, y) in &disc {
            let level = gray.at(x, y);
            let weight = level - floor;
            if weight > 0.0 {
                let d = offset((x, y));
                sum += weight;
                first += weight * d;
                second += weight * d * d.transpose();
            }
        }
        if sum <= 0.0 {
            return None;
        }
        let shift = first / sum;
        let axes = (second / sum - shift * shift.transpose()).symmetric_eigenvalues();
        let (small, large) = (axes.min().max(0.0), axes.max());
        // Pixels have a size of their own, which keeps a one-pixel light from counting as a
        // line.
        if ((small + 1.0 / 12.0) / (large + 1.0 / 12.0)).sqrt() < MIN_AXIS_RATIO {
            return None;
        }

        // An overexposed middle is white, and compression spreads the rim's color over it, so
        // only the sum over all of the light keeps the color.
        let mut around = [0; 3].map(|_: i32| Vec::with_capacity(ring.len()));
        // A light only adds to what is behind it, so that can't be brighter than the light.
        let most = peak_of(mean);
        for &(x, y) in ring.iter().filter(|&&(x, y)| mean.at(x, y) <= most) {
            let Rgb(pixel) = image.get_pixel(x as u32, y as u32);
            for (levels, &level) in around.iter_mut().zip(pixel) {
                levels.push(f64::from(level));
            }
        }
        let [red, green, blue] = around;
        let around = [red, green, blue].map(|mut levels| median(&mut levels).unwrap_or(0.0));
        let mut color = [0.0; 3];
        for &(x, y) in disc.iter().filter(|&&(x, y)| gray.at(x, y) > bright) {
            let Rgb(pixel) = image.get_pixel(x as u32, y as u32);
            for ((sum, &level), around) in color.iter_mut().zip(pixel).zip(around) {
                *sum += f64::from(level) - around;
            }
        }
        let all: f64 = color.iter().sum();
        if all <= 0.0 {
            return None;
        }
        Some(Self {
            center: Point2::new(spot.x as f64, spot.y as f64) + shift,
            diameter: 2.0 * (above_half / std::f64::consts::PI).sqrt(),
            contrast,
            flux: sum / (peak - floor) * peak_of(mean),
            tint: [color[0] - color[1], color[2] - color[1]].map(|c| c / all),
        })
    }
}

/// The number of pixels at `level` or above that touch the brightest one of `spot`, or `None` if
/// they reach farther than `reach` pixels from the spot, as a line or a big bright area does.
fn lone_area(gray: &Gray, spot: Spot, level: f64, reach: usize) -> Option<f64> {
    let half = spot.half;
    let peak = (spot.y - half..=spot.y + half)
        .flat_map(|y| (spot.x - half..=spot.x + half).map(move |x| (x, y)))
        .max_by(|&(ax, ay), &(bx, by)| gray.at(ax, ay).total_cmp(&gray.at(bx, by)))?;
    let mut seen = vec![peak];
    let mut next = 0;
    while let Some(&(x, y)) = seen.get(next) {
        next += 1;
        if x.abs_diff(spot.x).max(y.abs_diff(spot.y)) > reach {
            return None;
        }
        for (dx, dy) in [(-1, 0), (1, 0), (0, -1), (0, 1)] {
            let neighbor = (x.wrapping_add_signed(dx), y.wrapping_add_signed(dy));
            let inside = neighbor.0 < gray.width && neighbor.1 < gray.height;
            if inside && gray.at(neighbor.0, neighbor.1) >= level && !seen.contains(&neighbor) {
                seen.push(neighbor);
            }
        }
    }
    Some(seen.len() as f64)
}

/// The middle value, or `None` if there is none. Reorders `values`.
pub(crate) fn median(values: &mut [f64]) -> Option<f64> {
    let middle = values.len() / 2;
    (!values.is_empty()).then(|| *values.select_nth_unstable_by(middle, f64::total_cmp).1)
}

#[cfg(test)]
mod tests;
