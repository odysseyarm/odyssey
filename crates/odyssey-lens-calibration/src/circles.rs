//! Finds a grid of dark circles on a light background.

use nalgebra::{Matrix2, Matrix3, SymmetricEigen, Vector2};

use crate::Target;
use crate::geometry::{apply, homography, hull, simplify};
use crate::picture::Picture;

/// Brightness levels the picture is split at.
const LEVELS: std::ops::Range<u8> = 30..230;
const LEVEL_STEP: usize = 10;
/// A circle must show at this many levels.
const LEAST_LEVELS: usize = 2;
/// Smallest circle in pixels, and the largest as a share of the picture.
const LEAST_AREA: f64 = 12.0;
const MOST_AREA: f64 = 0.1;
/// How much of its best-fitting ellipse a spot must fill, and how narrow the ellipse may be.
const LEAST_FILL: f64 = 0.93;
const LEAST_WIDTH: f64 = 0.3;

/// A dark spot in the shape of an ellipse.
#[derive(Clone, Debug)]
struct Spot {
    center: Vector2<f64>,
    /// How its pixels are spread around the center.
    spread: Matrix2<f64>,
    area: f64,
}

/// Every circle center in the order of [`Target::points`], or `None` if some are missing.
pub(crate) fn find(picture: &Picture, target: &Target) -> Option<Vec<[f64; 2]>> {
    let board: Vec<_> = target.points().into_iter().map(Vector2::from).collect();
    let spots = spots(picture);
    let centers = grid(&spots, &board)?;
    Some(centers.into_iter().map(Into::into).collect())
}

fn spots(picture: &Picture) -> Vec<Spot> {
    let mut circles: Vec<Vec<Spot>> = Vec::new();
    for level in LEVELS.step_by(LEVEL_STEP) {
        for spot in spots_below(picture, level) {
            let same = circles.iter_mut().find(|circle| {
                circle.last().is_some_and(|last| {
                    let radius = (last.area.min(spot.area) / std::f64::consts::PI).sqrt();
                    (last.center - spot.center).norm() < 0.5 * radius
                })
            });
            match same {
                Some(circle) => circle.push(spot),
                None => circles.push(vec![spot]),
            }
        }
    }
    circles
        .into_iter()
        .filter(|levels| levels.len() >= LEAST_LEVELS)
        .map(|mut levels| refine(picture, levels.swap_remove(levels.len() / 2)))
        .collect()
}

/// Connected dark areas that look like a filled ellipse and do not touch the picture's edge.
fn spots_below(picture: &Picture, level: u8) -> Vec<Spot> {
    let image = picture.image();
    let (width, height) = (image.width() as usize, image.height() as usize);
    let pixels = image.as_raw();
    let mut seen = vec![false; pixels.len()];
    let mut spots = Vec::new();
    for start in 0..pixels.len() {
        if seen[start] || pixels[start] > level {
            continue;
        }
        seen[start] = true;
        let mut open = vec![start];
        let mut area = Vec::new();
        let mut cut_off = false;
        while let Some(index) = open.pop() {
            let (x, y) = (index % width, index / width);
            area.push(Vector2::new(x as f64, y as f64));
            if x == 0 || y == 0 || x == width - 1 || y == height - 1 {
                cut_off = true;
                continue;
            }
            for next in [index - 1, index + 1, index - width, index + width] {
                if !seen[next] && pixels[next] <= level {
                    seen[next] = true;
                    open.push(next);
                }
            }
        }
        let count = area.len() as f64;
        if cut_off || count < LEAST_AREA || count > MOST_AREA * pixels.len() as f64 {
            continue;
        }
        let spot = Spot::new(&area);
        let widths = SymmetricEigen::new(spot.spread).eigenvalues;
        let (narrow, wide) = (widths.min(), widths.max());
        let ellipse = 4.0 * std::f64::consts::PI * (narrow * wide).sqrt();
        if count >= LEAST_FILL * ellipse && narrow >= LEAST_WIDTH * LEAST_WIDTH * wide {
            spots.push(spot);
        }
    }
    spots
}

impl Spot {
    fn new(pixels: &[Vector2<f64>]) -> Self {
        let area = pixels.len() as f64;
        let center = pixels.iter().sum::<Vector2<f64>>() / area;
        // A pixel is a square and not a point, which adds 1/12 to the spread.
        let spread = pixels
            .iter()
            .map(|pixel| (pixel - center) * (pixel - center).transpose())
            .sum::<Matrix2<f64>>()
            / area
            + Matrix2::from_diagonal_element(1.0 / 12.0);
        Self {
            center,
            spread,
            area,
        }
    }
}

