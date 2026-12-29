//! Puts a depth camera's measurements of a screen from several spots together.
//!
//! From one spot, a marker or a dot that is in front of the screen's plane looks like one that is
//! a little to the side, and depth is too noisy to tell them apart. Where rays from different
//! spots meet does, so [`together`] fits all spots at once. Depth still gives the size, and the
//! camera's motion sensor which way is down.

use nalgebra::{Matrix3, Point2, Point3, Rotation3, UnitQuaternion, Vector2, Vector3};
use odyssey_common::{MARKER_PATTERN_LEN, ScreenCalibration};

use crate::camera::{CameraGeometry, Intrinsics};
use crate::pattern::{Correspondence, Detection, Picture};
use crate::phone::max_error_m;
use crate::placement::{Circle, PlacementError, tracker_order};
use crate::plane::{apply_homography, undistort_pixel};
use crate::solve::compose;
use crate::surface;
use crate::views::{Fit, LensRange, Marker, Shown, View, dots_in, spread_deg};

/// The least angle between the two spots that are farthest apart, seen from the screen, in
/// degrees. Rays that meet at a smaller angle don't tell how far in front a dot is.
const MIN_SPREAD_DEG: f64 = 20.0;
/// The most the dots may typically miss their fitted positions, as a share of the image's longer
/// side. More means that the picture or the screen moved between the spots.
const MAX_DOT_SD: f64 = 0.0008;
/// The most the markers may miss their places, as a multiple of what is normal. More means that
/// one of them moved between the spots, or that another light took its place.
const MAX_LIGHT_MISFIT: f64 = 5.0;
/// Expected error of a dot's center in pixels, averaged over a burst. Raised to what the images
/// show if that is more.
const DOT_SD_PX: f64 = 0.05;

/// The camera knows its own lens. What is left is the error of that, and nothing moves in it.
const LENS: LensRange = LensRange {
    focal: 0.003,
    distortion: 0.003,
    center: 0.001,
    refocus: 1e-5,
    stabilized: 1e-5,
};

/// Why measurements from several spots don't give one calibration. The messages are for logs.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum SpotsError {
    #[error("the spots are only {degrees:.0} degrees apart")]
    TooClose { degrees: f64 },
    #[error("the spots don't fit one screen, its dots are {miss_px:.1} px off")]
    Inconsistent { miss_px: f64 },
    #[error("the spots don't show the six markers in the same places")]
    OtherMarkers,
    #[error("the dots give no picture without folds")]
    Folded,
    #[error("a marker could be {:.0} mm off", error_m * 1e3)]
    Uncertain { error_m: f64 },
    #[error("the six markers cannot be told apart for tracking: {0}")]
    Placement(#[from] PlacementError),
}

/// What the camera saw from one spot.
pub(crate) struct Spot<'a> {
    pub dots: &'a [Correspondence],
    /// Takes places in the picture to undistorted color pixels.
    pub unit_to_pixel: Matrix3<f64>,
    /// Where each marker is in the picture, as if it was on the screen's plane.
    pub markers: [Point2<f64>; MARKER_PATTERN_LEN],
    /// The markers in the infrared image.
    pub markers_ir: [Point2<f64>; MARKER_PATTERN_LEN],
    /// Takes the color camera's frame to one with gravity along `y`.
    pub camera_to_aligned: Matrix3<f64>,
}

/// What all spots say together.
#[derive(Debug, Clone)]
pub(crate) struct Together {
    pub calibration: ScreenCalibration<f32>,
    /// The number each marker has in the first spot, in the calibration's order.
    pub order: [usize; MARKER_PATTERN_LEN],
    pub seed_circle: Option<Circle>,
    /// How many dots at least two spots saw.
    pub dots: usize,
    /// How far a projector's screen is from flat, from its highest to its lowest dot, in meters.
    pub uneven_m: Option<f64>,
    /// Expected error of the least certain marker in meters, one standard deviation.
    pub error_m: f64,
}

