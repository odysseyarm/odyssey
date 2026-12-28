//! What the hub tells the app about the calibrated screens, the groups they are in, and which of
//! them each tracker uses.

use nalgebra::Vector2;
use odyssey_common::{MarkerPower, ScreenId};

use crate::config::{ExposureMode, ScreenExposurePreset, ScreenGroupChange, ScreenGroupId};

/// The screens that a tracker can aim at without being moved.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ScreenGroupInfo {
    pub id: ScreenGroupId,
    /// The screens' numbers when nobody named it.
    pub name: String,
    pub marker_power: MarkerPower,
    pub screens: Vec<ScreenId>,
    /// The exposure and gain of every tracker that takes them from this group.
    pub exposure: Option<ScreenExposurePreset>,
    /// False when someone made it in an earlier version.
    pub automatic: bool,
}

/// Every screen group and calibrated screen.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ScreenGroupList {
    pub groups: Vec<ScreenGroupInfo>,
    pub screens: Vec<CalibratedScreen>,
    /// The trackers that don't take their exposure from their group, connected or not.
    pub exposure_overrides: Vec<([u8; 6], ExposureMode)>,
    /// Where new trackers start. `None` when no screen is calibrated.
    pub start_group: Option<ScreenGroupId>,
    /// Screens to change so that a tracker can use all of those that should go together.
    pub look_alikes: Vec<LookAlike>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct CalibratedScreen {
    pub id: ScreenId,
    pub marker_power: MarkerPower,
    /// Where the markers are, in 0..1 of the picture's width and height, origin at the top left.
    /// Markers beside the picture are outside of that. Empty when the calibration can't say.
    pub markers: Vec<Vector2<f32>>,
    /// Of the picture.
    pub width_m: f32,
    pub height_m: f32,
    /// Screens that a tracker can mistake it for.
    pub looks_like: Vec<ScreenId>,
}

/// A screen whose markers a tracker can mistake for those of another one.
#[derive(Clone, Debug, PartialEq)]
pub struct LookAlike {
    pub screen: ScreenId,
    /// The first screen it looks like.
    pub like: ScreenId,
    /// `None` when no single marker makes the difference.
    pub fix: Option<MarkerMove>,
}

/// A marker to move so that a screen stops looking like others. It has to be calibrated again then.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MarkerMove {
    /// Its index in [`CalibratedScreen::markers`].
    pub marker: usize,
    /// In the same coordinates.
    pub to: Vector2<f32>,
    pub distance_m: f32,
}

/// The screens a tracker uses.
#[derive(Clone, Debug, PartialEq)]
pub enum ScreensInUse {
    /// Every screen of this group, which [`ScreenGroupList`] describes.
    Group(ScreenGroupId),
    /// Those of [`TrackerScreens::chosen_screens`] that it can use, as a group of its own.
    Chosen(ScreenGroupInfo),
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct TrackerScreens {
    /// `None` when no screen is calibrated, or it couldn't take its group's exposure.
    pub uses: Option<ScreensInUse>,
    /// The screens someone chose for it. Empty when it uses every screen of its group.
    pub chosen_screens: Vec<ScreenId>,
    /// The screens its camera has seen.
    pub detected_screens: Vec<ScreenId>,
    pub exposure_mode: ExposureMode,
    /// Whether its firmware can take a group's exposure.
    pub presets_supported: bool,
    pub apply_error: Option<String>,
}

/// A change to the screen groups or to which of them trackers use.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScreenGroupChanged {
    /// The group it was about, or where the trackers are now.
    pub group: ScreenGroupId,
    /// To undo it.
    pub change: ScreenGroupChange,
    /// The change is made, but a connected tracker couldn't follow it.
    pub problem: Option<String>,
}