/// Finds the center of a spot to a fraction of a pixel, from where its edge is in each direction.
///
/// The edge is where the brightness is halfway between the spot's and that of the paper next to it.
/// Each direction is judged alone, so a shadow across the target does not move the center.
fn refine(picture: &Picture, spot: Spot) -> Spot {
    const DIRECTIONS: u32 = 64;
    const ROUNDS: usize = 3;
    // The spot is an ellipse. In a frame where it is a circle with radius 1 around its center, the
    // edge of a filled one is 2 standard deviations out.
    let axes = SymmetricEigen::new(spot.spread);
    let radii = axes.eigenvalues.map(|variance| 2.0 * variance.sqrt());
    let to_picture = axes.eigenvectors * Matrix2::from_diagonal(&radii);
    let mut center = spot.center;
    for _ in 0..ROUNDS {
        let outline: Option<Vec<_>> = (0..DIRECTIONS)
            .map(|step| {
                let angle = std::f64::consts::TAU * f64::from(step) / f64::from(DIRECTIONS);
                let direction = Vector2::new(angle.cos(), angle.sin());
                let along = to_picture * direction;
                Some(direction * edge(|radius| picture.at(&(center + along * radius)))?)
            })
            .collect();
        let Some(outline) = outline else {
            return spot;
        };
        center += to_picture * middle(&outline);
    }
    Spot { center, ..spot }
}

/// How far from a spot's center its edge is, given the brightness at each distance. The picture may
/// end behind the edge.
fn edge(brightness: impl Fn(f64) -> Option<f64>) -> Option<f64> {
    /// The search goes from well inside to where the next circle may start, in the spot's radii.
    const START: f64 = 0.5;
    const INSIDE_STEPS: usize = 10;
    const STEPS: usize = 50;
    const STEP: f64 = 0.02;
    let values: Vec<_> = (0..=STEPS)
        .map_while(|step| brightness(START + STEP * step as f64))
        .collect();
    let dark = values.get(..INSIDE_STEPS)?.iter().sum::<f64>() / INSIDE_STEPS as f64;
    let light = values.iter().copied().fold(0.0, f64::max);
    let half = f64::midpoint(dark, light);
    let last_dark = values
        .windows(2)
        .position(|pair| pair[0] <= half && pair[1] > half)?;
    let (before, after) = (values[last_dark], values[last_dark + 1]);
    Some(START + STEP * (last_dark as f64 + (half - before) / (after - before)))
}

/// The middle of the area inside an outline.
fn middle(outline: &[Vector2<f64>]) -> Vector2<f64> {
    let mut area = 0.0;
    let mut sum = Vector2::zeros();
    for (a, b) in outline.iter().zip(outline.iter().cycle().skip(1)) {
        let part = a.perp(b);
        area += part;
        sum += (a + b) * part;
    }
    sum / (3.0 * area)
}

/// Matches spots to the circles of the board.
///
/// A grid looks the same upside down, so the match whose first circle is nearest to the picture's
/// top-left corner wins.
fn grid(spots: &[Spot], board: &[Vector2<f64>]) -> Option<Vec<Vector2<f64>>> {
    let spots = usual_sizes(spots, board.len())?;
    let centers: Vec<_> = spots.iter().map(|spot| spot.center).collect();
    let radius = spots
        .iter()
        .map(|spot| (spot.area / std::f64::consts::PI).sqrt())
        .fold(f64::MAX, f64::min);
    let corners = hull(board);
    let mut seen = hull(&centers);
    simplify(&mut seen, corners.len());
    if seen.len() != corners.len() {
        return None;
    }
    // Perspective keeps the order of the outer corners, but any of them can be the first.
    (0..corners.len())
        .filter_map(|_| {
            seen.rotate_left(1);
            let map = homography(&corners, &seen)?;
            matched(&map, board, &centers, 1.5 * radius)
        })
        .min_by(|a, b| a[0].sum().total_cmp(&b[0].sum()))
}

/// The `count` spots whose size is closest to the usual one.
fn usual_sizes(spots: &[Spot], count: usize) -> Option<Vec<Spot>> {
    if spots.len() < count {
        return None;
    }
    let mut spots = spots.to_vec();
    spots.sort_by(|a, b| a.area.total_cmp(&b.area));
    let usual = spots[spots.len() / 2].area;
    let unusual = |spot: &Spot| (spot.area / usual).ln().abs();
    spots.sort_by(|a, b| unusual(a).total_cmp(&unusual(b)));
    spots.truncate(count);
    Some(spots)
}

/// The center nearest to where `map` puts each point of the board. `None` if one is farther away
/// than `most` or is the nearest of two points.
fn matched(
    map: &Matrix3<f64>,
    board: &[Vector2<f64>],
    centers: &[Vector2<f64>],
    most: f64,
) -> Option<Vec<Vector2<f64>>> {
    let mut free = centers.to_vec();
    board
        .iter()
        .map(|point| {
            let expected = apply(map, point);
            let distance = |center: &Vector2<f64>| (center - expected).norm();
            let nearest = (0..free.len())
                .min_by(|a, b| distance(&free[*a]).total_cmp(&distance(&free[*b])))?;
            (distance(&free[nearest]) <= most).then(|| free.swap_remove(nearest))
        })
        .collect()
}
