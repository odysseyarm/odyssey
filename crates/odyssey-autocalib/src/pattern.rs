//! The dot pattern shown on the screen and its detection in a color image.
//!
//! White dots sit on a regular grid on black. Three grid corners (top left,
//! top right, bottom left) carry larger *anchor* dots. The bottom right stays
//! normal. The anchors break the four-fold rotational ambiguity of the grid and
//! make the corner correspondences unique, so detection needs no pattern
//! dictionary: blobs, anchors, a seed homography, then RANSAC refinement.
//!
//! [`Pattern::with_code`] leaves room for a QR code over the middle dots, so a phone can
//! scan the code and find the screen in the same picture.

use image::RgbImage;
use nalgebra::{Matrix3, Point2};

use crate::camera::Intrinsics;
use crate::plane::{HomographyFit, apply_homography, distort_pixel, ransac_homography};

mod bend;
mod bias;
mod blobs;
mod edges;
mod grid;

use bias::{Debiased, remove_center_bias};
pub use bias::{center_bias, corrected_centers};
use blobs::{Blob, dot_window_half, recenter};
pub(crate) use blobs::{components, find_blobs};
pub use edges::{EdgeCheck, SideSet, check_edges};
use grid::{Matcher, PointIndex, find_seed, refine};

/// The smallest aspect ratio, width over height, the grid is laid out for.
const MIN_ASPECT: f64 = 0.5;
/// The largest aspect ratio the grid is laid out for.
const MAX_ASPECT: f64 = 4.0;
/// The aspect ratio used when the screen's is not a positive finite number.
const DEFAULT_ASPECT: f64 = 16.0 / 9.0;
/// The fewest dots per grid row and column, whatever the aspect ratio.
const MIN_GRID_SIDE: usize = 4;
/// Smallest distance from the screen edge to the first dot row, as a fraction of the
/// screen height.
const GRID_MARGIN_H: f64 = 0.1;
/// Distance between neighboring dots, as a fraction of the screen height.
const GRID_SPACING_H: f64 = 0.1;
/// Distance from the edge to the outer dots of a projected picture, as a fraction of its height.
/// Its shape is only guessed beyond them, so they are as far out as the corner brackets allow.
const PROJECTED_MARGIN_H: f64 = 0.07;
/// Radius of a normal dot as a fraction of the screen height.
const DOT_RADIUS_H: f64 = 0.02;
/// Radius of an anchor dot as a fraction of the screen height.
const ANCHOR_RADIUS_H: f64 = 0.035;
/// The range [`Pattern::with_dot_scale`] clamps its scale to.
const MIN_DOT_SCALE: f64 = 0.5;
const MAX_DOT_SCALE: f64 = 1.4;
/// Thickness of the border ring as a fraction of the screen height.
pub const FRAME_THICKNESS_H: f64 = 0.006;
/// Thickness of the corner brackets' arms as a fraction of the screen height.
const BRACKET_THICKNESS_H: f64 = 0.015;
/// Length of the corner brackets' arms as a fraction of the screen height.
const BRACKET_LENGTH_H: f64 = 0.05;

/// Side of the square kept free for a QR code, quiet zone included, as a fraction of the
/// screen's shorter side.
const CODE_SIDE: f64 = 0.5;
/// The same for a projected picture, whose shape is only guessed under the code. Projected
/// pictures are big, so the code still is. This is as big as it can be without covering another
/// row of dots.
const PROJECTED_CODE_SIDE: f64 = 0.205;
/// Smallest gap between the code's square and a dot that is still shown, as a fraction of the
/// screen height.
const CODE_CLEARANCE_H: f64 = 0.02;

/// Weights of red, green and blue in the brightness of a pixel, out of 256.
const LUMA_WEIGHTS: [u32; 3] = [77, 150, 29];

/// The fewest dots, blobs or matches that can be taken for the pattern. Below this the grid
/// cannot be told from chance.
const MIN_DOTS: usize = 8;
/// Inliers of refits lie within this share of the dot spacing of the model, and within at
/// least [`MIN_INLIER_PX`].
const INLIER_SPACING_SHARE: f64 = 0.08;
/// The same for a projected picture. Waves in its screen move a dot by up to a few centimeters,
/// and its dots are more than ten apart.
const PROJECTED_INLIER_SPACING_SHARE: f64 = 0.3;
/// Smallest inlier distance in pixels, the noise floor of a centroid.
const MIN_INLIER_PX: f64 = 1.0;
/// Dot spacing assumed for the inlier distance when the homography cannot place the center
/// dots.
const FALLBACK_SPACING_PX: f64 = 20.0;
/// RANSAC hypotheses per homography fit.
const RANSAC_ITERATIONS: usize = 200;
/// Fixed seed, so a given image always gives the same detection.
const RANSAC_SEED: u64 = 0x5EED;

