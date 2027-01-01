//! Calibration workflow on top of a running camera.
//!
//! A [`Session`] owns the camera stream and walks through the steps the UI
//! shows: [`Session::preview`] while the user positions the camera,
//! [`Session::measure_screen`] once the pattern is on screen,
//! [`Session::preview_markers`] and [`Session::measure_markers`] with the
//! tracker markers switched on, and [`Session::finish`] for the result and the
//! data a review screen needs. The core returns data and enums only. The UI
//! turns [`Hint`]s and [`Step`]s into words.

use std::fmt;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use image::{GrayImage, RgbImage};
use nalgebra::{Point2, UnitQuaternion, Vector2, Vector3};
use odyssey_common::ScreenCalibration;

use crate::camera::{CameraError, CameraGeometry, CameraStream, Frames};
use crate::imu::{GravityEstimator, Tilt};
use crate::markers::{self, MarkerBlob, MarkerError, MarkerFit};
pub use crate::pattern::{EdgeCheck, SideSet};
use crate::pattern::{Pattern, Picture, check_edges, detect};
use crate::phone::held;
pub use crate::placement::Circle;
use crate::solve::{
    self, BURST_FRAMES, ScreenFit, SolveError, SolveOptions, build_calibration, solve_screen,
};
pub use crate::solve::{KnownSize, SizeCheck, SizeSource};
pub use crate::spots::SpotsError;
use crate::spots::{self, Spot};

mod analysis;
mod storage;

pub use storage::{
    Correction, HISTORY_DIR, MovedMarker, Restored, calibration_from_json, calibration_to_json,
    corrections, load_calibration, restore, save_calibration, save_correction, save_history,
    undo_correction, undo_restore,
};

/// Infrared frames averaged when measuring markers.
pub const MARKER_FRAMES: usize = 5;

/// Frames discarded after changing infrared exposure so the sensor has
/// settled.
const SETTLE_FRAMES: usize = 4;

/// How many markers the tracker needs: the length of the marker arrays below.
const MARKER_COUNT: usize = 6;

/// Least time between two logged accounts of a failing marker search.
const MARKER_REPORT_INTERVAL: Duration = Duration::from_secs(3);

#[derive(Debug, Clone, PartialEq)]
pub struct SessionOptions {
    /// Which kind of picture the screen shows. It fixes the dots, and a
    /// projected picture's shape is measured too.
    pub picture: Picture,
    /// Color and depth frames merged by [`Session::measure_screen`].
    pub burst_frames: usize,
    /// Infrared exposure for marker detection, microseconds. Short enough that
    /// only the marker LEDs stay bright.
    pub ir_exposure_us: u32,
    /// Declared screen size, from the display's EDID or the user. The result
    /// is rectified to it, which removes depth scale error. Leave unset for a
    /// projector, unless the user knows its picture's size.
    pub known_size: Option<KnownSize>,
    /// Whether to refuse to call the screen ready, and to measure it, while the display
    /// crops the pattern's border.
    ///
    /// Set it together with a `known_size` taken
    /// from the panel: an overscanned image is larger than the panel, so the
    /// panel size is no scale anchor for it.
    pub require_visible_edges: bool,
    /// How long to wait for each frame.
    pub frame_timeout: Duration,
}

