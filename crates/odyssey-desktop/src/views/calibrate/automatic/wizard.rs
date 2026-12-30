//! State and flow of the automatic calibration wizard.
//!
//! [`Wizard`] is a GPUI model: step views hold an `Entity<Wizard>`, read its
//! plain fields and call its methods, which `cx.notify()` on every change. It
//! owns the camera thread, the pattern window and the stage machine; the views
//! only draw it.
//!
//! ```text
//! Setup ─▶ Position ─▶ Measuring ─▶ Markers ─▶ MeasuringMarkers ─▶ Review ─▶ Saved
//!    ▲         ▲            │            │             │              │
//!    └─────────┴──── Problem (any camera or measurement failure) ◀────┘
//!
//! Setup ─▶ Phone ─▶ Review ─▶ Saved
//! ```
//!
//! With a depth camera, Position and Markers stream previews; the measuring stages capture bursts.
//! It measures from the middle, the left and the right, so `MeasuringMarkers` leads back to
//! Position until the last spot. A projector needs that, and for other screens one spot is
//! enough if someone chooses it. The camera thread keeps the finished spots when the camera is
//! opened again, so changing the brightness or trying again only costs the current one.
//! Leaving the flow closes the session. A measurement failure may retain an
//! idle camera for retry, but no countdown task may advance the failed flow.
//!
//! Setup must finish loading remembered answers before either manual or CLI
//! continuation. Saving snapshots one review result; returning to Setup
//! invalidates its completion so a late disk write cannot change the next flow.

mod events;
mod helper;
mod init;
mod markers;
mod navigation;
mod pattern;
mod phone;
mod saving;
mod session;
mod setup_answers;
mod stage;

use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gpui::{Entity, RenderImage, Task};
use odyssey_autocalib::camera::CameraInfo;
use odyssey_autocalib::orbbec::RuntimeStatus;
use odyssey_autocalib::session::Step;
use odyssey_common::{ScreenCalibration, ScreenId};
use odyssey_hub_common::config::UiState;
use odyssey_hub_server::MarkerHold;
use odyssey_phone_capture::Place;
pub(super) use phone::area_of;
use phone::picture_of;
pub(crate) use phone::{Files, Pages, Phone, PhoneResult};
pub(crate) use stage::Stage;

use super::hand_measure::HandMeasure;
use super::kind::{DisplayKind, Finding};
use super::method::{Method, Network};
use super::pattern_window::PatternSlot;
use super::quality::{Verdict, assess};
use super::reference::Reference;
use super::settings::SizeField;
use super::worker::{Failure, Finished, MarkerFrame, Outcome, PreviewFrame, SavedAttempt, Worker};
use crate::components::screen_picker::{MonitorInfo, MonitorSelection};
use crate::screen_groups::ScreenGroups;
use crate::ui_state::UiStateWriter;
use crate::workspace::Workspace;

/// Where a depth camera measures from, in order.
const SPOTS: [Place; 3] = [Place::Middle, Place::Left, Place::Right];
/// How long the screen must read "ready" before Next lights up, so a hint that
/// flickers at the edge of acceptable never enables a measurement.
pub(crate) const READY_HOLD: Duration = Duration::from_millis(400);
/// Seconds counted down before the pattern appears when it covers the wizard.
const COUNTDOWN_SECONDS: u32 = 5;
/// How long the countdown flow waits for the camera to settle on the pattern
/// before measuring anyway, so a bad view fails with advice instead of hanging.
const SETTLE_TIMEOUT: Duration = Duration::from_secs(8);
const CAMERA_POLL_INTERVAL: Duration = Duration::from_secs(2);

#[derive(Clone, PartialEq, Debug)]
pub(crate) enum CameraList {
    Searching,
    Found(Vec<CameraInfo>),
    /// The camera library is not usable. Setup explains why and what to do.
    Unavailable(RuntimeStatus),
    Failed(String),
}

/// Where a saved calibration went.
#[derive(Clone, PartialEq, Debug)]
pub(crate) struct SavedInfo {
    pub screen_id: ScreenId,
    pub path: String,
    /// The calibration it replaced, which can be put back.
    pub replaced: Option<saving::Replaced>,
    /// The screen the display was linked to before the save.
    remembered_before: Option<ScreenId>,
}

/// What the depth camera measured.
pub(crate) struct CameraResult {
    pub finished: Box<Finished>,
    /// Show the camera's own measurement instead of the declared size.
    pub use_measured: bool,
}

impl CameraResult {
    pub(crate) fn outcome(&self) -> &Outcome {
        self.finished.outcome(self.use_measured)
    }
}

/// A calibration, from what measured it.
pub(crate) enum Found {
    Camera(CameraResult),
    Phone(Box<PhoneResult>),
}

/// The result of a calibration, for the Review and Saved pages.
pub(crate) struct Review {
    pub found: Found,
    pub saved_to: Option<SavedInfo>,
    /// The screen whose save was just undone.
    pub undone: Option<ScreenId>,
    pub save_error: Option<String>,
}

impl Review {
    fn new(found: Found) -> Self {
        Self {
            found,
            saved_to: None,
            undone: None,
            save_error: None,
        }
    }

    pub(crate) fn calibration(&self) -> &ScreenCalibration<f32> {
        match &self.found {
            Found::Camera(result) => &result.outcome().calibration,
            Found::Phone(result) => &result.calibration,
        }
    }

