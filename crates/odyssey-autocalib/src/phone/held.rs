//! Which way is down for a screen, from how the phone was held for each photo of it.

use nalgebra::{Rotation3, UnitQuaternion, Vector3};

/// The most a screen may lean, in degrees. Beyond this, something is wrong with the readings.
const MAX_LEAN_DEG: f64 = 30.0;
/// The most one measured direction may be from what all of them say together, in degrees. A motion
/// sensor is good to a degree or two.
const MAX_MISS_DEG: f64 = 5.0;

/// How a phone was held: the angles `beta` and `gamma` of a browser's `DeviceOrientationEvent`, in
/// degrees. The third one says which way the phone faced, which has nothing to do with gravity.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Held {
    pub beta_deg: f64,
    pub gamma_deg: f64,
}

impl Held {
    /// Which way is down for the back camera of a phone held like this. The camera's frame has x
    /// to the right, y down and z forward when the phone is upright.
    fn down(self) -> Vector3<f64> {
        let (beta_sin, beta_cos) = self.beta_deg.to_radians().sin_cos();
        let (gamma_sin, gamma_cos) = self.gamma_deg.to_radians().sin_cos();
        Vector3::new(beta_cos * gamma_sin, beta_sin, beta_cos * gamma_cos)
    }
}

/// Which way is down in the screen's frame, from the photos that know it. Each comes with the
/// rotation from the screen's frame to its camera's. `None` without such photos, or when what they
/// say makes no sense.
pub(super) fn down(photos: impl Iterator<Item = (Rotation3<f64>, Held)>) -> Option<Vector3<f64>> {
    let downs: Vec<Vector3<f64>> = photos
        .map(|(to_camera, held)| {
            // A phone held sideways takes a picture that is turned by a quarter against the
            // phone. Whether that follows the phone or the page depends on the browser, so go by
            // what the photo shows: the turn that has the screen upright is the right one.
            [0.0, 0.25, 0.5, 0.75]
                .map(|turns| {
                    let turn = Rotation3::from_axis_angle(
                        &Vector3::z_axis(),
                        turns * std::f64::consts::TAU,
                    );
                    to_camera.inverse() * (turn * held.down())
                })
                .into_iter()
                .max_by(|a, b| a.y.total_cmp(&b.y))
                .expect("there are four turns")
        })
        .collect();
    agreed(&downs)
}

/// What several measurements of which way is down say together, each in the screen's frame. `None`
/// without any, when they contradict each other, or when no screen hangs like that.
pub(crate) fn agreed(downs: &[Vector3<f64>]) -> Option<Vector3<f64>> {
    let together = downs.iter().sum::<Vector3<f64>>().try_normalize(1e-6)?;
    // Comparisons with NaN are false, so a reading that is not a number fails too.
    let alike = |down| together.angle(down) <= MAX_MISS_DEG.to_radians();
    (can_be_down(&together) && downs.iter().all(alike)).then_some(together)
}

/// Whether a screen can hang so that `down` points down in its frame.
pub fn can_be_down(down: &Vector3<f64>) -> bool {
    down.norm() > 0.0 && down.angle(&Vector3::y()) <= MAX_LEAN_DEG.to_radians()
}

/// The rotation from a frame with gravity along `y` to the screen's, for a screen where `down`
/// points down.
pub(crate) fn upright(down: &Vector3<f64>) -> UnitQuaternion<f64> {
    // The aligned frame looks at the screen straight on, as far as gravity lets it.
    let y = down.normalize();
    let x = y.cross(&Vector3::z()).normalize();
    let z = x.cross(&y);
    UnitQuaternion::from_rotation_matrix(&Rotation3::from_basis_unchecked(&[x, y, z]))
}

#[cfg(test)]
pub(super) mod tests;
