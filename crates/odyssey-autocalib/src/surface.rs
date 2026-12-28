//! The shape of a projected picture, as a grid that reaches its edges.

use nalgebra::{DMatrix, Dyn, Matrix3, OMatrix, Point2, Point3, U3, Vector3};
use odyssey_common::ScreenSurface;

use crate::plane::{apply_homography, fit_homography};

/// Cells of the grid for each picture height. Between two of its points the grid is flat, so
/// they are closer together than the dots.
const CELLS_PER_HEIGHT: f64 = 20.0;
/// How much the grid may miss a dot to be smoother. The larger, the smoother.
const SMOOTHING: f64 = 1e-4;

/// The grid through `dots`: places in the picture, `(u, v)`, and where they are in meters.
///
/// What a crooked picture does is one projective map. The rest is the screen's waves, and a thin
/// plate bent through the dots follows those. It also covers the picture's edges and the QR
/// code, where there are no dots.
pub(crate) fn through(dots: &[(Point2<f64>, Point3<f64>)], aspect: f64) -> Option<ScreenSurface> {
    let places: Vec<Point2<f64>> = dots.iter().map(|(uv, _)| *uv).collect();
    let flat: Vec<Point2<f64>> = dots.iter().map(|(_, at)| at.xy()).collect();
    let crooked = fit_homography(&places, &flat)?;
    let waves: Vec<Vector3<f64>> = dots
        .iter()
        .map(|(uv, at)| Some(at.coords - on_plane(&crooked, *uv)?))
        .collect::<Option<_>>()?;
    let in_heights = |uv: Point2<f64>| Point2::new(uv.x * aspect, uv.y);
    let plate = Plate::bend(places.iter().map(|uv| in_heights(*uv)).collect(), &waves)?;

    let cells = |length: f64| (CELLS_PER_HEIGHT * length).round().max(1.0) as u32;
    let (columns, rows) = (cells(aspect) + 1, cells(1.0) + 1);
    let positions_m = (0..rows)
        .flat_map(|row| (0..columns).map(move |column| (column, row)))
        .map(|(column, row)| {
            let uv = Point2::new(
                f64::from(column) / f64::from(columns - 1),
                f64::from(row) / f64::from(rows - 1),
            );
            let at = on_plane(&crooked, uv)? + plate.at(in_heights(uv));
            // Hundredths of a millimeter, so that a result stays small enough to send.
            Some([at.x, at.y, at.z].map(|v| (v * 1e5).round() / 1e5))
        })
        .collect::<Option<_>>()?;
    Some(ScreenSurface {
        columns,
        rows,
        positions_m,
    })
}

/// The projective map from meters on the screen's plane to `(u, v)` that fits `surface` best.
pub(crate) fn planar_fit(surface: &ScreenSurface) -> Option<Matrix3<f64>> {
    let last = |count: u32| f64::from(count - 1);
    let places: Vec<Point2<f64>> = (0..surface.rows)
        .flat_map(|row| (0..surface.columns).map(move |column| (column, row)))
        .map(|(column, row)| {
            Point2::new(
                f64::from(column) / last(surface.columns),
                f64::from(row) / last(surface.rows),
            )
        })
        .collect();
    let flat: Vec<Point2<f64>> = surface
        .positions_m
        .iter()
        .map(|&[x, y, _]| Point2::new(x, y))
        .collect();
    fit_homography(&flat, &places)
}

fn on_plane(crooked: &Matrix3<f64>, uv: Point2<f64>) -> Option<Vector3<f64>> {
    apply_homography(crooked, uv).map(|p| p.coords.push(0.0))
}

/// A thin plate that bends as little as it can to pass close to given heights, once for each of
/// three axes.
struct Plate {
    supports: Vec<Point2<f64>>,
    /// The pull of each support, then an offset and the slopes across and down.
    pulls: OMatrix<f64, Dyn, U3>,
}

impl Plate {
    fn bend(supports: Vec<Point2<f64>>, heights: &[Vector3<f64>]) -> Option<Self> {
        let count = supports.len();
        let mut equations = DMatrix::zeros(count + 3, count + 3);
        let mut wanted = OMatrix::<f64, Dyn, U3>::zeros(count + 3);
        for (i, a) in supports.iter().enumerate() {
            for (j, b) in supports.iter().enumerate() {
                equations[(i, j)] = bending(a, b);
            }
            equations[(i, i)] += SMOOTHING;
            for (j, v) in [1.0, a.x, a.y].into_iter().enumerate() {
                equations[(i, count + j)] = v;
                equations[(count + j, i)] = v;
            }
            wanted.set_row(i, &heights[i].transpose());
        }
        let pulls = equations.lu().solve(&wanted)?;
        Some(Self { supports, pulls })
    }

    fn at(&self, place: Point2<f64>) -> Vector3<f64> {
        let shares = self.supports.iter().map(|s| bending(s, &place));
        shares
            .chain([1.0, place.x, place.y])
            .enumerate()
            .map(|(i, share)| self.pulls.row(i).transpose() * share)
            .sum()
    }
}

/// How a thin plate bends at `b` when it is pulled at `a`.
fn bending(a: &Point2<f64>, b: &Point2<f64>) -> f64 {
    let squared = (a - b).norm_squared();
    if squared > 0.0 {
        0.5 * squared * squared.ln()
    } else {
        0.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pattern::{Pattern, Picture};

    const ASPECT: f64 = 16.0 / 9.0;

    /// Where a crooked picture two meters wide shows `uv` on a screen with waves.
    fn place(uv: Point2<f64>) -> Point3<f64> {
        let smaller = 1.0 + 0.03 * uv.y - 0.02 * uv.x;
        let (x, y) = (2.0 * uv.x / smaller, 1.125 * uv.y / smaller);
        let wave = (7.0 * x + 0.5 * y).sin();
        Point3::new(x, y + 0.004 * wave, 0.006 * wave)
    }

    fn dots() -> Vec<(Point2<f64>, Point3<f64>)> {
        let pattern = Pattern::with_code(ASPECT, Picture::Projected);
        let shown = pattern.dots().iter().filter(|dot| !dot.covered);
        shown.map(|dot| (dot.uv(), place(dot.uv()))).collect()
    }

    #[test]
    fn the_grid_follows_the_dots_and_reaches_the_edges() {
        let surface = through(&dots(), ASPECT).unwrap();
        surface.validate().unwrap();
        let error = |uv| (surface.point_at_uv(uv).unwrap() - place(uv).coords).norm();
        for (uv, _) in dots() {
            assert!(error(uv) < 0.0005, "{uv:?} is {} m off", error(uv));
        }
        // Under the code, and at the edges.
        for (u, v) in [(0.5, 0.5), (0.0, 0.0), (1.0, 1.0), (0.0, 0.6), (0.4, 1.0)] {
            let error = error(Point2::new(u, v));
            assert!(error < 0.004, "({u}, {v}) is {error} m off");
        }

        let to_uv = planar_fit(&surface).unwrap();
        let corner = apply_homography(&to_uv, place(Point2::new(1.0, 1.0)).xy()).unwrap();
        assert!((corner - Point2::new(1.0, 1.0)).norm() < 0.005, "{corner}");
    }

    #[test]
    fn too_few_dots_give_no_grid() {
        assert_eq!(through(&dots()[..3], ASPECT), None);
        assert_eq!(through(&[], ASPECT), None);
    }
}