/// A rectangle in the pattern's own units, screen heights from the top left corner. See
/// [`Pattern::frame_rects`] and [`Pattern::code_rect`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FrameRect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl FrameRect {
    /// Distance from `(x, y)` to the nearest point of the rectangle, zero inside it.
    fn distance(&self, x: f64, y: f64) -> f64 {
        let dx = x - x.clamp(self.x, self.x + self.width);
        let dy = y - y.clamp(self.y, self.y + self.height);
        dx.hypot(dy)
    }
}

/// One dot of the pattern.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Dot {
    /// Horizontal position, `0` at the left edge and `1` at the right edge.
    pub u: f64,
    /// Vertical position, `0` at the top edge and `1` at the bottom edge.
    pub v: f64,
    /// Radius as a fraction of the screen *height*, so a dot is round for any
    /// aspect ratio.
    pub radius_h: f64,
    pub anchor: bool,
    /// The QR code takes the dot's place, so the dot is not drawn.
    pub covered: bool,
}

impl Dot {
    /// Position as the normalized pattern point `(u, v)`.
    pub(crate) fn uv(&self) -> Point2<f64> {
        Point2::new(self.u, self.v)
    }
}

/// How a picture lies on its screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Picture {
    /// A TV's or monitor's picture: a flat rectangle.
    Flat,
    /// A projector's: it can be crooked, and its screen can have waves.
    Projected,
}

/// Where the grid's columns or rows are, in screen heights.
struct Lines {
    count: usize,
    first: f64,
    spacing: f64,
}

impl Lines {
    /// As many as fit across `extent` with [`GRID_SPACING_H`] between them, in its middle.
    fn centered(extent: f64) -> Self {
        // The epsilon keeps floor() from dropping a row to float error (0.8/0.1).
        let cells = ((extent - 2.0 * GRID_MARGIN_H) / GRID_SPACING_H + 1e-9).floor() as usize;
        let count = (cells + 1).max(MIN_GRID_SIDE);
        Self {
            count,
            first: (extent - (count - 1) as f64 * GRID_SPACING_H) / 2.0,
            spacing: GRID_SPACING_H,
        }
    }

    /// From one edge of a projected picture to the other, about [`GRID_SPACING_H`] apart.
    fn to_edges(extent: f64) -> Self {
        let length = extent - 2.0 * PROJECTED_MARGIN_H;
        let count = ((length / GRID_SPACING_H).round() as usize + 1).max(MIN_GRID_SIDE);
        Self {
            count,
            first: PROJECTED_MARGIN_H,
            spacing: length / (count - 1) as f64,
        }
    }

    fn at(&self, index: usize) -> f64 {
        self.first + index as f64 * self.spacing
    }
}

/// The grid of dots for a screen of a given width-to-height ratio. The same
/// description serves every resolution: the renderer scales it to pixels.
#[derive(Debug, Clone, PartialEq)]
pub struct Pattern {
    picture: Picture,
    aspect: f64,
    cols: usize,
    rows: usize,
    dots: Vec<Dot>,
    code: Option<FrameRect>,
}

impl Pattern {
    /// For a flat picture. `aspect` is screen width divided by screen height.
    pub fn new(aspect: f64) -> Self {
        Self::without_code(aspect, Picture::Flat)
    }

    /// The dots for a depth camera.
    pub fn without_code(aspect: f64, picture: Picture) -> Self {
        let aspect = if aspect.is_finite() && aspect > 0.0 {
            aspect
        } else {
            DEFAULT_ASPECT
        };
        // Beyond these limits the grid keeps its columns and stretches with the screen.
        let layout = aspect.clamp(MIN_ASPECT, MAX_ASPECT);
        let lines = match picture {
            Picture::Flat => Lines::centered,
            Picture::Projected => Lines::to_edges,
        };
        let (across, down) = (lines(layout), lines(1.0));
        let (cols, rows) = (across.count, down.count);
        let mut dots = Vec::with_capacity(cols * rows);
        for row in 0..rows {
            for col in 0..cols {
                let anchor =
                    row == 0 && (col == 0 || col == cols - 1) || row == rows - 1 && col == 0;
                dots.push(Dot {
                    u: across.at(col) / layout,
                    v: down.at(row),
                    radius_h: if anchor {
                        ANCHOR_RADIUS_H
                    } else {
                        DOT_RADIUS_H
                    },
                    anchor,
                    covered: false,
                });
            }
        }
        Self {
            picture,
            aspect,
            cols,
            rows,
            dots,
            code: None,
        }
    }