/// Fits `spots` of a `picture` that is about `size_m` meters wide and high.
///
/// # Errors
///
/// Returns [`SpotsError`] when the spots are too close together, don't fit one screen, or would
/// not give an accurate calibration.
pub(crate) fn together(
    geometry: &CameraGeometry,
    size_m: [f64; 2],
    picture: Picture,
    spots: &[Spot<'_>],
) -> Result<Together, SpotsError> {
    let unusable = SpotsError::Inconsistent {
        miss_px: f64::INFINITY,
    };
    let first = spots.first().ok_or(SpotsError::OtherMarkers)?;
    let focal = geometry.color.fx;
    let dots: Vec<Vec<Correspondence>> = spots
        .iter()
        .map(|spot| {
            let square = |dot: &Correspondence| Correspondence {
                pixel: square_pixel(&geometry.color, focal, dot.pixel),
                ..*dot
            };
            spot.dots.iter().map(square).collect()
        })
        .collect();
    let lights_from = compose(&geometry.ir_to_depth.inverse(), &geometry.color_to_depth);
    let views: Vec<View> = spots
        .iter()
        .zip(&dots)
        .map(|(spot, dots)| {
            let mut view = view(&geometry.color, size_m, &spot.unit_to_pixel, dots)?;
            view.lights_from = lights_from;
            Some(view)
        })
        .collect::<Option<_>>()
        .ok_or(unusable.clone())?;
    let degrees = spread_deg(size_m, &views);

    let mut fit = Fit {
        dots: dots_in(size_m, dots.iter().map(|dots| &**dots).enumerate()),
        views,
        size_m,
        free_dots: picture == Picture::Projected,
        markers: Vec::new(),
        lens: LENS,
        dot_sd: DOT_SD_PX,
    };
    let cameras = fit.run();
    let miss_px = fit.typical_dot_miss(&cameras);
    let long_side = f64::from(geometry.color.width.max(geometry.color.height));
    // Comparisons with NaN are false, so a miss that is not a number fails too.
    let fits = miss_px <= MAX_DOT_SD * long_side;
    if !fits {
        return Err(SpotsError::Inconsistent { miss_px });
    }
    fit.dot_sd = miss_px.max(DOT_SD_PX);

    let labels = labels(size_m, spots).ok_or(SpotsError::OtherMarkers)?;
    fit.markers = first
        .markers
        .iter()
        .enumerate()
        .map(|(marker, place)| {
            let pixels = spots.iter().zip(&labels).map(|(spot, labels)| {
                let seen = spot.markers_ir[labels[marker]];
                let straight = undistort_pixel(&geometry.ir, seen)?;
                Some(square_pixel(&geometry.ir, focal, straight))
            });
            Marker {
                start: Point3::new(place.x * size_m[0], place.y * size_m[1], 0.0),
                pixels: pixels.collect(),
            }
        })
        .collect();
    let unknowns = fit.run_from(cameras.resize_vertically(fit.unknowns(), 0.0));
    if fit.light_misfit(&unknowns).sqrt() > MAX_LIGHT_MISFIT {
        return Err(SpotsError::OtherMarkers);
    }
    // More spots can still mend what follows.
    if degrees < MIN_SPREAD_DEG {
        return Err(SpotsError::TooClose { degrees });
    }
    let error_m = fit.marker_error(&unknowns);
    let accurate = error_m <= max_error_m(picture);
    if !accurate {
        return Err(SpotsError::Uncertain { error_m });
    }

    let places = fit.marker_places(&unknowns);
    let places: [Point3<f64>; MARKER_PATTERN_LEN] = std::array::from_fn(|i| places[i]);
    let order = tracker_order(&places.map(|marker| marker.xy()))?;
    let measured = fit.measured_dots(&unknowns);
    let surface = match picture {
        Picture::Flat => None,
        Picture::Projected => Some(
            surface::through(&measured, size_m[0] / size_m[1])
                .filter(|surface| surface.validate().is_ok())
                .ok_or(SpotsError::Folded)?,
        ),
    };
    let uneven_m = surface
        .is_some()
        .then(|| uneven_m(measured.iter().map(|(_, place)| *place)));
    let downs = spots.iter().enumerate().map(|(index, spot)| {
        let down = spot.camera_to_aligned.transpose() * Vector3::y();
        fit.camera(index, &unknowns).pose.rotation.inverse() * down
    });
    let calibration = ScreenCalibration {
        rotation: upright(downs.sum()).cast(),
        ..crate::phone::calibration(size_m, &order.order.map(|i| places[i]), surface)
    };
    Ok(Together {
        calibration,
        order: order.order,
        seed_circle: order.seed_circle,
        dots: measured.len(),
        uneven_m,
        error_m,
    })
}

/// How far to the side of the screen's middle the camera is that sees `detection`, see
/// [`Pose::side_deg`](crate::views::Pose::side_deg).
pub(crate) fn side_deg(
    geometry: &CameraGeometry,
    aspect: f64,
    detection: &Detection,
) -> Option<f64> {
    // The angle is the same for a screen of any size.
    let size_m = [aspect, 1.0];
    let seen = view(&geometry.color, size_m, &detection.homography, &[])?;
    seen.pose.side_deg(size_m)
}

/// What `dots`, already in [square pixels](square_pixel), show from one spot. `unit_to_pixel`
/// takes places in the picture to the undistorted pixels of `lens`.
fn view(
    lens: &Intrinsics,
    size_m: [f64; 2],
    unit_to_pixel: &Matrix3<f64>,
    dots: &[Correspondence],
) -> Option<View> {
    let Intrinsics {
        fx,
        fy,
        cx,
        cy,
        width,
        height,
        ..
    } = *lens;
    let square = Matrix3::new(1.0, 0.0, -cx, 0.0, fx / fy, -cy * fx / fy, 0.0, 0.0, 1.0);
    let shown = Shown {
        dots,
        homography: &(square * unit_to_pixel),
        focal: fx,
        center: Vector2::zeros(),
        size_px: (width, height),
    };
    View::new(size_m, &shown)
}

/// Where a lens with focal length `focal` both ways and its center at zero shows what `lens`,
/// already without its distortion, shows at `pixel`.
fn square_pixel(lens: &Intrinsics, focal: f64, pixel: Point2<f64>) -> Point2<f64> {
    Point2::new(
        (pixel.x - lens.cx) / lens.fx * focal,
        (pixel.y - lens.cy) / lens.fy * focal,
    )
}

/// The number that each marker of the first spot has in every spot. `None` if they are not the
/// same ones.
fn labels(size_m: [f64; 2], spots: &[Spot<'_>]) -> Option<Vec<[usize; MARKER_PATTERN_LEN]>> {
    /// How far apart two spots may see one marker, in meters. One in front of the screen moves
    /// against it, and markers are farther apart than this.
    const NEAR_M: f64 = 0.12;
    let first = spots.first()?;
    let in_m = |place: &Point2<f64>| Vector2::new(place.x * size_m[0], place.y * size_m[1]);
    spots
        .iter()
        .map(|spot| {
            let mut labels = [0; MARKER_PATTERN_LEN];
            for (label, marker) in labels.iter_mut().zip(&first.markers) {
                let distance = |other: &Point2<f64>| (in_m(other) - in_m(marker)).norm();
                let (nearest, away) = spot
                    .markers
                    .iter()
                    .map(distance)
                    .enumerate()
                    .min_by(|a, b| a.1.total_cmp(&b.1))?;
                if away > NEAR_M {
                    return None;
                }
                *label = nearest;
            }
            let mut sorted = labels;
            sorted.sort_unstable();
            (sorted == std::array::from_fn(|i| i)).then_some(labels)
        })
        .collect()
}

/// The rotation from a frame with gravity along `y` to the screen's, for a screen where `down`
/// points down.
fn upright(down: Vector3<f64>) -> UnitQuaternion<f64> {
    // The aligned frame looks at the screen straight on, as far as gravity lets it.
    let y = down.normalize();
    let x = y.cross(&Vector3::z()).normalize();
    let z = x.cross(&y);
    let aligned_to_screen = Matrix3::from_columns(&[x, y, z]);
    UnitQuaternion::from_rotation_matrix(&Rotation3::from_matrix_unchecked(aligned_to_screen))
}

/// The distance from the highest to the lowest of `places` over the plane through them.
fn uneven_m(places: impl Iterator<Item = Point3<f64>> + Clone) -> f64 {
    let count = places.clone().count().max(1) as f64;
    let middle = places.clone().map(|p| p.coords).sum::<Vector3<f64>>() / count;
    let spread: Matrix3<f64> = places
        .clone()
        .map(|p| (p.coords - middle) * (p.coords - middle).transpose())
        .sum();
    let axes = spread.symmetric_eigen();
    let normal = axes.eigenvectors.column(axes.eigenvalues.imin());
    let (low, high) = places
        .map(|p| (p.coords - middle).dot(&normal))
        .fold((f64::INFINITY, f64::NEG_INFINITY), |(low, high), z| {
            (low.min(z), high.max(z))
        });
    (high - low).max(0.0)
}

/// Where `place`, in meters on the screen, is in a picture that `unit_to_screen` puts there.
pub(crate) fn in_picture(unit_to_screen: &Matrix3<f64>, place: Point2<f64>) -> Option<Point2<f64>> {
    apply_homography(&unit_to_screen.try_inverse()?, place)
}
