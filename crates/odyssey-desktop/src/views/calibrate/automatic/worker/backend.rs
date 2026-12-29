//! The cameras a worker can offer and how a session opens on one.

use nalgebra::{Point2, Point3};
use odyssey_autocalib::camera::{CameraBackend as _, CameraError, CameraInfo, CaptureSettings};
use odyssey_autocalib::orbbec::{self, OrbbecBackend, RuntimeStatus};
use odyssey_autocalib::pattern::Picture;
use odyssey_autocalib::session::{Session, SessionOptions};
use odyssey_autocalib::solve::METERS_PER_INCH;
use odyssey_autocalib::synthetic::{Projection, SyntheticBackend, SyntheticScene, Wave};

use crate::sdk_install;
use crate::views::calibrate::automatic::kind::SizeOrigin;

/// Diagonal of the simulated screen, whatever size the tech declares: the
/// demo needs a truth that a wrong declaration can disagree with.
pub(crate) const DEMO_DIAGONAL_IN: f64 = 55.0;

/// Where the simulated camera stands for each spot, in degrees to the right of the screen's
/// middle.
const DEMO_SPOTS_DEG: [f64; 3] = [3.0, -34.0, 36.0];

/// Which cameras the worker offers.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Backend {
    /// The simulated camera, and nothing else. `overscan_fraction` is how much
    /// the simulated TV crops its picture.
    Demo { overscan_fraction: f64 },
    /// Attached Orbbec cameras. Needs the Orbbec SDK installed on this machine.
    /// Without it listing fails with [`ListError::Runtime`].
    Hardware,
}

/// Why a camera listing has no list to show.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ListError {
    /// The camera library is missing, broken or of an unsupported version.
    Runtime(RuntimeStatus),
    /// The library is there but enumerating cameras failed.
    Camera(String),
}

fn list_hardware() -> Result<Vec<CameraInfo>, ListError> {
    // The installer's copy of the SDK, or one the user downloaded, is found here.
    // A copy elsewhere on the machine is still found by the loader on its own.
    let extra_dir = sdk_install::search_dir();
    match orbbec::runtime_status(extra_dir.as_deref()) {
        RuntimeStatus::Available { .. } => OrbbecBackend::with_extra_dir(extra_dir)
            .list()
            .map_err(|e| ListError::Camera(e.to_string())),
        unavailable => Err(ListError::Runtime(unavailable)),
    }
}

impl Backend {
    pub(crate) fn list(self) -> Result<Vec<CameraInfo>, ListError> {
        match self {
            Self::Demo { .. } => SyntheticBackend::default()
                .list()
                .map_err(|e| ListError::Camera(e.to_string())),
            Self::Hardware => list_hardware(),
        }
    }

    /// `spots` is how many are finished. The simulated camera then stands at the next one.
    pub(super) fn open(self, request: &OpenRequest, spots: usize) -> Result<Session, CameraError> {
        let stream = match self {
            Self::Demo { overscan_fraction } => {
                let mut scene = demo_scene(
                    request.aspect,
                    DEMO_DIAGONAL_IN,
                    request.pattern_visible,
                    overscan_fraction,
                );
                scene.screen_yaw_deg = DEMO_SPOTS_DEG[spots % DEMO_SPOTS_DEG.len()];
                if request.options.picture == Picture::Projected {
                    scene.projection = demo_projection(scene.screen_size_m);
                }
                SyntheticBackend::new(scene).open(&request.camera, &request.settings)?
            }
            Self::Hardware => OrbbecBackend::with_extra_dir(sdk_install::search_dir())
                .open(&request.camera, &request.settings)?,
        };
        Ok(Session::start(
            stream,
            request.aspect,
            request.options.clone(),
        ))
    }
}

/// The simulated scene for a screen of the given shape. The synthetic camera
/// renders the same dot grid the wizard draws because both derive it from this
/// aspect ratio, and it sits farther from a larger screen so the screen fills
/// a similar part of the picture.
pub(crate) fn demo_scene(
    aspect: f64,
    diagonal_in: f64,
    pattern_visible: bool,
    overscan_fraction: f64,
) -> SyntheticScene {
    let aspect = if aspect.is_finite() && aspect > 0.0 {
        aspect
    } else {
        16.0 / 9.0
    };
    let diagonal_m = diagonal_in * METERS_PER_INCH;
    let height = diagonal_m / (aspect * aspect + 1.0).sqrt();
    let mut scene = SyntheticScene {
        screen_size_m: [aspect * height, height],
        show_pattern: pattern_visible,
        overscan_fraction,
        // Deliver frames at the camera's rate instead of as fast as they render.
        realtime: true,
        ..SyntheticScene::default()
    };
    scene.screen_center_m.z = (2.0 * diagonal_in / DEMO_DIAGONAL_IN).clamp(0.9, 3.5);
    scene
}

/// How the simulated projector's picture of `size_m` meters lies on its screen: a little crooked
/// and bent, on gentle waves.
fn demo_projection(size_m: [f64; 2]) -> Option<Projection> {
    let [w, h] = size_m;
    let corners = [[0.004, 0.0], [0.992, 0.006], [1.003, 1.0], [-0.004, 0.99]];
    let wave = Wave {
        height_m: 0.002,
        turns: [8.0, 0.8],
        start: 0.5,
    };
    Projection::new(
        size_m,
        // Right below the picture and close to it, as an ultra short throw projector stands.
        Point3::new(w / 2.0, 1.2 * h, -0.3 * h),
        corners.map(|[x, y]| Point2::new(x * w, y * h)),
        vec![wave],
    )
    .map(|projection| projection.bent(-0.01))
}

/// What the UI asks the camera thread to open.
#[derive(Debug, Clone)]
pub(crate) struct OpenRequest {
    pub camera: CameraInfo,
    pub settings: CaptureSettings,
    /// Width over height of the screen showing the pattern.
    pub aspect: f64,
    pub options: SessionOptions,
    /// Whether the screen shows the pattern right now. Only the simulated
    /// camera cares: it draws what a real camera would see.
    pub pattern_visible: bool,
    /// Where the declared size in `options` came from, for the words of a
    /// failure and the review.
    pub size_origin: Option<SizeOrigin>,
    /// Go on from the spots that earlier sessions finished.
    pub keep_spots: bool,
}

#[cfg(test)]
mod tests {
    use odyssey_autocalib::pattern::Pattern;

    use super::*;

    #[test]
    fn demo_scene_follows_the_monitor_shape() {
        for aspect in [16.0 / 9.0, 21.0 / 9.0, 4.0 / 3.0, 9.0 / 16.0] {
            let scene = demo_scene(aspect, 40.0, true, 0.0);
            assert!((scene.aspect() - aspect).abs() < 1e-9);
            let [w, h] = scene.screen_size_m;
            assert!((w.hypot(h) / 0.0254 - 40.0).abs() < 1e-6);
            // What the camera is shown is what the wizard draws.
            assert_eq!(scene.pattern(), Pattern::new(aspect));
        }
    }

    #[test]
    fn demo_scene_survives_a_bad_aspect() {
        assert!((demo_scene(f64::NAN, 55.0, true, 0.0).aspect() - 16.0 / 9.0).abs() < 1e-9);
        assert!((demo_scene(0.0, 55.0, true, 0.0).aspect() - 16.0 / 9.0).abs() < 1e-9);
    }
}
