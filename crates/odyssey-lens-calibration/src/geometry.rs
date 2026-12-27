//! Plane geometry shared by the detectors and the solver.

use nalgebra::{Matrix3, SMatrix, SVector, Vector2};

/// The perspective map that takes each point of `from` to the one in `to`, as closely as possible.
///
/// `None` if there are fewer than four points or if they do not span a plane.
pub(crate) fn homography(from: &[Vector2<f64>], to: &[Vector2<f64>]) -> Option<Matrix3<f64>> {
    if from.len() < 4 || from.len() != to.len() {
        return None;
    }
    let (from_scale, to_scale) = (centered(from)?, centered(to)?);
    let mut normal = SMatrix::<f64, 9, 9>::zeros();
    for (a, b) in from.iter().zip(to) {
        let a = from_scale * a.push(1.0);
        let b = to_scale * b.push(1.0);
        for (first, second, value) in [(0, 6, b.x), (3, 6, b.y)] {
            let mut row = SVector::<f64, 9>::zeros();
            row.fixed_rows_mut::<3>(first).copy_from(&a);
            row.fixed_rows_mut::<3>(second).copy_from(&(-value * a));
            normal += row * row.transpose();
        }
    }
    let eigen = normal.symmetric_eigen();
    let smallest = eigen.eigenvectors.column(eigen.eigenvalues.imin());
    let map = Matrix3::from_row_slice(smallest.as_slice());
    let map = to_scale.try_inverse()? * map * from_scale;
    map.iter().all(|value| value.is_finite()).then_some(map)
}

/// Where the perspective map `map` takes `point`.
pub(crate) fn apply(map: &Matrix3<f64>, point: &Vector2<f64>) -> Vector2<f64> {
    let image = map * point.push(1.0);
    image.xy() / image.z
}

/// Moves the middle of `points` to zero and makes their usual distance from it about 1.
fn centered(points: &[Vector2<f64>]) -> Option<Matrix3<f64>> {
    let count = points.len() as f64;
    let middle = points.iter().sum::<Vector2<f64>>() / count;
    let spread = points.iter().map(|p| (p - middle).norm()).sum::<f64>() / count;
    let scale = 1.0 / spread;
    scale.is_finite().then(|| {
        Matrix3::new(
            scale,
            0.0,
            -scale * middle.x,
            0.0,
            scale,
            -scale * middle.y,
            0.0,
            0.0,
            1.0,
        )
    })
}

/// The corners of the smallest convex shape around `points`, in order of rising angle.
pub(crate) fn hull(points: &[Vector2<f64>]) -> Vec<Vector2<f64>> {
    let mut sorted = points.to_vec();
    sorted.sort_by(|a, b| a.x.total_cmp(&b.x).then(a.y.total_cmp(&b.y)));
    let mut hull = half_hull(sorted.iter());
    hull.extend(half_hull(sorted.iter().rev()));
    hull
}

fn half_hull<'a>(points: impl Iterator<Item = &'a Vector2<f64>>) -> Vec<Vector2<f64>> {
    let mut half: Vec<Vector2<f64>> = Vec::new();
    for point in points {
        while let [.., a, b] = half[..]
            && turn(&a, &b, point) <= 1e-9 * (b - a).norm() * (point - a).norm()
        {
            half.pop();
        }
        half.push(*point);
    }
    // The last point starts the other half.
    half.pop();
    half
}

/// Removes the least important corners of a hull until `keep` are left.
pub(crate) fn simplify(hull: &mut Vec<Vector2<f64>>, keep: usize) {
    while hull.len() > keep.max(3) {
        let count = hull.len();
        let corner = |i: usize| {
            turn(
                &hull[(i + count - 1) % count],
                &hull[i],
                &hull[(i + 1) % count],
            )
        };
        let Some(least) = (0..count).min_by(|a, b| corner(*a).total_cmp(&corner(*b))) else {
            return;
        };
        hull.remove(least);
    }
}

/// Twice the area of a triangle, positive when `a`, `b`, `c` go around in order of rising angle.
fn turn(a: &Vector2<f64>, b: &Vector2<f64>, c: &Vector2<f64>) -> f64 {
    (b - a).perp(&(c - a))
}
