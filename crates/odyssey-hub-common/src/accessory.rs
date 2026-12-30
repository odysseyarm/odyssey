//! Accessories the hub connects to, such as the marker control board, `DryFireMag` and
//! `MantisX`, with the radios they connect through and the settings saved for each one.

use std::collections::HashSet;
use std::num::NonZeroU64;

use odyssey_common::ScreenId;
use serde::{Deserialize, Serialize};

use crate::firmware_version::FirmwareVersion;

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub enum AccessoryType {
    DryFireMag,
    MantisX,
    MarkerControlBoard,
    /// The hub reported a type this client does not recognize. The hub never saves it.
    #[serde(skip)]
    Unknown,
}

impl AccessoryType {
    /// Every type a user can add.
    pub const ALL: [Self; 3] = [Self::MarkerControlBoard, Self::DryFireMag, Self::MantisX];

    pub const fn name(self) -> &'static str {
        match self {
            Self::DryFireMag => "DryFireMag",
            Self::MantisX => "MantisX",
            Self::MarkerControlBoard => "Marker Control Board",
            Self::Unknown => "Unknown accessory",
        }
    }

    pub const fn is_first_party(self) -> bool {
        matches!(self, Self::MarkerControlBoard)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum AccessoryFeature {
    Impact,
}

#[derive(Default, Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum AccessoryRadio {
    #[default]
    System,
    Native {
        id: String,
    },
    Dongle {
        id: String,
    },
    /// The hub reported a radio this client does not recognize. The hub never saves it.
    #[serde(skip)]
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AccessoryConnectionState {
    Idle,
    Connecting,
    Connected,
    /// The radio hears it, and still can't connect.
    Failed,
    RadioUnavailable,
    /// The radio hasn't heard it for a while. It is turned off, too far away or connected to
    /// something else.
    OutOfRange,
}

/// Why an accessory or a radio doesn't work. Its text tells the user what to do, except for
/// [`Other`](Self::Other).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error, Serialize, Deserialize)]
pub enum AccessoryProblem {
    #[error("Bluetooth is turned off. Turn it on in your computer's settings.")]
    RadioOff,
    #[error(
        "Odyssey can't find this computer's Bluetooth. Plug in its Bluetooth adapter, or use an Odyssey dongle."
    )]
    NoRadio,
    #[error("The dongle isn't plugged in. Plug it into this computer.")]
    DongleUnplugged,
    #[error("The dongle's firmware is too old for accessories. Update the dongle in Devices.")]
    DongleOutdated,
    /// It is plugged in, and its entry in the dongle list says what it needs.
    #[error("Odyssey can't use this dongle. Select the dongle in Devices to see what it needs.")]
    DongleUnusable,
    #[error(
        "The dongle is connected to as many accessories as it can be. Turn one of them off, or use another dongle."
    )]
    DongleFull,
    #[error(
        "This dongle already has {} marker boards. Forget one of them, or use another dongle.",
        odyssey_protocol::accessory::BOND_CAPACITY
    )]
    DonglePairingsFull,
    #[error(
        "The marker board needs a firmware update. Connect it by USB and select Install update in Devices."
    )]
    BoardOutdated,
    #[error("Update Odyssey to use this marker board.")]
    DesktopOutdated,
    /// A dongle can't tell which of the two is older.
    #[error(
        "The marker board's firmware doesn't work with this version of Odyssey. Update Odyssey and the marker board."
    )]
    BoardMismatch,
    #[error("The marker board didn't accept this connection. Pair it again.")]
    PairAgain,
    /// The radio was only just found.
    #[error("Odyssey isn't ready yet. Wait a moment, then try again.")]
    NotReady,
    /// What a radio, an accessory or the system reported.
    #[error("{0}")]
    Other(String),
}

impl From<String> for AccessoryProblem {
    fn from(error: String) -> Self {
        Self::Other(error)
    }
}

impl From<&str> for AccessoryProblem {
    fn from(error: &str) -> Self {
        Self::Other(error.to_owned())
    }
}

