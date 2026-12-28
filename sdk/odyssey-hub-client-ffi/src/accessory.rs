use std::ffi::{CStr, c_char};
use std::num::NonZeroU64;

use odyssey_hub_common::accessory::{
    AccessoryInfo, AccessoryInfoMap, AccessoryMap, AccessoryRadio as CommonRadio,
    AccessoryType as CommonType,
};

use crate::client::Failure;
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
    /// Odyssey Desktop reported a type this SDK does not recognize. If you pass it to
    /// `client_update_accessory_info_map`, the accessory keeps its type.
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
    /// Odyssey Desktop reported a radio this SDK does not recognize. If you pass it to
    /// `client_update_accessory_info_map`, the accessory keeps its radio.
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
    /// `client_update_accessory_info_map` ignores it.
    pub connected: bool,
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

impl From<AccessoryType> for CommonType {
    fn from(ty: AccessoryType) -> Self {
        match ty {
            AccessoryType::DryFireMag => Self::DryFireMag,
            AccessoryType::MantisX => Self::MantisX,
            AccessoryType::MarkerControlBoard => Self::MarkerControlBoard,
            AccessoryType::Unknown => Self::Unknown,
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

/// Copies what the app passes.
///
/// # Safety
///
/// `accessories` must point to `len` accessories with valid texts, or be null if `len` is 0.
pub(crate) unsafe fn accessory_map(
    accessories: *const Accessory,
    len: usize,
) -> Result<AccessoryInfoMap, Failure> {
    if len == 0 {
        return Ok(AccessoryInfoMap::new());
    }
    // SAFETY: The caller passes `len` accessories.
    let accessories = unsafe { std::slice::from_raw_parts(accessories, len) };
    accessories
        .iter()
        // SAFETY: The caller passes valid texts.
        .map(|accessory| Ok((accessory.address, unsafe { info(accessory) }?)))
        .collect()
}

/// # Safety
///
/// The texts of `accessory` must be null or valid.
unsafe fn info(accessory: &Accessory) -> Result<AccessoryInfo, Failure> {
    // SAFETY: The caller passes valid texts.
    let name = unsafe { text(accessory.name) }?;
    let radio_id = || {
        // SAFETY: The caller passes valid texts.
        let id = unsafe { text(accessory.radio_id) }?;
        if id.trim().is_empty() {
            return Err(Failure::invalid_argument("radio_id must name the radio"));
        }
        Ok(id)
    };
    let mut info = AccessoryInfo::with_defaults(name, accessory.ty.into());
    if accessory.has_device {
        let [a, b, c, d, e, f] = accessory.device_uuid;
        let assignment = NonZeroU64::new(u64::from_le_bytes([a, b, c, d, e, f, 0, 0]));
        let missing = || Failure::invalid_argument("device_uuid must be the UUID of a device");
        info.assignment = Some(assignment.ok_or_else(missing)?);
    }
    info.screen_id = accessory.has_screen.then(|| accessory.screen_id.into());
    info.radio = match accessory.radio {
        AccessoryRadio::System => CommonRadio::System,
        AccessoryRadio::Native => CommonRadio::Native { id: radio_id()? },
        AccessoryRadio::Dongle => CommonRadio::Dongle { id: radio_id()? },
        AccessoryRadio::Unknown => CommonRadio::Unknown,
    };
    Ok(info)
}

/// # Safety
///
/// `text` must be null or point to a NUL-terminated text.
unsafe fn text(text: *const c_char) -> Result<String, Failure> {
    if text.is_null() {
        return Err(Failure::invalid_argument("a text of an accessory is null"));
    }
    // SAFETY: The caller passes a NUL-terminated text.
    match unsafe { CStr::from_ptr(text) }.to_str() {
        Ok(text) => Ok(text.to_owned()),
        Err(_not_utf8) => Err(Failure::invalid_argument(
            "a text of an accessory is not UTF-8",
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accessories_survive_a_read_and_a_save() {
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
        let saved: AccessoryInfoMap = [([1; 6], board), ([2; 6], magazine), ([3; 6], newer)].into();
        let map = saved.clone().into_iter();
        let map = map.map(|(address, info)| (address, (info, true))).collect();
        let mut texts = Texts::default();
        let read = accessories(map, &mut texts);
        assert_eq!(read[1].device_uuid, [1, 2, 3, 4, 5, 6]);
        // SAFETY: `texts` still holds the texts.
        let written = unsafe { accessory_map(read.as_ptr(), read.len()) };
        assert_eq!(written.expect("valid accessories"), saved);
    }

    #[test]
    fn an_accessory_that_makes_no_sense_is_refused() {
        let valid = Accessory {
            address: [1; 6],
            ty: AccessoryType::MarkerControlBoard,
            name: c"Markers".as_ptr(),
            has_device: false,
            device_uuid: [0; 6],
            has_screen: false,
            screen_id: 0,
            radio: AccessoryRadio::System,
            radio_id: std::ptr::null(),
            connected: false,
        };
        // SAFETY: Every text is null or a literal.
        let refused = |accessory| unsafe { accessory_map(&raw const accessory, 1) }.is_err();
        assert!(!refused(valid));
        assert!(refused(Accessory {
            name: std::ptr::null(),
            ..valid
        }));
        assert!(refused(Accessory {
            has_device: true,
            ..valid
        }));
        for radio_id in [std::ptr::null(), c" ".as_ptr()] {
            assert!(refused(Accessory {
                radio: AccessoryRadio::Dongle,
                radio_id,
                ..valid
            }));
        }
    }
}