    /// The dots for a phone, with a square for a QR code in the middle. The dots it touches
    /// are marked [`Dot::covered`].
    pub fn with_code(aspect: f64, picture: Picture) -> Self {
        let mut pattern = Self::without_code(aspect, picture);
        let aspect = pattern.aspect;
        let side = match picture {
            Picture::Flat => CODE_SIDE,
            Picture::Projected => PROJECTED_CODE_SIDE,
        } * aspect.min(1.0);
        let code = FrameRect {
            x: (aspect - side) / 2.0,
            y: (1.0 - side) / 2.0,
            width: side,
            height: side,
        };
        for dot in &mut pattern.dots {
            let gap = code.distance(dot.u * aspect, dot.v) - dot.radius_h;
            dot.covered = gap < CODE_CLEARANCE_H;
        }
        pattern.code = Some(code);
        pattern
    }

    /// The same with every dot radius multiplied by `scale`,
    /// clamped to `0.5..=1.4` so neighboring dots stay apart. Larger dots help
    /// low-resolution cameras and stress the perspective correction.
    #[must_use]
    pub fn with_dot_scale(mut self, scale: f64) -> Self {
        let scale = if scale.is_finite() {
            scale.clamp(MIN_DOT_SCALE, MAX_DOT_SCALE)
        } else {
            1.0
        };
        for dot in &mut self.dots {
            dot.radius_h *= scale;
        }
        self
    }

    pub fn picture(&self) -> Picture {
        self.picture
    }

    pub fn aspect(&self) -> f64 {
        self.aspect
    }

    /// The border ring and corner brackets as filled white rectangles, in the
    /// pattern's own units: `x` runs `0..aspect` and `y` runs `0..1`, both in
    /// screen heights, so the same numbers draw at any resolution.
    ///
    /// The ring sits on the image's outermost pixels. Where a display crops
    /// the image the ring disappears, which is how [`check_edges`] notices
    /// overscan. The brackets are thicker, so a cropped corner stays easy to
    /// see even when a thin ring blurs away.
    pub fn frame_rects(&self) -> Vec<FrameRect> {
        let (width, ring, thickness, length) = (
            self.aspect,
            FRAME_THICKNESS_H,
            BRACKET_THICKNESS_H,
            BRACKET_LENGTH_H,
        );
        let rect = |x, y, w, h| FrameRect {
            x,
            y,
            width: w,
            height: h,
        };
        let mut rects = vec![
            rect(0.0, 0.0, width, ring),
            rect(0.0, 1.0 - ring, width, ring),
            rect(0.0, 0.0, ring, 1.0),
            rect(width - ring, 0.0, ring, 1.0),
        ];
        for (x, y) in [
            (0.0, 0.0),
            (width - length, 0.0),
            (0.0, 1.0 - thickness),
            (width - length, 1.0 - thickness),
        ] {
            rects.push(rect(x, y, length, thickness));
        }
        for (x, y) in [
            (0.0, 0.0),
            (width - thickness, 0.0),
            (0.0, 1.0 - length),
            (width - thickness, 1.0 - length),
        ] {
            rects.push(rect(x, y, thickness, length));
        }
        rects
    }

    /// Where the QR code goes, its quiet zone included, or `None` for a pattern without one.
    pub fn code_rect(&self) -> Option<FrameRect> {
        self.code
    }

    /// Grid size as `(columns, rows)`.
    pub fn grid(&self) -> (usize, usize) {
        (self.cols, self.rows)
    }

    /// Dots in row-major order, top row first, including those marked [`Dot::covered`].
    pub fn dots(&self) -> &[Dot] {
        &self.dots
    }

    /// How many dots the screen shows.
    pub fn shown_dots(&self) -> usize {
        self.dots.iter().filter(|dot| !dot.covered).count()
    }

    fn index(&self, col: usize, row: usize) -> usize {
        row * self.cols + col
    }

    fn dot_at(&self, col: usize, row: usize) -> &Dot {
        &self.dots[self.index(col, row)]
    }
}

/// Why no pattern was found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DetectFailure {
    /// Fewer than 8 dot-like blobs in the image.
    NoDots { blobs: usize },
    /// Dots are visible but no anchor triple with a consistent grid.
    NoGrid { blobs: usize },
}

