//! Dots that a bent picture shows away from where one homography puts them.
//!
//! In a strongly bent picture, a homography can also fit well with a part of the dots taken for
//! their neighbors. Only the big dots in the corners show that.

use nalgebra::{Matrix3, Point2, Vector2};

use super::blobs::Blob;
use super::grid::Matcher;
use super::{Match, Pattern};
use crate::plane::apply_homography;

/// How many of the up to eight dots around one have to be matched to tell where it is.
const NEIGHBORS_NEEDED: usize = 2;
/// How much more area than the dots around it makes a dot a big one. An anchor has about three
/// times as much.
const BIG: f64 = 1.6;

/// The dots missing in `matches`, matched to blobs that are free.
///
/// A projector's lens and the waves of a screen bend a picture smoothly. So a dot is about as far
/// from where `h` puts it as the dots around it are, and the search goes from dot to dot. `gate` is
/// how far a blob may be from there, in pixels.
pub(super) fn follow(
    matcher: &Matcher<'_>,
    h: &Matrix3<f64>,
    matches: &[Match],
    gate: f64,
) -> Vec<Match> {
    let (pattern, blobs) = (matcher.pattern, matcher.blobs);
    let straight: Vec<Option<Point2<f64>>> = pattern
        .dots
        .iter()
        .map(|dot| apply_homography(h, dot.uv()))
        .collect();
    let mut shifts: Vec<Option<Vector2<f64>>> = vec![None; pattern.dots.len()];
    let mut free = vec![true; blobs.len()];
    let mut added: Vec<Match> = Vec::new();
    let mut fresh = matches.to_vec();
    while !fresh.is_empty() {
        for m in &fresh {
            shifts[m.dot] = straight[m.dot].map(|at| blobs[m.blob].undistorted - at);
            free[m.blob] = false;
        }
        fresh.clear();
        for (dot, at) in straight.iter().enumerate() {
            if pattern.dots[dot].covered || shifts[dot].is_some() {
                continue;
            }
            let around: Vec<_> = around(pattern.cols, pattern.rows, dot)
                .filter_map(|neighbor| shifts[neighbor])
                .collect();
            let Some(at) = at.filter(|_| around.len() >= NEIGHBORS_NEEDED) else {
                continue;
            };
            let expected = at + around.iter().sum::<Vector2<f64>>() / around.len() as f64;
            let nearest = matcher
                .index
                .within(blobs, expected, gate)
                .filter(|(blob, _)| free[*blob])
                .min_by(|a, b| a.1.total_cmp(&b.1));
            if let Some((blob, _)) = nearest {
                free[blob] = false;
                fresh.push(Match { dot, blob });
            }
        }
        added.extend(&fresh);
    }
    added
}

/// Whether the big dots that were found are where `pattern` has them.
pub(super) fn has_anchors_in_place(pattern: &Pattern, blobs: &[Blob], matches: &[Match]) -> bool {
    let mut areas: Vec<Option<f64>> = vec![None; pattern.dots.len()];
    for m in matches {
        areas[m.dot] = Some(blobs[m.blob].area);
    }
    let is_big = |dot: usize, area: f64| {
        let mut others: Vec<f64> = around(pattern.cols, pattern.rows, dot)
            .filter_map(|neighbor| areas[neighbor])
            .collect();
        others.sort_by(f64::total_cmp);
        let typical = others.get(others.len() / 2);
        typical.is_some_and(|typical| area > BIG * typical)
    };
    let mut anchors = (0..areas.len())
        .filter(|&dot| pattern.dots[dot].anchor)
        .filter_map(|dot| Some(is_big(dot, areas[dot]?)))
        .peekable();
    anchors.peek().is_some() && anchors.all(|big| big)
}

/// The dots around `dot` in a grid of `cols` by `rows`.
fn around(cols: usize, rows: usize, dot: usize) -> impl Iterator<Item = usize> {
    let (col, row) = (dot % cols, dot / cols);
    let near = |at: usize, count: usize| at.saturating_sub(1)..(at + 2).min(count);
    near(row, rows)
        .flat_map(move |r| near(col, cols).map(move |c| r * cols + c))
        .filter(move |&neighbor| neighbor != dot)
}