/// How far a Bluetooth update of a marker board is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MarkerUpdateStep {
    /// So many bytes of the firmware are on the board. After the last one, it restarts.
    Sending { sent: u32, total: u32 },
    /// The board runs this version now.
    Installed(FirmwareVersion),
    /// The board had this version already, which is the one that Odyssey would install.
    AlreadyCurrent(FirmwareVersion),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccessoryConnectionInfo {
    pub address: [u8; 6],
    pub state: AccessoryConnectionState,
    pub problem: Option<AccessoryProblem>,
    /// Full firmware identity the accessory last reported, absent until the hub has read it.
    pub firmware_version: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiscoveredAccessory {
    pub address: [u8; 6],
    pub name: String,
    pub ty: AccessoryType,
    /// `None` is unknown, `Some(0)` is closed, anything else is Unix-epoch milliseconds.
    #[serde(default)]
    pub pairing_window_expires_at_ms: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccessoryRadioInfo {
    pub radio: AccessoryRadio,
    pub name: String,
    pub is_default: bool,
    pub available: bool,
    pub accessory_supported: bool,
    pub connected_accessories: u32,
    pub connecting_accessories: u32,
    pub connected_trackers: u32,
    pub capacity: Option<u32>,
    pub accessory_capacity: Option<u32>,
    pub connections: Vec<AccessoryConnectionInfo>,
    pub nearby: Vec<DiscoveredAccessory>,
    pub problem: Option<AccessoryProblem>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccessoryInfo {
    pub name: String,
    pub ty: AccessoryType,
    pub assignment: Option<NonZeroU64>,
    #[serde(default)]
    pub screen_id: Option<ScreenId>,
    #[serde(default)]
    pub features: HashSet<AccessoryFeature>,
    #[serde(default)]
    pub radio: AccessoryRadio,
}

impl AccessoryInfo {
    pub fn with_defaults(name: impl Into<String>, ty: AccessoryType) -> Self {
        let mut features = HashSet::new();
        match ty {
            AccessoryType::DryFireMag | AccessoryType::MantisX => {
                features.insert(AccessoryFeature::Impact);
            }
            AccessoryType::MarkerControlBoard | AccessoryType::Unknown => {}
        }
        Self {
            name: name.into(),
            ty,
            assignment: None,
            screen_id: None,
            features,
            radio: AccessoryRadio::System,
        }
    }
}

/// An accessory to pair.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewAccessory {
    pub name: String,
    pub ty: AccessoryType,
    pub radio: AccessoryRadio,
}

impl From<NewAccessory> for AccessoryInfo {
    fn from(NewAccessory { name, ty, radio }: NewAccessory) -> Self {
        Self {
            radio,
            ..Self::with_defaults(name, ty)
        }
    }
}

/// What an accessory belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccessoryAssignment {
    /// The device with this uuid gets the shots of a sensor.
    Device([u8; 6]),
    /// A marker board lights the markers of this screen.
    Screen(ScreenId),
}

impl AccessoryAssignment {
    /// The device that [`AccessoryInfo::assignment`] names.
    #[must_use]
    pub const fn device(uuid: NonZeroU64) -> Self {
        let [a, b, c, d, e, f, ..] = uuid.get().to_le_bytes();
        Self::Device([a, b, c, d, e, f])
    }
}

/// An accessory of this type can't belong to that.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("a marker board belongs to a screen, and a shot sensor to a device")]
pub struct WrongAssignment;

impl AccessoryInfo {
    /// Has the accessory belong to `assignment` and to nothing else. `None` leaves it unassigned.
    ///
    /// # Errors
    /// Returns an error, and changes nothing, if the type of the accessory doesn't go with it.
    pub fn assign(
        &mut self,
        assignment: Option<AccessoryAssignment>,
    ) -> Result<(), WrongAssignment> {
        let board = self.ty == AccessoryType::MarkerControlBoard;
        let (device, screen) = match assignment {
            None => (None, None),
            Some(AccessoryAssignment::Device([a, b, c, d, e, f])) if !board => {
                let uuid = u64::from_le_bytes([a, b, c, d, e, f, 0, 0]);
                (NonZeroU64::new(uuid), None)
            }
            Some(AccessoryAssignment::Screen(screen)) if board => (None, Some(screen)),
            Some(_) => return Err(WrongAssignment),
        };
        (self.assignment, self.screen_id) = (device, screen);
        Ok(())
    }
}

pub type AccessoryConnected = bool;
pub type AccessoryMap = std::collections::HashMap<[u8; 6], (AccessoryInfo, AccessoryConnected)>;
pub type AccessoryInfoMap = std::collections::HashMap<[u8; 6], AccessoryInfo>;

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn existing_screen_six_config_keeps_assignment_and_defaults_to_system_radio() {
        let info: AccessoryInfo = serde_json::from_str(
            r#"{"name":"markers","ty":"MarkerControlBoard","assignment":null,"screen_id":5}"#,
        )
        .unwrap();
        assert_eq!(info.radio, AccessoryRadio::System);
        assert_eq!(info.screen_id, ScreenId::all().last());
        assert!(info.features.is_empty());
        let mut selected = info;
        selected.radio = AccessoryRadio::Native {
            id: "00:11:22:33:44:55".into(),
        };
        let reloaded: AccessoryInfo =
            serde_json::from_str(&serde_json::to_string(&selected).unwrap()).unwrap();
        assert_eq!(reloaded, selected);
    }

    #[test]
    fn an_accessory_belongs_to_what_its_type_goes_with() {
        let device = AccessoryAssignment::Device([1, 2, 3, 4, 5, 6]);
        let screen = AccessoryAssignment::Screen(ScreenId::new(2));
        for (ty, fits, wrong, expected) in [
            (
                AccessoryType::DryFireMag,
                device,
                screen,
                (NonZeroU64::new(0x0605_0403_0201), None),
            ),
            (
                AccessoryType::MarkerControlBoard,
                screen,
                device,
                (None, Some(ScreenId::new(2))),
            ),
        ] {
            let unassigned = AccessoryInfo::with_defaults("accessory", ty);
            let mut info = unassigned.clone();
            assert_eq!(info.assign(Some(fits)), Ok(()));
            assert_eq!((info.assignment, info.screen_id), expected);
            assert_eq!(info.assign(Some(wrong)), Err(WrongAssignment));
            assert_eq!((info.assignment, info.screen_id), expected);
            assert_eq!(info.assign(None), Ok(()));
            assert_eq!(info, unassigned);
        }
    }

    #[test]
    fn marker_board_is_first_party_without_impact_or_assignment() {
        let marker = AccessoryInfo::with_defaults(
            AccessoryType::MarkerControlBoard.name(),
            AccessoryType::MarkerControlBoard,
        );
        assert!(marker.ty.is_first_party());
        assert!(marker.features.is_empty());
        assert_eq!(marker.assignment, None);
        for ty in [AccessoryType::DryFireMag, AccessoryType::MantisX] {
            assert!(!ty.is_first_party());
            assert!(
                AccessoryInfo::with_defaults(ty.name(), ty)
                    .features
                    .contains(&AccessoryFeature::Impact)
            );
        }
    }
}
