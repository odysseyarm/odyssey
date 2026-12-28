//! How a projector's picture lies on its screen.

use nalgebra::{Matrix3, Point2, Point3, Vector2, Vector3};

use crate::plane::{apply_homography, fit_homography};

/// What keeps a projected picture from being a flat rectangle.
///
/// Everything is in meters in the screen's frame: the origin is the top left corner of the
/// rectangle that the picture should be, and the viewer's side is toward negative `z`.
#[derive(Debug, Clone)]
pub struct Projection {
    lens: Point3<f64>,
    /// Takes the place where a ray meets a screen without waves to the place in the picture.
    straight: Matrix3<f64>,
    crooked: Matrix3<f64>,
    size_m: [f64; 2],
    bend: f64,
    waves: Vec<Wave>,
}

/// A wave of the screen.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Wave {
    pub height_m: f64,
    /// Radians for each meter across and down.
    pub turns: [f64; 2],
    /// Radians at the origin.
    pub start: f64,
}

impl Projection {
    /// A picture that should be `size_m` meters wide and high, thrown from `lens`.
    ///
    /// `corners_m` is where its corners would be without waves: top left, top right, bottom
    /// right, bottom left. Returns `None` if they span no area.
    pub fn new(
        size_m: [f64; 2],
        lens: Point3<f64>,
        corners_m: [Point2<f64>; 4],
        waves: Vec<Wave>,
    ) -> Option<Self> {
        let [w, h] = size_m;
        let corners = [(0.0, 0.0), (w, 0.0), (w, h), (0.0, h)].map(|(x, y)| Point2::new(x, y));
        Some(Self {
            lens,
            straight: fit_homography(&corners_m, &corners)?,
            crooked: fit_homography(&corners, &corners_m)?,
            size_m,
            bend: 0.0,
            waves,
        })
    }

    /// Bends straight lines, as the lens of an ultra short throw projector does. `share` is how
    /// far the picture's corners move outward, as a share of its width. Barrel distortion moves
    /// them inward, so it is negative.
    #[must_use]
    pub fn bent(self, share: f64) -> Self {
        Self {
            bend: share,
            ..self
        }
    }

    /// How far the lens moves a place in the picture.
    fn bend_at(&self, shown: Point2<f64>) -> Vector2<f64> {
        let corner = Vector2::from(self.size_m) / 2.0;
        let out = (shown.coords - corner) / corner.norm();
        out * (out.norm_squared() * self.bend * self.size_m[0])
    }

    /// Where the ray from `origin` in `direction` meets the screen. The waves have to be gentle.
    pub fn meet(&self, origin: Point3<f64>, direction: Vector3<f64>) -> Point3<f64> {
        let mut p = origin;
        for _ in 0..12 {
            let z: f64 = self
                .waves
                .iter()
                .map(|w| w.height_m * (w.start + w.turns[0] * p.x + w.turns[1] * p.y).sin())
                .sum();
            p = origin + direction * ((z - origin.z) / direction.z);
        }
        p
    }

    /// The place in the picture that lights up `p` on the screen, in meters.
    pub fn shown_at(&self, p: Point3<f64>) -> Option<Point2<f64>> {
        let ray = p - self.lens;
        let q = self.lens + ray * (-self.lens.z / ray.z);
        let moved = apply_homography(&self.straight, q.xy())?;
        let mut shown = moved;
        for _ in 0..12 {
            shown = moved - self.bend_at(shown);
        }
        Some(shown)
    }

    /// Where the screen shows a place in the picture. Both are in meters.
    pub fn place_of(&self, shown: Point2<f64>) -> Option<Point3<f64>> {
        let q = apply_homography(&self.crooked, shown + self.bend_at(shown))?;
        Some(self.meet(self.lens, q.coords.push(0.0) - self.lens.coords))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_place_in_the_picture_and_on_the_screen_belong_together() {
        let corners = [[0.01, 0.0], [1.98, 0.02], [2.0, 1.1], [-0.02, 1.12]].map(Point2::from);
        let wave = Wave {
            height_m: 0.008,
            turns: [9.0, 1.0],
            start: 0.4,
        };
        let below = Point3::new(1.0, 1.4, -0.3);
        let projection = Projection::new([2.0, 1.12], below, corners, vec![wave])
            .unwrap()
            .bent(-0.03);
        for shown in [[0.1, 0.1], [1.0, 0.56], [1.9, 1.0]].map(Point2::from) {
            let place = projection.place_of(shown).unwrap();
            let back = projection.shown_at(place).unwrap();
            assert!((back - shown).norm() < 1e-6, "{back} instead of {shown}");
        }
    }
}
