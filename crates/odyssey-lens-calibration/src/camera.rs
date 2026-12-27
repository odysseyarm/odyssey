//! OpenCV's camera model: a pinhole camera with radial and tangential lens distortion.

use nalgebra::{Matrix2, Matrix2x3, SMatrix, Vector2, Vector3};

/// How many numbers describe a camera.
pub(crate) const LENS: usize = 9;

/// A camera and its lens. All lengths are in pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Camera {
    pub focal: Vector2<f64>,
    pub center: Vector2<f64>,
    /// In OpenCV's order: `k1, k2, p1, p2, k3`.
    pub distortion: [f64; 5],
}

impl Camera {
    /// The pixel that sees `point`, which lies in front of the camera with `x` to the right, `y`
    /// down and `z` away from it.
    pub fn project(&self, point: &Vector3<f64>) -> Vector2<f64> {
        let flat = Vector2::new(point.x / point.z, point.y / point.z);
        self.pixel(&self.distort(&flat))
    }

    /// Where in the undistorted picture plane at distance 1 `pixel` looks.
    pub fn undistort(&self, pixel: &Vector2<f64>) -> Vector2<f64> {
        let seen = (pixel - self.center).component_div(&self.focal);
        let mut flat = seen;
        for _ in 0..50 {
            let next = flat + (seen - self.distort(&flat));
            // Outside of what the lens can show, the steps grow without end.
            if !next.iter().all(|value| value.abs() < 1e3) {
                return seen;
            }
            let moved = (next - flat).norm();
            flat = next;
            if moved < 1e-12 {
                break;
            }
        }
        flat
    }

    pub(crate) fn pixel(&self, distorted: &Vector2<f64>) -> Vector2<f64> {
        distorted.component_mul(&self.focal) + self.center
    }

    pub(crate) fn distort(&self, flat: &Vector2<f64>) -> Vector2<f64> {
        let [k1, k2, p1, p2, k3] = self.distortion;
        let (x, y) = (flat.x, flat.y);
        let r2 = flat.norm_squared();
        let radial = 1.0 + r2 * (k1 + r2 * (k2 + r2 * k3));
        Vector2::new(
            x * radial + 2.0 * p1 * x * y + p2 * (r2 + 2.0 * x * x),
            y * radial + p1 * (r2 + 2.0 * y * y) + 2.0 * p2 * x * y,
        )
    }

    /// [`Self::project`] with how the pixel moves with the point, and with the camera's numbers
    /// in the order `fx, fy, cx, cy, k1, k2, p1, p2, k3`.
    pub(crate) fn project_and_derive(
        &self,
        point: &Vector3<f64>,
    ) -> (Vector2<f64>, Matrix2x3<f64>, SMatrix<f64, 2, LENS>) {
        let [k1, k2, p1, p2, k3] = self.distortion;
        let (x, y) = (point.x / point.z, point.y / point.z);
        let flat = Vector2::new(x, y);
        let distorted = self.distort(&flat);
        let r2 = flat.norm_squared();
        let radial = 1.0 + r2 * (k1 + r2 * (k2 + r2 * k3));
        let radial_slope = k1 + r2 * (2.0 * k2 + r2 * 3.0 * k3);
        let mixed = 2.0 * (x * y * radial_slope + p1 * x + p2 * y);
        let by_flat = Matrix2::new(
            radial + 2.0 * x * x * radial_slope + 2.0 * p1 * y + 6.0 * p2 * x,
            mixed,
            mixed,
            radial + 2.0 * y * y * radial_slope + 6.0 * p1 * y + 2.0 * p2 * x,
        );
        let flat_by_point = Matrix2x3::new(1.0, 0.0, -x, 0.0, 1.0, -y) / point.z;
        let focal = Matrix2::from_diagonal(&self.focal);
        let (r4, r6) = (r2 * r2, r2 * r2 * r2);
        let (fx, fy) = (self.focal.x, self.focal.y);
        #[rustfmt::skip]
        let by_lens = SMatrix::<f64, 2, LENS>::from_row_slice(&[
            distorted.x, 0.0, 1.0, 0.0, fx * x * r2, fx * x * r4, fx * 2.0 * x * y, fx * (r2 + 2.0 * x * x), fx * x * r6,
            0.0, distorted.y, 0.0, 1.0, fy * y * r2, fy * y * r4, fy * (r2 + 2.0 * y * y), fy * 2.0 * x * y, fy * y * r6,
        ]);
        (
            self.pixel(&distorted),
            focal * by_flat * flat_by_point,
            by_lens,
        )
    }

    /// This camera after a small change of its numbers, in the order of [`Self::project_and_derive`].
    pub(crate) fn changed(&self, by: &SMatrix<f64, LENS, 1>) -> Self {
        let mut distortion = self.distortion;
        for (value, change) in distortion.iter_mut().zip(by.iter().skip(4)) {
            *value += change;
        }
        Self {
            focal: self.focal + Vector2::new(by[0], by[1]),
            center: self.center + Vector2::new(by[2], by[3]),
            distortion,
        }
    }
}