impl std::fmt::Display for DetectFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NoDots { blobs } => write!(f, "only {blobs} dot-like spots were found"),
            Self::NoGrid { blobs } => write!(
                f,
                "{blobs} dot-like spots were found, too few of them on the pattern's grid"
            ),
        }
    }
}

/// A detected dot paired with its place in the pattern.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Correspondence {
    /// Index into [`Pattern::dots`].
    pub index: usize,
    /// Normalized pattern position `(u, v)`.
    pub pattern: Point2<f64>,
    /// Estimated image of the dot's true center in the pinhole pixel grid,
    /// i.e. with lens distortion and the perspective bias of the dot's
    /// elliptical image removed.
    pub pixel: Point2<f64>,
    /// Measured centroid of the dot's image, undistorted but not corrected for
    /// perspective. Differs from `pixel` by [`center_bias`].
    pub centroid: Point2<f64>,
    /// Centroid in the raw image.
    pub raw: Point2<f64>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DetectionQuality {
    pub matched: usize,
    pub expected: usize,
    /// Root-mean-square distance between detected centers and the fitted
    /// homography's prediction, in undistorted pixels.
    pub rms_px: f64,
    /// Typical pixel distance between neighboring dots.
    pub spacing_px: f64,
    /// Dot-like blobs found, including ones that matched nothing.
    pub blobs: usize,
}

impl DetectionQuality {
    pub fn completeness(&self) -> f64 {
        self.matched as f64 / self.expected as f64
    }
}

#[derive(Debug, Clone)]
pub struct Detection {
    pub correspondences: Vec<Correspondence>,
    /// Maps normalized pattern coordinates to undistorted pixels.
    pub homography: Matrix3<f64>,
    /// Screen corners (top left, top right, bottom right, bottom left) in the
    /// raw image, extrapolated from the grid.
    pub quad_px: [Point2<f64>; 4],
    pub quality: DetectionQuality,
}

/// A dot matched to the blob that shows it.
#[derive(Debug, Clone, Copy)]
struct Match {
    /// Index into [`Pattern::dots`].
    dot: usize,
    /// Index into the blob list.
    blob: usize,
}

/// The pattern positions `(u, v)` of the matched dots, in the order of `matches`.
fn dot_positions(pattern: &Pattern, matches: &[Match]) -> Vec<Point2<f64>> {
    matches.iter().map(|m| pattern.dots[m.dot].uv()).collect()
}

/// Whether the turn `a -> b -> c` is clockwise or straight. The corners of a projected
/// screen, taken top left, top right, bottom right, bottom left, always turn the other way.
fn turns_wrong_way(a: Point2<f64>, b: Point2<f64>, c: Point2<f64>) -> bool {
    (b - a).perp(&(c - b)) <= 0.0
}

/// Pixel distance from the grid's center dot to its right or lower neighbor, whichever is
/// closer, under the pattern-to-pixel homography `h`.
fn median_spacing(pattern: &Pattern, h: &Matrix3<f64>) -> Option<f64> {
    let (c, r) = (pattern.cols / 2, pattern.rows / 2);
    let d = |c, r| apply_homography(h, pattern.dot_at(c, r).uv());
    let center = d(c, r)?;
    let right = (d(c + 1, r)? - center).norm();
    let down = (d(c, r + 1)? - center).norm();
    Some(right.min(down))
}

/// Inlier distance in pixels for refits under `h`: a share of the dot spacing, so it scales
/// with how large the screen appears, and never below the centroid noise floor.
fn inlier_threshold(pattern: &Pattern, h: &Matrix3<f64>) -> f64 {
    let spacing = median_spacing(pattern, h).unwrap_or(FALLBACK_SPACING_PX);
    let share = match pattern.picture {
        Picture::Flat => INLIER_SPACING_SHARE,
        Picture::Projected => PROJECTED_INLIER_SPACING_SHARE,
    };
    (share * spacing).max(MIN_INLIER_PX)
}

/// RANSAC homography fit of `src` (pattern positions) to `dst` (pixels).
fn robust_fit(src: &[Point2<f64>], dst: &[Point2<f64>], threshold: f64) -> Option<HomographyFit> {
    ransac_homography(src, dst, threshold, RANSAC_ITERATIONS, RANSAC_SEED)
}

