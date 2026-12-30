use std::ffi::c_char;

use odyssey_hub_common::accessory::{
    AccessoryAssignment as CommonAssignment, AccessoryMap, AccessoryRadio as CommonRadio,
    AccessoryType as CommonType,
};

use crate::text::Texts;

/// The kind of accessory.
///
/// Since: Unreleased.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AccessoryType {
    DryFireMag,
    MantisX,
    MarkerControlBoard,
    /// Odyssey Desktop reported a type this SDK does not recognize.
    Unknown,
}

/// The radio an accessory connects through.
///
/// Since: Unreleased.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AccessoryRadio {
    /// The default Bluetooth radio of the computer.
    System,
    /// The Bluetooth radio of the computer that `radio_id` names.
    Native,
    /// The Odyssey dongle that `radio_id` names.
    Dongle,
    /// Odyssey Desktop reported a radio this SDK does not recognize.
    Unknown,
}

/// An accessory that the user added in Odyssey Desktop.
///
/// Since: Unreleased.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct Accessory {
    pub address: [u8; 6],
    pub ty: AccessoryType,
    /// NUL-terminated UTF-8.
    pub name: *const c_char,
    /// Whether it belongs to the device in `device_uuid`.
    pub has_device: bool,
    pub device_uuid: [u8; 6],
    /// Whether it is a marker board of the screen in `screen_id`.
    pub has_screen: bool,
    pub screen_id: u8,
    pub radio: AccessoryRadio,
    /// NUL-terminated UTF-8. Null for a radio without an ID.
    pub radio_id: *const c_char,
    pub connected: bool,
}

/// What `client_assign_accessory` has an accessory belong to.
///
/// Since: Unreleased.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub enum AccessoryAssignment {
    Nothing,
    /// The device with this UUID, for a shot sensor such as a dry fire magazine.
    Device([u8; 6]),
    /// The screen with this ID, for a marker board.
    Screen(u8),
}

impl From<AccessoryAssignment> for Option<CommonAssignment> {
    fn from(assignment: AccessoryAssignment) -> Self {
        match assignment {
            AccessoryAssignment::Nothing => None,
            AccessoryAssignment::Device(uuid) => Some(CommonAssignment::Device(uuid)),
            AccessoryAssignment::Screen(id) => Some(CommonAssignment::Screen(id.into())),
        }
    }
}

impl From<CommonType> for AccessoryType {
    fn from(ty: CommonType) -> Self {
        match ty {
            CommonType::DryFireMag => Self::DryFireMag,
            CommonType::MantisX => Self::MantisX,
            CommonType::MarkerControlBoard => Self::MarkerControlBoard,
            CommonType::Unknown => Self::Unknown,
        }
    }
}

/// The accessories in the order of their addresses. Their texts are in `texts`.
pub(crate) fn accessories(map: AccessoryMap, texts: &mut Texts) -> Vec<Accessory> {
    let mut list: Vec<_> = map
        .into_iter()
        .map(|(address, (info, connected))| {
            // The low 6 bytes of an assignment are the device's UUID.
            let device = info.assignment.map(|assignment| {
                let [a, b, c, d, e, f, ..] = assignment.get().to_le_bytes();
                [a, b, c, d, e, f]
            });
            let (radio, radio_id) = match info.radio {
                CommonRadio::System => (AccessoryRadio::System, std::ptr::null()),
                CommonRadio::Native { id } => (AccessoryRadio::Native, texts.lend(id)),
                CommonRadio::Dongle { id } => (AccessoryRadio::Dongle, texts.lend(id)),
                CommonRadio::Unknown => (AccessoryRadio::Unknown, std::ptr::null()),
            };
            Accessory {
                address,
                ty: info.ty.into(),
                name: texts.lend(info.name),
                has_device: device.is_some(),
                device_uuid: device.unwrap_or_default(),
                has_screen: info.screen_id.is_some(),
                screen_id: info.screen_id.map_or_default(u8::from),
                radio,
                radio_id,
                connected,
            }
        })
        .collect();
    list.sort_unstable_by_key(|accessory| accessory.address);
    list
}

#[cfg(test)]
mod tests {
    use std::ffi::CStr;
    use std::num::NonZeroU64;

    use odyssey_hub_common::accessory::AccessoryInfo;

    use super::*;

    #[test]
    fn an_app_gets_everything_about_an_accessory() {
        let mut board =
            AccessoryInfo::with_defaults("Left markers", CommonType::MarkerControlBoard);
        board.screen_id = Some(5.into());
        board.radio = CommonRadio::Dongle { id: "A1".into() };
        let mut magazine = AccessoryInfo::with_defaults("Magazine", CommonType::DryFireMag);
        magazine.assignment = NonZeroU64::new(0x0605_0403_0201);
        let newer = AccessoryInfo {
            radio: CommonRadio::Unknown,
            ..AccessoryInfo::with_defaults("From the future", CommonType::Unknown)
        };
        let map = [
            ([3; 6], (newer, false)),
            ([1; 6], (board, true)),
            ([2; 6], (magazine, false)),
        ];
        let mut texts = Texts::default();
        let list = accessories(map.into(), &mut texts);
        let [board, magazine, newer] = &*list else {
            panic!("{list:?}");
        };
        // SAFETY: `texts` still holds the texts.
        let text = |text| unsafe { CStr::from_ptr(text) };

        assert_eq!(board.address, [1; 6]);
        assert_eq!(text(board.name), c"Left markers");
        assert_eq!(board.ty, AccessoryType::MarkerControlBoard);
        assert_eq!((board.has_screen, board.screen_id), (true, 5));
        assert_eq!(board.radio, AccessoryRadio::Dongle);
        assert_eq!(text(board.radio_id), c"A1");
        assert!(board.connected && !board.has_device);

        assert!(magazine.has_device && !magazine.has_screen && !magazine.connected);
        assert_eq!(magazine.device_uuid, [1, 2, 3, 4, 5, 6]);
        assert_eq!(magazine.radio, AccessoryRadio::System);
        assert!(magazine.radio_id.is_null());

        assert_eq!(newer.ty, AccessoryType::Unknown);
        assert_eq!(newer.radio, AccessoryRadio::Unknown);
    }
}
