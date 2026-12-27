//! Finds a chessboard's inner corners.

use calib_targets_chessboard::{
    ChessboardCorner, ChessboardDetector, ChessboardParams, GrayImageView, default_chess_config,
    detect_corners,
};

use crate::Target;
use crate::picture::Picture;

/// Every inner corner in the order of [`Target::points`], or `None` if some are missing.
pub(crate) fn find(picture: &Picture, target: &Target) -> Option<Vec<[f64; 2]>> {
    let (image, scale) = picture.enlarged();
    let view = GrayImageView {
        width: image.width() as usize,
        height: image.height() as usize,
        data: image.as_raw(),
    };
    let corners = detect_corners(&view, &default_chess_config());
    let scale = f64::from(scale);
    ChessboardParams::sweep_default()
        .into_iter()
        .find_map(|params| {
            let found = ChessboardDetector::new(params).ok()?.detect(&corners)?;
            in_order(&found.corners, target)
        })
        .map(|corners| {
            corners
                .into_iter()
                // Pixel centers have whole numbers in both pictures, so their edges line up at -0.5.
                .map(|corner| corner.map(|value| (value + 0.5) / scale - 0.5))
                .collect()
        })
}

/// Sorts a complete board. The detector counts `u` to the right and `v` down in the picture.
fn in_order(corners: &[ChessboardCorner], target: &Target) -> Option<Vec<[f64; 2]>> {
    let (cols, rows) = (i32::from(target.cols), i32::from(target.rows));
    let wide = corners.iter().map(|corner| corner.grid.u).max()? + 1;
    let high = corners.iter().map(|corner| corner.grid.v).max()? + 1;
    let upright = (wide, high) == (cols, rows);
    if !upright && (wide, high) != (rows, cols) {
        return None;
    }
    let mut ordered = vec![None; usize::from(target.cols) * usize::from(target.rows)];
    for corner in corners {
        let (col, row) = if upright {
            (corner.grid.u, corner.grid.v)
        } else {
            // A quarter turn. Swapping the two would mirror the board.
            (corner.grid.v, rows - 1 - corner.grid.u)
        };
        let index = usize::try_from(row * cols + col).ok()?;
        *ordered.get_mut(index)? =
            Some([f64::from(corner.position.x), f64::from(corner.position.y)]);
    }
    ordered.into_iter().collect()
}