    pub(crate) fn verdict(&self) -> Verdict {
        match &self.found {
            Found::Camera(result) => assess(&result.outcome().measures).verdict,
            Found::Phone(result) => result.verdict(),
        }
    }

    /// The picture that shows what was found. A typed code has none.
    pub(crate) fn image(&self) -> Option<&Arc<RenderImage>> {
        match &self.found {
            Found::Camera(result) => Some(&result.finished.image),
            Found::Phone(result) => result.photo.as_ref().map(|photo| &photo.image),
        }
    }
}

/// The diagnostic bundle of the latest attempt.
pub(crate) enum AttemptFile {
    NotSaved,
    Saving,
    Done(Result<SavedAttempt, String>),
}

pub(crate) struct Wizard {
    pub demo: bool,
    /// Knows the saved calibrations.
    pub workspace: Entity<Workspace>,
    pub monitors: Entity<MonitorSelection>,
    pub stage: Stage,
    /// Stepper position. Stays put while a problem is shown.
    pub step: usize,
    worker: Rc<Worker>,
    /// The selected monitor, mirrored from `monitors` so getters need no `cx`.
    selected: Option<MonitorInfo>,
    /// The screen linked to the selected monitor, which Setup starts on.
    remembered_screen: Option<ScreenId>,

    pub screen_choice: Option<ScreenId>,
    /// What the settings file held when it was last read or saved. `None` until it is read.
    ui_state: Option<UiState>,
    ui_state_writer: UiStateWriter,
    /// The answer to "How do you want to calibrate?". Until then [`Wizard::method`] picks one.
    method_choice: Option<Method>,
    /// The private networks this computer is on, where a phone can reach it.
    pub networks: Vec<Network>,
    /// The connection to the phone, from [`Stage::Phone`] until the review is left.
    pub phone: Option<Phone>,
    pub cameras: CameraList,
    pub camera_choice: Option<String>,
    /// The size field's text. Blank means "use what the display says, or
    /// measure".
    pub size_text: String,
    /// Which dimension the size field takes for a projector.
    pub size_field: SizeField,
    /// The tech's explicit answer to "What are you calibrating?" Until then
    /// the remembered or default kind shows. Set it with [`Wizard::set_kind`].
    kind_choice: Option<DisplayKind>,
    /// Whether the camera measures flat screens, if it was chosen here. Until then the remembered
    /// setting shows.
    camera_size_choice: Option<bool>,
    /// The answer to "How many spots do you want to measure from?" is one.
    one_spot: bool,
    /// How many spots the depth camera has finished.
    pub spots: usize,
    /// The tech's answer to "How are the markers powered?"; until then Setup
    /// keeps the screen's own or suggests one from the kind.
    power_choice: Option<odyssey_common::MarkerPower>,
    /// Where trackers are, to offer moving them to the calibrated screen.
    pub screen_groups: Entity<ScreenGroups>,
    /// What the display's own information says about its size. `None` while
    /// it is being read.
    pub finding: Option<Finding>,
    /// Whether the "Not right? Enter the size yourself" field is open.
    pub manual_size: bool,
    /// A size the tech measured by hand with the tape or card, and the
    /// monitor it describes. [`Wizard::reference`] says whether it still does.
    pub reference: Option<(MonitorInfo, Reference)>,
    /// The tape and card helper, which owns its own picture window.
    pub measure: Entity<HandMeasure>,
    /// Command-line values that could not be honored, shown in Setup.
    pub notes: Vec<String>,
    list_pending: bool,
    /// Remembered setup answers and saved screen IDs have finished loading.
    setup_ready: bool,
    /// A command line that names the monitor skips Setup once a camera is
    /// known.
    auto_start: bool,

    pub color_exposure: u32,
    pub ir_exposure: u32,
    session: u64,
    pub restarting: bool,
    /// Waits for the brightness slider to rest, then restarts the stream with it.
    exposure_restart: Option<Task<()>>,
    /// Waits for the marker brightness slider to rest, then tells the camera.
    ir_exposure_change: Option<Task<()>>,
    pub preview: Option<PreviewFrame>,
    pub markers: Option<MarkerFrame>,
    pub progress: Option<Step>,

    pub review: Option<Review>,
    pub failure: Option<Failure>,
    /// The review is being saved, or its save undone. Leaving waits for it.
    pub saving: bool,
    pub attempt_file: AttemptFile,

    pattern: PatternSlot<Self>,
    /// The pattern would cover the wizard, so the wizard hides while it shows.
    pub same_monitor: bool,

    /// The countdown flow. Dropping it cancels the flow.
    flow: Option<Task<()>>,
    camera_poll: Option<Task<()>>,
    /// Keeps the markers of the chosen screen lit while the camera looks at it.
    marker_light: Option<MarkerHold>,
    finding_task: Option<Task<()>>,
    save_task: Option<Task<()>>,
    /// Event pumps and one-shot loaders that live as long as the wizard.
    _tasks: Vec<Task<()>>,
}

impl Wizard {
    /// Whether the pattern covers the wizard's window right now.
    pub(crate) fn is_hidden(&self) -> bool {
        self.same_monitor && self.pattern.window().is_some()
    }
}
