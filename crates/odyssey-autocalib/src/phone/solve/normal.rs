//! The normal equations of the fit.
//!
//! A photo's pixels depend on that photo's camera and on one point each, so the points can be
//! solved for one at a time once the cameras are known. That keeps a fit with hundreds of points
//! as fast as one with a few.

use nalgebra::{Cholesky, DMatrix, DVector, Dyn, Matrix3, Matrix3xX, Vector3};

/// One point's part.
#[derive(Debug, Clone)]
pub(super) struct PointPart {
    pub own: Matrix3<f64>,
    /// How the point depends on each unknown of the cameras.
    pub with_cameras: Matrix3xX<f64>,
    pub downhill: Vector3<f64>,
}

#[derive(Debug, Clone)]
pub(super) struct Normal {
    pub cameras: DMatrix<f64>,
    pub downhill: DVector<f64>,
    pub points: Vec<PointPart>,
}

/// What is left for the cameras after the points were solved for, and each point's inverse.
struct Reduced {
    cameras: Cholesky<f64, Dyn>,
    downhill: DVector<f64>,
    points: Vec<Matrix3<f64>>,
}

impl Normal {
    /// Starts from how much each unknown, first the cameras' and then three for each point, is
    /// pulled toward zero, and from the unknowns themselves.
    pub(super) fn new(weights: &DVector<f64>, unknowns: &DVector<f64>, cameras: usize) -> Self {
        let downhill = -unknowns.component_mul(weights);
        let points = (cameras..unknowns.len())
            .step_by(3)
            .map(|first| PointPart {
                own: Matrix3::from_diagonal(&weights.fixed_rows::<3>(first).into_owned()),
                with_cameras: Matrix3xX::zeros(cameras),
                downhill: downhill.fixed_rows::<3>(first).into_owned(),
            })
            .collect();
        Self {
            cameras: DMatrix::from_diagonal(&weights.rows(0, cameras).into_owned()),
            downhill: downhill.rows(0, cameras).into_owned(),
            points,
        }
    }

    /// Levenberg-Marquardt's step for `damping`, in the order of the unknowns. `None` if the
    /// equations have no solution.
    pub(super) fn step(&self, damping: f64) -> Option<DVector<f64>> {
        let reduced = self.reduce(damping)?;
        let cameras = reduced.cameras.solve(&reduced.downhill);
        let mut step = cameras
            .clone()
            .resize_vertically(self.downhill.len() + 3 * self.points.len(), 0.0);
        for (i, (point, inverse)) in self.points.iter().zip(&reduced.points).enumerate() {
            let own = inverse * (point.downhill - &point.with_cameras * &cameras);
            step.fixed_rows_mut::<3>(self.downhill.len() + 3 * i)
                .copy_from(&own);
        }
        Some(step)
    }

    /// The expected covariance of the positions of the points from number `first` on, three rows
    /// for each. `None` if the equations have no solution.
    pub(super) fn covariance(&self, first: usize) -> Option<DMatrix<f64>> {
        let reduced = self.reduce(0.0)?;
        let points = &self.points[first..];
        let inverses = &reduced.points[first..];
        let mut through = DMatrix::zeros(3 * points.len(), self.downhill.len());
        for (i, (point, inverse)) in points.iter().zip(inverses).enumerate() {
            through
                .fixed_rows_mut::<3>(3 * i)
                .copy_from(&(inverse * &point.with_cameras));
        }
        let mut covariance = &through * reduced.cameras.inverse() * through.transpose();
        for (i, inverse) in inverses.iter().enumerate() {
            let mut own = covariance.fixed_view_mut::<3, 3>(3 * i, 3 * i);
            own += inverse;
        }
        Some(covariance)
    }

    fn reduce(&self, damping: f64) -> Option<Reduced> {
        let mut cameras = self.cameras.clone();
        for i in 0..cameras.nrows() {
            cameras[(i, i)] *= 1.0 + damping;
        }
        let mut downhill = self.downhill.clone();
        let mut points = Vec::with_capacity(self.points.len());
        for point in &self.points {
            let mut own = point.own;
            for i in 0..3 {
                own[(i, i)] *= 1.0 + damping;
            }
            let inverse = own.cholesky()?.inverse();
            let through = inverse * &point.with_cameras;
            cameras.gemm_tr(-1.0, &point.with_cameras, &through, 1.0);
            downhill.gemv_tr(-1.0, &through, &point.downhill, 1.0);
            points.push(inverse);
        }
        Some(Reduced {
            cameras: cameras.cholesky()?,
            downhill,
            points,
        })
    }
}