/// Finds the pattern in `image`, a raw (distorted) color frame taken with
/// `intrinsics`.
///
/// # Errors
///
/// Returns [`DetectFailure::NoDots`] when too few blobs are found, and
/// [`DetectFailure::NoGrid`] when no anchor triple yields a grid or the screen corners do not
/// project to finite pixels.
pub fn detect(
    pattern: &Pattern,
    image: &RgbImage,
    intrinsics: &Intrinsics,
) -> Result<Detection, DetectFailure> {
    let mut blobs = find_blobs(image, intrinsics, dot_window_half(image.height()));
    let blob_count = blobs.len();
    if blob_count < MIN_DOTS {
        return Err(DetectFailure::NoDots { blobs: blob_count });
    }
    let no_grid = DetectFailure::NoGrid { blobs: blob_count };

    let index = PointIndex::new(&blobs);
    let matcher = Matcher {
        pattern,
        blobs: &blobs,
        index: &index,
    };
    let seed = find_seed(&matcher).ok_or(no_grid)?;
    let (h, matches) = refine(&matcher, seed).ok_or(no_grid)?;
    let center = |blobs: &mut [Blob], matches: &[Match]| {
        if pattern.code.is_some() {
            for m in matches {
                recenter(image, intrinsics, &mut blobs[m.blob]);
            }
        }
    };
    center(&mut blobs, &matches);
    let threshold = inlier_threshold(pattern, &h);
    let Debiased {
        h,
        mut matches,
        mut centers,
    } = remove_center_bias(pattern, &blobs, h, matches, threshold);
    if pattern.picture == Picture::Projected {
        let matcher = Matcher {
            pattern,
            blobs: &blobs,
            index: &index,
        };
        let bent = bend::follow(&matcher, &h, &matches, threshold);
        center(&mut blobs, &bent);
        for m in bent {
            if let Some(bias) = center_bias(pattern, m.dot, &h) {
                centers.push(blobs[m.blob].undistorted - bias);
                matches.push(m);
            }
        }
        if !bend::has_anchors_in_place(pattern, &blobs, &matches) {
            return Err(no_grid);
        }
    }

    let correspondences = correspondences(pattern, &blobs, &matches, &centers);
    let quality = detection_quality(pattern, &h, &correspondences, blob_count);
    let quad_px = screen_quad(&h, intrinsics).ok_or(no_grid)?;
    Ok(Detection {
        correspondences,
        homography: h,
        quad_px,
        quality,
    })
}

/// The matches as [`Correspondence`]s ordered by dot index. `centers` holds the corrected
/// center of each match, in the order of `matches`.
fn correspondences(
    pattern: &Pattern,
    blobs: &[Blob],
    matches: &[Match],
    centers: &[Point2<f64>],
) -> Vec<Correspondence> {
    let mut order: Vec<usize> = (0..matches.len()).collect();
    order.sort_by_key(|&i| matches[i].dot);
    order
        .into_iter()
        .map(|i| {
            let Match { dot, blob } = matches[i];
            Correspondence {
                index: dot,
                pattern: pattern.dots[dot].uv(),
                pixel: centers[i],
                centroid: blobs[blob].undistorted,
                raw: blobs[blob].raw,
            }
        })
        .collect()
}

fn detection_quality(
    pattern: &Pattern,
    h: &Matrix3<f64>,
    correspondences: &[Correspondence],
    blob_count: usize,
) -> DetectionQuality {
    let squared_error: f64 = correspondences
        .iter()
        .filter_map(|c| apply_homography(h, c.pattern).map(|p| (p - c.pixel).norm_squared()))
        .sum();
    DetectionQuality {
        matched: correspondences.len(),
        expected: pattern.shown_dots(),
        rms_px: (squared_error / correspondences.len() as f64).sqrt(),
        spacing_px: median_spacing(pattern, h).unwrap_or(0.0),
        blobs: blob_count,
    }
}

/// The screen's corners (top left, top right, bottom right, bottom left) in the raw image.
fn screen_quad(h: &Matrix3<f64>, intrinsics: &Intrinsics) -> Option<[Point2<f64>; 4]> {
    let corners = [(0.0, 0.0), (1.0, 0.0), (1.0, 1.0), (0.0, 1.0)];
    let mut quad = [Point2::origin(); 4];
    for (slot, (u, v)) in quad.iter_mut().zip(corners) {
        *slot = distort_pixel(intrinsics, apply_homography(h, Point2::new(u, v))?);
        if !slot.x.is_finite() || !slot.y.is_finite() {
            return None;
        }
    }
    Some(quad)
}

#[cfg(test)]
mod tests;