impl Default for SessionOptions {
    fn default() -> Self {
        Self {
            picture: Picture::Flat,
            burst_frames: BURST_FRAMES,
            ir_exposure_us: 100,
            known_size: None,
            require_visible_edges: false,
            frame_timeout: Duration::from_secs(2),
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum SessionError {
    #[error(transparent)]
    Camera(#[from] CameraError),
    #[error(transparent)]
    Solve(#[from] SolveError),
    #[error(transparent)]
    Markers(#[from] MarkerError),
    #[error(transparent)]
    Spots(#[from] SpotsError),
    #[error("the screen has not been measured yet")]
    ScreenNotMeasured,
    #[error("the markers have not been measured yet")]
    MarkersNotMeasured,
    /// The display crops the pattern's border on these sides and the options
    /// ask for the whole image to be visible.
    #[error("the screen does not show the whole picture; its border is cut off")]
    EdgesCropped(SideSet),
    /// An owner requested that ongoing frame capture stop.
    #[error("calibration capture cancelled")]
    Cancelled,
}

/// The most important thing the user should change, or `Ready`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hint {
    Ready,
    /// The dot pattern is not visible.
    ScreenNotFound,
    /// Part of the screen is outside the image or hidden.
    ScreenPartlyVisible,
    TooDark,
    TooBright,
    TooClose,
    TooFar,
    /// The depth sensor returns too little usable data on the screen.
    DepthPoor,
    CameraTiltedTooMuch,
    /// The camera looks at the screen from too steep an angle.
    ScreenTooOblique,
    /// The display cuts off the picture's border (overscan), so its panel
    /// size does not match the pattern. Reported only when
    /// [`SessionOptions::require_visible_edges`] is set.
    EdgesCropped,
}

/// One live frame with what the detector made of it.
#[derive(Debug, Clone)]
pub struct Preview {
    pub color: RgbImage,
    /// Centers of the detected dots in the color image.
    pub dots: Vec<Point2<f32>>,
    /// Screen corners (top left, top right, bottom right, bottom left) in the
    /// color image, when the pattern was found.
    pub screen_quad: Option<[Point2<f32>; 4]>,
    pub dots_matched: usize,
    pub dots_expected: usize,
    /// Share of the screen region with usable depth, `0..=1`.
    pub depth_coverage: Option<f32>,
    /// Distance from the camera to the screen in meters.
    pub distance_m: Option<f32>,
    /// How far to the side of the screen's middle the camera is, in degrees. 0 is straight in
    /// front, and positive is to the right for someone who faces the screen.
    pub side_deg: Option<f64>,
    pub tilt: Option<Tilt>,
    /// Whether the pattern's border ring is visible: `Cropped` means the
    /// display shows less than the whole image (overscan). Only blocks
    /// [`Hint::Ready`] when [`SessionOptions::require_visible_edges`] is set.
    pub edges: EdgeCheck,
    pub hint: Hint,
}

impl Preview {
    pub fn is_ready(&self) -> bool {
        self.hint == Hint::Ready
    }
}

/// Progress of a measurement, for a progress display.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    Capturing { frame: usize, total: usize },
    Solving,
    Done,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ScreenSummary {
    /// Width and height in meters.
    pub size_m: [f64; 2],
    pub diagonal_in: f64,
    pub size_source: SizeSource,
    pub size_check: Option<SizeCheck>,
    pub edges: EdgeCheck,
    pub plane_rmse_m: f64,
    pub plane_max_error_m: f64,
    pub dots_used: usize,
    pub quad_px: [Point2<f32>; 4],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MarkerHint {
    Ready,
    /// No bright spots at all: markers off, or the infrared view is blocked.
    NoMarkers,
    TooFewMarkers {
        found: usize,
    },
    /// Not six spots on or near the screen. The markers cannot be told from other lights.
    WrongCount {
        near_screen: usize,
    },
    /// Six spots on the screen, but no three of them make the row the tracker needs.
    NoRow,
}

#[derive(Debug, Clone)]
pub struct MarkerPreview {
    pub ir: GrayImage,
    /// Bright spots in the infrared image.
    pub blobs: Vec<Point2<f32>>,
    /// Index into `blobs` for each of the six markers when they were matched.
    /// Matching needs a measured screen. Without one, `Ready` only means that
    /// at least six spots are visible.
    pub matched: Option<[usize; 6]>,
    pub hint: MarkerHint,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MarkerSummary {
    /// Marker positions in meters in the screen frame, in the order of
    /// `ScreenCalibration::object_points`.
    pub points_m: [Point2<f64>; 6],
    /// See [`Review::seed_circle`].
    pub seed_circle: Option<Circle>,
}

/// Data for the review screen.
#[derive(Debug, Clone)]
pub struct Review {
    /// Color frame the pattern was measured in.
    pub color: RgbImage,
    pub plane_rmse_m: f64,
    pub plane_max_error_m: f64,
    pub plane_inliers: usize,
    pub screen_quad_px: [Point2<f32>; 4],
    /// Marker positions in the color image.
    pub marker_px: [Point2<f32>; 6],
    pub size_m: [f64; 2],
    pub diagonal_in: f64,
    /// Where `size_m` comes from.
    pub size_source: SizeSource,
    /// The depth-measured size against the declared one, when one was declared.
    /// Check [`SizeCheck::disagrees`] to warn about overscan or a wrong size.
    pub size_check: Option<SizeCheck>,
    /// Whether the pattern's border was visible when the screen was measured.
    pub edges: EdgeCheck,
    pub dots_used: usize,
    pub dots_expected: usize,
    /// The circle through the first three markers, where the tracker's seed solve is
    /// ill-conditioned for a camera whose position, projected onto the screen's plane, is on
    /// it. `None` when the three are collinear.
    pub seed_circle: Option<Circle>,
    /// Whether IMU data aligned the result to gravity. Otherwise the screen is taken for straight.
    pub gravity_aligned: bool,
    /// How far a projector's screen is from flat, from its highest to its lowest part, in meters.
    /// Only known after measuring from several spots.
    pub uneven_m: Option<f64>,
    /// Expected error of the least certain marker in meters, one standard deviation. Only known
    /// after measuring from several spots.
    pub marker_error_m: Option<f64>,
}

#[derive(Debug, Clone)]
pub struct Calibration {
    pub calibration: ScreenCalibration<f32>,
    pub review: Review,
}

struct ScreenMeasurement {
    fit: ScreenFit,
    color: RgbImage,
    edges: EdgeCheck,
    gravity_aligned: bool,
    /// The burst the fit came from, kept so the same measurement can be solved
    /// again under a different size anchor without the camera.
    frames: Vec<Frames>,
    /// Located against this fit, so another screen measurement starts without them.
    markers: Option<MarkerMeasurement>,
}

/// What a [`Session`] measured from finished spots, see [`Session::take_spots`].
pub struct Spots {
    geometry: CameraGeometry,
    measured: Vec<ScreenMeasurement>,
}

impl fmt::Debug for Spots {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Spots")
            .field("measured", &self.measured.len())
            .finish_non_exhaustive()
    }
}

impl Spots {
    pub fn len(&self) -> usize {
        self.measured.len()
    }

    pub fn is_empty(&self) -> bool {
        self.measured.is_empty()
    }
}

struct MarkerMeasurement {
    summary: MarkerSummary,
    marker_px: [Point2<f32>; 6],
    /// Their centers in the infrared image, in the order of `summary`.
    marker_ir: [Point2<f64>; 6],
    /// Blobs of each measured frame, kept for the same reason as the screen's
    /// frames: markers are located against a fit, and a new fit moves them.
    bursts: Vec<Vec<MarkerBlob>>,
}

/// Locates the markers in every burst frame against `fit` and averages the
/// frames that matched.
fn average_markers(
    geometry: &CameraGeometry,
    fit: &ScreenFit,
    bursts: &[Vec<MarkerBlob>],
) -> Result<LocatedMarkers, SessionError> {
    let mut reference: Option<MarkerFit> = None;
    let mut sums = [Vector2::<f64>::zeros(); MARKER_COUNT];
    let mut sums_ir = sums;
    let mut successes = 0usize;
    let mut last_error = None;
    for blobs in bursts {
        let located = match markers::locate(geometry, fit, blobs) {
            Ok(located) => located,
            Err(error) => {
                last_error = Some(error);
                continue;
            }
        };
        // Each frame is ordered on its own, and the markers do not move, so the
        // later frames take the labels of the first one.
        let labels = match &reference {
            None => std::array::from_fn(|i| i),
            Some(first) => {
                let Some(labels) = markers::relabel(&first.points_m, &located.points_m) else {
                    continue;
                };
                labels
            }
        };
        successes += 1;
        for ((sum, sum_ir), label) in sums.iter_mut().zip(&mut sums_ir).zip(labels) {
            *sum += located.points_m[label].coords;
            *sum_ir += blobs[located.blob_for_marker[label]].center.coords;
        }
        reference.get_or_insert(located);
    }
    if reference.is_none() || !solve::is_at_least_half(successes, bursts.len()) {
        return Err(SessionError::Markers(
            last_error.unwrap_or(MarkerError::TooFewBlobs { found: 0 }),
        ));
    }
    let points_m = sums.map(|s| Point2::from(s / successes as f64));
    Ok(LocatedMarkers {
        summary: MarkerSummary {
            points_m,
            seed_circle: crate::placement::circumcircle(points_m[0], points_m[1], points_m[2]),
        },
        px: points_m.map(|p| fit.screen_to_color_px(p).map_or_else(Point2::origin, pt32)),
        ir: sums_ir.map(|s| Point2::from(s / successes as f64)),
    })
}

/// The markers in a burst, averaged.
struct LocatedMarkers {
    summary: MarkerSummary,
    /// In the color image.
    px: [Point2<f32>; 6],
    /// In the infrared image.
    ir: [Point2<f64>; 6],
}

/// What an attempt looked at: the frames the solver and the marker search used.
#[derive(Debug, Clone)]
pub struct AttemptFrames {
    pub geometry: CameraGeometry,
    /// Color, depth and infrared of every frame in the screen burst.
    pub screen_burst: Vec<Frames>,
    /// The infrared frames of the latest marker measurement.
    pub marker_burst_ir: Vec<GrayImage>,
    /// The latest infrared frame shown while positioning for the markers.
    pub marker_preview_ir: Option<GrayImage>,
}

pub struct Session {
    stream: Box<dyn CameraStream>,
    geometry: CameraGeometry,
    geometry_checked: bool,
    /// Width over height of the picture.
    aspect: f64,
    pattern: Pattern,
    options: SessionOptions,
    gravity: GravityEstimator,
    screen: Option<ScreenMeasurement>,
    /// What was measured from earlier spots, markers included.
    spots: Vec<ScreenMeasurement>,
    marker_mode: bool,
    /// Owner-set stop request; see [`Session::set_cancellation_flag`].
    cancellation: Option<Arc<AtomicBool>>,
    /// Exposure transitions must finish discarding old frames even after a timeout.
    settle_remaining: usize,
    /// The burst the last failed screen measurement was made from.
    failed_burst: Option<Vec<Frames>>,
    /// The infrared frames of the latest marker measurement, and the latest preview.
    marker_burst_ir: Vec<GrayImage>,
    marker_preview_ir: Option<GrayImage>,
    marker_report_at: Option<Instant>,
}

impl fmt::Debug for Session {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Session")
            .field("options", &self.options)
            .field("screen_measured", &self.screen.is_some())
            .field("markers_measured", &self.measurements().is_ok())
            .field("marker_mode", &self.marker_mode)
            .finish_non_exhaustive()
    }
}

fn pt32(p: Point2<f64>) -> Point2<f32> {
    Point2::new(p.x as f32, p.y as f32)
}

fn screen_summary(fit: &ScreenFit, edges: EdgeCheck) -> ScreenSummary {
    ScreenSummary {
        size_m: fit.size_m,
        diagonal_in: fit.diagonal_in(),
        size_source: fit.size_source,
        size_check: fit.size_check,
        edges,
        plane_rmse_m: fit.plane_rmse_m,
        plane_max_error_m: fit.plane_max_error_m,
        dots_used: fit.dots_used,
        quad_px: fit.quad_px.map(pt32),
    }
}

/// What a failed marker search says to the user.
fn marker_hint(error: &MarkerError) -> MarkerHint {
    match *error {
        MarkerError::TooFewBlobs { found } => MarkerHint::TooFewMarkers { found },
        MarkerError::WrongCount { near_screen } => MarkerHint::WrongCount { near_screen },
        MarkerError::Placement(_) => MarkerHint::NoRow,
    }
}

/// Logs a failed marker search with where the spots landed on the screen, at
/// most once per [`MARKER_REPORT_INTERVAL`]. It goes to the app's log (numbers
/// only, no images), which the desktop app also keeps as a file.
fn report_marker_failure(
    last_report: &mut Option<Instant>,
    geometry: &CameraGeometry,
    fit: &ScreenFit,
    blobs: &[MarkerBlob],
    error: &MarkerError,
) {
    let due = last_report.is_none_or(|t| t.elapsed() > MARKER_REPORT_INTERVAL);
    if due && !matches!(error, MarkerError::TooFewBlobs { .. }) {
        *last_report = Some(Instant::now());
        tracing::info!(
            "marker search failed ({error}):\n{}",
            markers::describe_spots(geometry, fit, blobs)
        );
    }
}

/// Logs a camera setting that could not be applied and carries on. A camera
/// without the control answers `Unsupported`, which is expected and not logged.
fn best_effort<T>(what: &str, result: Result<T, CameraError>) {
    match result {
        Ok(_) | Err(CameraError::Unsupported(_)) => {}
        Err(error) => tracing::warn!("{what}: {error}"),
    }
}

impl Session {
    /// Starts a session on an open camera. `aspect` is the screen's width over
    /// height, which fixes the pattern together with [`SessionOptions::picture`].
    pub fn start(mut stream: Box<dyn CameraStream>, aspect: f64, options: SessionOptions) -> Self {
        let geometry = *stream.geometry();
        // Depth quality depends on the projector, and a previous session may
        // have left the infrared sensor on a short exposure.
        best_effort("infrared auto exposure", stream.set_ir_auto_exposure());
        best_effort("projector on", stream.set_projector_enabled(true));
        Self {
            stream,
            geometry,
            geometry_checked: false,
            aspect,
            pattern: Pattern::without_code(aspect, options.picture),
            options,
            gravity: GravityEstimator::new(),
            screen: None,
            spots: Vec::new(),
            marker_mode: false,
            cancellation: None,
            settle_remaining: 0,
            failed_burst: None,
            marker_burst_ir: Vec::new(),
            marker_preview_ir: None,
            marker_report_at: None,
        }
    }

    /// Installs a stop flag the owner can raise from another thread. The session
    /// checks it between camera frames and between measurement stages, and then
    /// fails with [`SessionError::Cancelled`]. A frame read already in progress
    /// ends at its configured frame timeout. The session never clears the flag.
    pub fn set_cancellation_flag(&mut self, cancellation: Arc<AtomicBool>) {
        self.cancellation = Some(cancellation);
    }

    fn check_cancellation(&self) -> Result<(), SessionError> {
        if self
            .cancellation
            .as_ref()
            .is_some_and(|flag| flag.load(Ordering::Acquire))
        {
            Err(SessionError::Cancelled)
        } else {
            Ok(())
        }
    }

    /// The pattern the screen must display.
    pub fn pattern(&self) -> &Pattern {
        &self.pattern
    }

    /// Everything the attempt looked at, for a diagnostic bundle: the screen burst
    /// (the one that failed, else the one the screen was measured from) and the
    /// infrared frames of the latest marker measurement and preview.
    pub fn attempt_frames(&self) -> AttemptFrames {
        AttemptFrames {
            geometry: self.geometry,
            screen_burst: self
                .failed_burst
                .clone()
                .or_else(|| self.screen.as_ref().map(|s| s.frames.clone()))
                .unwrap_or_default(),
            marker_burst_ir: self.marker_burst_ir.clone(),
            marker_preview_ir: self.marker_preview_ir.clone(),
        }
    }

    pub fn geometry(&self) -> &CameraGeometry {
        &self.geometry
    }

    pub fn screen_fit(&self) -> Option<&ScreenFit> {
        self.screen.as_ref().map(|s| &s.fit)
    }

    pub fn tilt(&self) -> Option<Tilt> {
        self.gravity.tilt()
    }

    fn grab(&mut self) -> Result<Frames, SessionError> {
        self.check_cancellation()?;
        if !self.geometry_checked {
            self.geometry.validate()?;
            self.geometry_checked = true;
        }
        // A read already in progress still runs to the frame timeout: the camera backends
        // have no interruptible read.
        let frames = match self.stream.next_frames(self.options.frame_timeout) {
            Ok(frames) => frames,
            Err(error) => {
                self.check_cancellation()?;
                return Err(error.into());
            }
        };
        self.check_cancellation()?;
        frames.validate(&self.geometry)?;
        let imu = self.stream.drain_imu();
        self.gravity.extend(&imu);
        Ok(frames)
    }

    /// Grabs `total` frames, announcing each as [`Step::Capturing`] before it
    /// is grabbed, and keeps what `keep` makes of every one.
    fn grab_burst<T>(
        &mut self,
        total: usize,
        progress: &mut dyn FnMut(Step),
        mut keep: impl FnMut(Frames) -> T,
    ) -> Result<Vec<T>, SessionError> {
        let mut kept = Vec::with_capacity(total);
        for frame in 0..total {
            progress(Step::Capturing { frame, total });
            kept.push(keep(self.grab()?));
        }
        Ok(kept)
    }

    /// Finishes discarding frames after a mode or exposure change. A timeout
    /// leaves the outstanding count intact for the next call.
    fn settle(&mut self) -> Result<(), SessionError> {
        while self.settle_remaining > 0 {
            self.grab()?;
            self.settle_remaining -= 1;
        }
        Ok(())
    }

    /// Hands the infrared sensor and projector back to depth measurement.
    /// The next few frames still carry the short exposure and no projector pattern.
    fn leave_marker_mode(&mut self) {
        if !self.marker_mode {
            return;
        }
        best_effort("infrared auto exposure", self.stream.set_ir_auto_exposure());
        best_effort("projector on", self.stream.set_projector_enabled(true));
        self.marker_mode = false;
        self.settle_remaining = SETTLE_FRAMES;
    }

    /// Leaves marker mode and discards the frames taken while the sensor
    /// readjusts: depth comes from the infrared imagers, so it is poor under
    /// the marker exposure.
    fn enter_depth_mode(&mut self) -> Result<(), SessionError> {
        self.leave_marker_mode();
        self.settle()
    }

    fn enter_marker_mode(&mut self) -> Result<(), SessionError> {
        self.check_cancellation()?;
        if self.marker_mode {
            return self.settle();
        }
        self.stream
            .set_ir_exposure_us(self.options.ir_exposure_us)?;
        // The exposure is already short, so leaving marker mode has to undo it
        // even if the projector switch fails.
        self.marker_mode = true;
        // Cameras without a switchable projector report `Ok(false)`. The
        // projector's dots then stay below the relative threshold anyway.
        if let Err(error) = self.stream.set_projector_enabled(false) {
            self.leave_marker_mode();
            return Err(error.into());
        }
        self.settle_remaining = SETTLE_FRAMES;
        self.settle()
    }

    /// Changes the infrared exposure used for marker detection. Takes effect
    /// at once while the camera is in marker mode and at the next entry
    /// otherwise, so a UI can offer an exposure slider next to the live marker
    /// preview.
    ///
    /// # Errors
    ///
    /// Returns [`SessionError::Camera`] if the camera refuses exposure or
    /// cannot provide settling frames.
    pub fn set_ir_exposure_us(&mut self, exposure_us: u32) -> Result<(), SessionError> {
        // Do not retain a requested setting that the camera refused.
        if self.marker_mode {
            self.stream.set_ir_exposure_us(exposure_us)?;
            self.options.ir_exposure_us = exposure_us;
            self.settle_remaining = SETTLE_FRAMES;
            self.settle()?;
        } else {
            self.options.ir_exposure_us = exposure_us;
        }
        Ok(())
    }

    /// Grabs one frame and reports whether the screen is ready to measure.
    ///
    /// # Errors
    ///
    /// Returns [`SessionError::Camera`] if frame capture fails.
    pub fn preview(&mut self) -> Result<Preview, SessionError> {
        self.enter_depth_mode()?;
        let frames = self.grab()?;
        let tilt = self.gravity.tilt();
        let detection = detect(&self.pattern, &frames.color, &self.geometry.color);

        let mut preview = Preview {
            color: frames.color.clone(),
            dots: Vec::new(),
            screen_quad: None,
            dots_matched: 0,
            dots_expected: self.pattern.dots().len(),
            depth_coverage: None,
            distance_m: None,
            side_deg: None,
            tilt,
            edges: EdgeCheck::Unknown,
            hint: Hint::ScreenNotFound,
        };

        let detection = match detection {
            Ok(d) => d,
            Err(failure) => {
                preview.hint = analysis::hint_without_pattern(&frames.color, failure);
                return Ok(preview);
            }
        };
        preview.dots = detection
            .correspondences
            .iter()
            .map(|c| pt32(c.raw))
            .collect();
        preview.screen_quad = Some(detection.quad_px.map(pt32));
        preview.dots_matched = detection.quality.matched;

        let depth = analysis::depth_stats(&self.geometry, &frames, &detection.homography);
        preview.depth_coverage = depth.coverage;
        preview.distance_m = depth.distance_m;
        preview.side_deg = spots::side_deg(&self.geometry, self.aspect, &detection);

        preview.edges = check_edges(
            &self.pattern,
            &frames.color,
            &self.geometry.color,
            &detection.homography,
        );
        preview.hint = analysis::choose_hint(&analysis::Observation {
            region_inside_images: analysis::region_inside_images(
                &self.geometry,
                &detection.homography,
            ),
            completeness: detection.quality.completeness(),
            spacing_px: detection.quality.spacing_px,
            depth,
            tilt,
            edges_block: self.options.require_visible_edges
                && matches!(preview.edges, EdgeCheck::Cropped { .. }),
        });
        Ok(preview)
    }

    /// Whether the last frame of a burst shows the pattern's whole border ring.
    fn burst_edges(&self, frames: &[Frames]) -> EdgeCheck {
        let Some(last) = frames.last() else {
            return EdgeCheck::Unknown;
        };
        let Ok(detection) = detect(&self.pattern, &last.color, &self.geometry.color) else {
            return EdgeCheck::Unknown;
        };
        check_edges(
            &self.pattern,
            &last.color,
            &self.geometry.color,
            &detection.homography,
        )
    }

    /// Captures a burst while the pattern is shown and measures the screen.
    ///
    /// # Errors
    ///
    /// Returns [`SessionError::Camera`] for capture or camera-data failures,
    /// [`SessionError::EdgesCropped`] when required borders are missing, or
    /// [`SessionError::Solve`] when screen fitting fails.
    pub fn measure_screen(
        &mut self,
        progress: &mut dyn FnMut(Step),
    ) -> Result<ScreenSummary, SessionError> {
        self.check_cancellation()?;
        self.enter_depth_mode()?;
        let total = self.options.burst_frames.max(1);
        let frames = self.grab_burst(total, progress, |frames| frames)?;
        self.check_cancellation()?;

        // The declared size is only a valid scale anchor if the screen shows
        // its whole image, so check the ring before spending time on the solve.
        let edges = self.burst_edges(&frames);
        self.check_cancellation()?;
        if self.options.require_visible_edges
            && let EdgeCheck::Cropped { sides } = edges
        {
            self.failed_burst = Some(frames);
            return Err(SessionError::EdgesCropped(sides));
        }

        progress(Step::Solving);
        self.check_cancellation()?;
        let alignment = self.gravity.camera_to_aligned();
        let options = SolveOptions {
            known_size: self.options.known_size,
            ..SolveOptions::default()
        };
        let fit = solve_screen(&self.geometry, &self.pattern, &frames, &alignment, &options);
        self.check_cancellation()?;
        let fit = match fit {
            Ok(fit) => fit,
            Err(error) => {
                self.failed_burst = Some(frames);
                return Err(error.into());
            }
        };
        let summary = screen_summary(&fit, edges);
        let color = frames
            .last()
            .map_or_else(|| RgbImage::new(0, 0), |f| f.color.clone());
        self.failed_burst = None;
        self.screen = Some(ScreenMeasurement {
            fit,
            color,
            edges,
            gravity_aligned: self.gravity.is_ready(),
            frames,
            markers: None,
        });
        progress(Step::Done);
        Ok(summary)
    }

    /// Switches the camera to marker detection and reports what it sees.
    ///
    /// # Errors
    ///
    /// Returns [`SessionError::Camera`] if switching modes or frame capture
    /// fails.
    pub fn preview_markers(&mut self) -> Result<MarkerPreview, SessionError> {
        self.enter_marker_mode()?;
        let frames = self.grab()?;
        let blobs = markers::detect_blobs(&frames.ir);
        self.marker_preview_ir = Some(frames.ir.clone());
        let mut preview = MarkerPreview {
            blobs: blobs.iter().map(|b| pt32(b.center)).collect(),
            ir: frames.ir,
            matched: None,
            hint: MarkerHint::Ready,
        };
        if blobs.is_empty() {
            preview.hint = MarkerHint::NoMarkers;
            return Ok(preview);
        }
        if blobs.len() < MARKER_COUNT {
            preview.hint = MarkerHint::TooFewMarkers { found: blobs.len() };
            return Ok(preview);
        }
        let Some(screen) = &self.screen else {
            return Ok(preview);
        };
        match markers::locate(&self.geometry, &screen.fit, &blobs) {
            Ok(located) => preview.matched = Some(located.blob_for_marker),
            Err(error) => {
                preview.hint = marker_hint(&error);
                report_marker_failure(
                    &mut self.marker_report_at,
                    &self.geometry,
                    &screen.fit,
                    &blobs,
                    &error,
                );
            }
        }
        Ok(preview)
    }

    /// Measures the six markers from a short burst of infrared frames. Needs
    /// [`measure_screen`](Self::measure_screen) first.
    ///
    /// # Errors
    ///
    /// Returns [`SessionError::ScreenNotMeasured`] when no screen fit exists,
    /// [`SessionError::Camera`] for camera failures, or
    /// [`SessionError::Markers`] when marker detection fails.
    pub fn measure_markers(
        &mut self,
        progress: &mut dyn FnMut(Step),
    ) -> Result<MarkerSummary, SessionError> {
        self.check_cancellation()?;
        if self.screen.is_none() {
            return Err(SessionError::ScreenNotMeasured);
        }
        self.enter_marker_mode()?;
        let captured = self.grab_burst(MARKER_FRAMES, progress, |frames| {
            (markers::detect_blobs(&frames.ir), frames.ir)
        })?;
        self.check_cancellation()?;
        let (bursts, ir_frames): (Vec<_>, Vec<_>) = captured.into_iter().unzip();
        // Kept even when the solve below fails: these are the frames it used.
        self.marker_burst_ir = ir_frames;
        progress(Step::Solving);
        let screen = self
            .screen
            .as_ref()
            .ok_or(SessionError::ScreenNotMeasured)?;
        let LocatedMarkers { summary, px, ir } =
            average_markers(&self.geometry, &screen.fit, &bursts)?;
        self.check_cancellation()?;
        self.screen
            .as_mut()
            .ok_or(SessionError::ScreenNotMeasured)?
            .markers = Some(MarkerMeasurement {
            summary,
            marker_px: px,
            marker_ir: ir,
            bursts,
        });
        progress(Step::Done);
        Ok(summary)
    }

    /// Keeps what was measured from here, for the camera to measure the same screen again from
    /// another spot. [`finish`](Self::finish) then puts all spots together, which also measures
    /// how far the markers and the parts of a projected picture are in front of the screen's
    /// plane or behind it. Returns how many spots are kept.
    ///
    /// # Errors
    ///
    /// Returns [`SessionError::ScreenNotMeasured`] or
    /// [`SessionError::MarkersNotMeasured`] if either measurement is missing, and
    /// [`SessionError::Spots`] if this spot doesn't fit the earlier ones. Those stay, so only
    /// this one has to be measured again.
    pub fn keep_spot(&mut self) -> Result<usize, SessionError> {
        self.measurements()?;
        if !self.spots.is_empty() {
            match self.finish_together(self.options.known_size.is_some()) {
                // The next spots make it more certain.
                Ok(_)
                | Err(SessionError::Spots(
                    SpotsError::Uncertain { .. } | SpotsError::TooClose { .. },
                )) => {}
                Err(error) => return Err(error),
            }
        }
        if let Some(mut spot) = self.screen.take() {
            // Only solving this spot alone needs its images again, and they are large.
            spot.frames = Vec::new();
            self.spots.push(spot);
        }
        Ok(self.spots.len())
    }

    /// The kept spots, for another session with the same camera to
    /// [go on from](Self::go_on_from).
    pub fn take_spots(&mut self) -> Spots {
        Spots {
            geometry: self.geometry,
            measured: std::mem::take(&mut self.spots),
        }
    }

    /// Continues with the spots of an earlier session. Returns how many are kept, which is none
    /// if another camera measured them.
    pub fn go_on_from(&mut self, spots: Spots) -> usize {
        if spots.geometry == self.geometry {
            self.spots = spots.measured;
        }
        self.spots.len()
    }

    /// The calibration from all spots, the current one included. Its size is the declared one if
    /// `as_declared`, and otherwise what depth measured from all of them.
    fn finish_together(&self, as_declared: bool) -> Result<Calibration, SessionError> {
        let last = self.measurements()?.0;
        let measured: Vec<(&ScreenMeasurement, &MarkerMeasurement)> = self
            .spots
            .iter()
            .chain([last])
            .map(|spot| {
                Ok((
                    spot,
                    spot.markers
                        .as_ref()
                        .ok_or(SessionError::MarkersNotMeasured)?,
                ))
            })
            .collect::<Result<_, SessionError>>()?;
        let (first, first_markers) = measured[0];
        let size_m = if as_declared {
            first.fit.size_m
        } else {
            let mean = |axis: usize| {
                let sizes = measured
                    .iter()
                    .map(|(spot, _)| spot.fit.measured_size_m[axis]);
                sizes.sum::<f64>() / measured.len() as f64
            };
            [mean(0), mean(1)]
        };
        let spots = measured
            .iter()
            .map(|(screen, markers)| {
                let places = markers.summary.points_m;
                let in_picture = places.map(|p| spots::in_picture(&screen.fit.unit_to_screen, p));
                let mut markers_uv = [Point2::origin(); MARKER_COUNT];
                for (to, from) in markers_uv.iter_mut().zip(in_picture) {
                    *to = from.ok_or(SolveError::DotsInconsistent)?;
                }
                Ok(Spot {
                    dots: &screen.fit.dots,
                    unit_to_pixel: screen.fit.unit_to_pixel,
                    markers: markers_uv,
                    markers_ir: markers.marker_ir,
                    camera_to_aligned: screen
                        .gravity_aligned
                        .then_some(screen.fit.camera_to_aligned),
                })
            })
            .collect::<Result<Vec<_>, SessionError>>()?;
        let together = spots::together(&self.geometry, size_m, self.options.picture, &spots)?;
        let markers = MarkerSummary {
            points_m: together
                .calibration
                .object_points
                .map(|p| Point2::new(f64::from(p.x), f64::from(p.y))),
            seed_circle: together.seed_circle,
        };
        let marker_px = together.order.map(|i| first_markers.marker_px[i]);
        let one = self.assemble(first, &first.fit, first_markers.summary, marker_px)?;
        Ok(Calibration {
            calibration: together.calibration,
            review: Review {
                size_m,
                diagonal_in: size_m[0].hypot(size_m[1]) / solve::METERS_PER_INCH,
                size_source: if as_declared {
                    one.review.size_source
                } else {
                    SizeSource::Measured
                },
                size_check: one.review.size_check.filter(|_| as_declared),
                dots_used: together.dots,
                seed_circle: markers.seed_circle,
                gravity_aligned: together.gravity_aligned,
                uneven_m: together.uneven_m,
                marker_error_m: Some(together.error_m),
                ..one.review
            },
        })
    }

    /// The screen and marker measurements, once both are made.
    fn measurements(&self) -> Result<(&ScreenMeasurement, &MarkerMeasurement), SessionError> {
        let screen = self
            .screen
            .as_ref()
            .ok_or(SessionError::ScreenNotMeasured)?;
        let markers = screen
            .markers
            .as_ref()
            .ok_or(SessionError::MarkersNotMeasured)?;
        Ok((screen, markers))
    }

    /// The calibration and review data, once the screen and markers are measured.
    ///
    /// # Errors
    ///
    /// Returns [`SessionError::ScreenNotMeasured`] or
    /// [`SessionError::MarkersNotMeasured`] if either measurement is missing,
    /// or [`SessionError::Solve`] if calibration construction fails.
    pub fn finish(&self) -> Result<Calibration, SessionError> {
        let (screen, markers) = self.measurements()?;
        if !self.spots.is_empty() {
            return self.finish_together(self.options.known_size.is_some());
        }
        self.assemble(screen, &screen.fit, markers.summary, markers.marker_px)
    }

    /// The same measurement as [`finish`](Self::finish) with the declared
    /// [`SessionOptions::known_size`] ignored: the size comes from the depth
    /// camera. It solves the stored frames again and needs no camera, so a
    /// review screen can offer it after the stream has stopped. Reuses the
    /// gravity frame captured with the screen, not later marker-phase IMU
    /// readings. Equals `finish` when no size was declared.
    ///
    /// # Errors
    ///
    /// Returns [`SessionError::ScreenNotMeasured`] or
    /// [`SessionError::MarkersNotMeasured`] if either measurement is missing,
    /// or [`SessionError::Solve`] if re-solving or calibration construction
    /// fails.
    pub fn finish_measured(&self) -> Result<Calibration, SessionError> {
        let (screen, markers) = self.measurements()?;
        if self.options.known_size.is_none() {
            return self.finish();
        }
        if !self.spots.is_empty() {
            return self.finish_together(false);
        }
        let alignment = screen.fit.camera_to_aligned;
        let fit = solve_screen(
            &self.geometry,
            &self.pattern,
            &screen.frames,
            &alignment,
            &SolveOptions::default(),
        )?;
        let markers = average_markers(&self.geometry, &fit, &markers.bursts)?;
        self.assemble(screen, &fit, markers.summary, markers.px)
    }

    fn assemble(
        &self,
        screen: &ScreenMeasurement,
        fit: &ScreenFit,
        markers: MarkerSummary,
        marker_px: [Point2<f32>; 6],
    ) -> Result<Calibration, SessionError> {
        let mut calibration = build_calibration(fit, &markers.points_m)?;
        let down = fit.screen_from_aligned.rotation * Vector3::y();
        let gravity_aligned = screen.gravity_aligned && held::agreed(&[down]).is_some();
        if !gravity_aligned {
            // The fit then takes the camera for level. A camera that looks up at the screen would
            // make the screen lean, and trackers don't start on a screen that leans another way
            // than its calibration says.
            calibration.rotation = UnitQuaternion::identity();
        }
        let review = Review {
            color: screen.color.clone(),
            plane_rmse_m: fit.plane_rmse_m,
            plane_max_error_m: fit.plane_max_error_m,
            plane_inliers: fit.plane_inliers,
            screen_quad_px: fit.quad_px.map(pt32),
            marker_px,
            size_m: fit.size_m,
            diagonal_in: fit.diagonal_in(),
            size_source: fit.size_source,
            size_check: fit.size_check,
            edges: screen.edges,
            dots_used: fit.dots_used,
            dots_expected: self.pattern.dots().len(),
            seed_circle: markers.seed_circle,
            gravity_aligned,
            uneven_m: None,
            marker_error_m: None,
        };
        Ok(Calibration {
            calibration,
            review,
        })
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.leave_marker_mode();
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicU8;

    use image::{Luma, Rgb};

    use super::*;
    use crate::camera::{DepthImage, Extrinsics, ImuSample, Intrinsics};

    /// Labels frames in capture order and times out once at a chosen frame.
    struct InterruptedStream {
        geometry: CameraGeometry,
        next_frame: u8,
        fail_at: Arc<AtomicU8>,
        cancel_at: Option<(Arc<AtomicBool>, u8)>,
    }

    impl CameraStream for InterruptedStream {
        fn geometry(&self) -> &CameraGeometry {
            &self.geometry
        }

        fn next_frames(&mut self, _: Duration) -> Result<Frames, CameraError> {
            if self.fail_at.load(Ordering::Relaxed) == self.next_frame {
                self.fail_at.store(u8::MAX, Ordering::Relaxed);
                return Err(CameraError::Timeout);
            }
            let frame = self.next_frame;
            self.next_frame += 1;
            if let Some((cancelled, at)) = &self.cancel_at
                && *at == frame
            {
                cancelled.store(true, Ordering::Release);
            }
            Ok(Frames {
                color: RgbImage::from_pixel(1, 1, Rgb([frame; 3])),
                depth: DepthImage::from_pixel(1, 1, Luma([1000])),
                depth_unit_m: 0.001,
                ir: GrayImage::from_pixel(1, 1, Luma([frame])),
            })
        }

        fn drain_imu(&mut self) -> Vec<ImuSample> {
            Vec::new()
        }

        fn set_ir_exposure_us(&mut self, _: u32) -> Result<(), CameraError> {
            Ok(())
        }

        fn set_ir_auto_exposure(&mut self) -> Result<(), CameraError> {
            Ok(())
        }

        fn set_projector_enabled(&mut self, _: bool) -> Result<bool, CameraError> {
            Ok(false)
        }
    }

    #[test]
    fn interrupted_exposure_transitions_do_not_return_unsettled_frames() {
        let intrinsics = Intrinsics {
            width: 1,
            height: 1,
            fx: 1.0,
            fy: 1.0,
            cx: 0.0,
            cy: 0.0,
            k: [0.0; 6],
            p: [0.0; 2],
        };
        let fail_at = Arc::new(AtomicU8::new(2));
        let stream = InterruptedStream {
            geometry: CameraGeometry {
                color: intrinsics,
                depth: intrinsics,
                ir: intrinsics,
                color_to_depth: Extrinsics::identity(),
                ir_to_depth: Extrinsics::identity(),
            },
            next_frame: 0,
            fail_at: Arc::clone(&fail_at),
            cancel_at: None,
        };
        let mut session = Session::start(Box::new(stream), 16.0 / 9.0, SessionOptions::default());
        assert!(matches!(
            session.preview_markers(),
            Err(SessionError::Camera(CameraError::Timeout))
        ));
        assert_eq!(session.preview_markers().unwrap().ir.get_pixel(0, 0)[0], 4);

        fail_at.store(7, Ordering::Relaxed);
        assert!(matches!(
            session.preview(),
            Err(SessionError::Camera(CameraError::Timeout))
        ));
        assert_eq!(session.preview().unwrap().color.get_pixel(0, 0)[0], 9);
    }

    #[test]
    fn screen_burst_stops_between_frames_after_cancellation() {
        let intrinsics = Intrinsics {
            width: 1,
            height: 1,
            fx: 1.0,
            fy: 1.0,
            cx: 0.0,
            cy: 0.0,
            k: [0.0; 6],
            p: [0.0; 2],
        };
        let cancelled = Arc::new(AtomicBool::new(false));
        let stream = InterruptedStream {
            geometry: CameraGeometry {
                color: intrinsics,
                depth: intrinsics,
                ir: intrinsics,
                color_to_depth: Extrinsics::identity(),
                ir_to_depth: Extrinsics::identity(),
            },
            next_frame: 0,
            fail_at: Arc::new(AtomicU8::new(u8::MAX)),
            cancel_at: Some((Arc::clone(&cancelled), 2)),
        };
        let mut session = Session::start(Box::new(stream), 16.0 / 9.0, SessionOptions::default());
        session.set_cancellation_flag(Arc::clone(&cancelled));
        let mut progress = Vec::new();

        assert!(matches!(
            session.measure_screen(&mut |step| progress.push(step)),
            Err(SessionError::Cancelled)
        ));
        assert_eq!(progress.len(), 3);
    }
}
