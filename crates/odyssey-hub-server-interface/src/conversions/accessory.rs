use std::num::NonZero;

use odyssey_hub_common as common;

use super::UNRECOGNIZED;
use super::hardware_address::{address_from_key, address_to_key};
use crate::marker_ota_step::{Sending, Step};
use crate::{
    AccessoryFeature, AccessoryInfo, AccessoryInfoMap, AccessoryMapReply, AccessoryStatus,
    AccessoryType,
};

impl From<common::accessory::AccessoryFeature> for AccessoryFeature {
    fn from(v: common::accessory::AccessoryFeature) -> Self {
        match v {
            common::accessory::AccessoryFeature::Impact => Self::Impact,
        }
    }
}
impl From<AccessoryFeature> for common::accessory::AccessoryFeature {
    fn from(v: AccessoryFeature) -> Self {
        match v {
            AccessoryFeature::Impact => Self::Impact,
        }
    }
}
fn type_to_wire(ty: common::accessory::AccessoryType) -> i32 {
    match ty {
        common::accessory::AccessoryType::DryFireMag => AccessoryType::DryFireMag as i32,
        common::accessory::AccessoryType::MantisX => AccessoryType::MantisX as i32,
        common::accessory::AccessoryType::MarkerControlBoard => {
            AccessoryType::MarkerControlBoard as i32
        }
        common::accessory::AccessoryType::Unknown => UNRECOGNIZED,
    }
}
impl From<AccessoryType> for common::accessory::AccessoryType {
    fn from(v: AccessoryType) -> Self {
        match v {
            AccessoryType::DryFireMag => Self::DryFireMag,
            AccessoryType::MantisX => Self::MantisX,
            AccessoryType::MarkerControlBoard => Self::MarkerControlBoard,
        }
    }
}

impl From<common::accessory::AccessoryInfo> for AccessoryInfo {
    fn from(v: common::accessory::AccessoryInfo) -> Self {
        Self {
            name: v.name,
            ty: type_to_wire(v.ty),
            assignment: v.assignment.map_or(0, NonZero::get),
            screen_id: v.screen_id.map(u32::from),
            radio: Some(v.radio.into()),
            features: v
                .features
                .into_iter()
                .map(|f| AccessoryFeature::from(f) as i32)
                .collect(),
        }
    }
}
impl TryFrom<AccessoryInfo> for common::accessory::AccessoryInfo {
    type Error = &'static str;

    fn try_from(v: AccessoryInfo) -> Result<Self, Self::Error> {
        Ok(Self {
            name: v.name,
            ty: AccessoryType::try_from(v.ty)
                .map_or(common::accessory::AccessoryType::Unknown, Into::into),
            assignment: NonZero::new(v.assignment),
            radio: v
                .radio
                .map(TryInto::try_into)
                .transpose()?
                .unwrap_or_default(),
            screen_id: v
                .screen_id
                .map(|id| {
                    id.try_into()
                        .map_err(|_conversion_error| "screen id out of range")
                })
                .transpose()?,
            // An unknown feature is left out. The hub keeps the saved features on an update.
            features: v
                .features
                .into_iter()
                .filter_map(|f| AccessoryFeature::try_from(f).ok())
                .map(common::accessory::AccessoryFeature::from)
                .collect(),
        })
    }
}

impl From<common::accessory::AccessoryMap> for AccessoryMapReply {
    fn from(map: common::accessory::AccessoryMap) -> Self {
        let mut accessory_map = std::collections::HashMap::new();
        for (address, (info, connected)) in map {
            accessory_map.insert(
                address_to_key(address),
                AccessoryStatus {
                    accessory: Some(info.into()),
                    connected,
                },
            );
        }
        Self { accessory_map }
    }
}
impl TryFrom<AccessoryMapReply> for common::accessory::AccessoryMap {
    type Error = &'static str;

    fn try_from(v: AccessoryMapReply) -> Result<Self, Self::Error> {
        v.accessory_map
            .into_iter()
            .map(|(key, status)| {
                let info = status
                    .accessory
                    .ok_or("accessory status missing accessory")?;
                Ok((address_from_key(key)?, (info.try_into()?, status.connected)))
            })
            .collect()
    }
}

impl TryFrom<AccessoryInfoMap> for common::accessory::AccessoryInfoMap {
    type Error = &'static str;

    fn try_from(v: AccessoryInfoMap) -> Result<Self, Self::Error> {
        v.accessory_info_map
            .into_iter()
            .map(|(key, info)| Ok((address_from_key(key)?, info.try_into()?)))
            .collect()
    }
}
impl From<common::accessory::AccessoryInfoMap> for AccessoryInfoMap {
    fn from(map: common::accessory::AccessoryInfoMap) -> Self {
        let mut accessory_info_map = std::collections::HashMap::new();
        for (address, info) in map {
            accessory_info_map.insert(address_to_key(address), info.into());
        }
        Self { accessory_info_map }
    }
}

impl From<common::accessory::AccessoryRadio> for crate::AccessoryRadio {
    fn from(radio: common::accessory::AccessoryRadio) -> Self {
        use common::accessory::AccessoryRadio as Radio;
        let (kind, id) = match radio {
            Radio::System => (crate::AccessoryRadioKind::System as i32, String::new()),
            Radio::Native { id } => (crate::AccessoryRadioKind::Native as i32, id),
            Radio::Dongle { id } => (crate::AccessoryRadioKind::Dongle as i32, id),
            Radio::Unknown => (UNRECOGNIZED, String::new()),
        };
        Self { kind, id }
    }
}

impl TryFrom<crate::AccessoryRadio> for common::accessory::AccessoryRadio {
    type Error = &'static str;

    fn try_from(value: crate::AccessoryRadio) -> Result<Self, Self::Error> {
        use crate::AccessoryRadioKind;
        let Ok(kind) = AccessoryRadioKind::try_from(value.kind) else {
            return Ok(Self::Unknown);
        };
        match kind {
            AccessoryRadioKind::System if value.id.is_empty() => Ok(Self::System),
            AccessoryRadioKind::Native if valid_radio_id(&value.id) => {
                Ok(Self::Native { id: value.id })
            }
            AccessoryRadioKind::Dongle if valid_radio_id(&value.id) => {
                Ok(Self::Dongle { id: value.id })
            }
            _ => Err("invalid accessory radio id"),
        }
    }
}

fn valid_radio_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 256 && !id.chars().any(char::is_control) && id.trim() == id
}

impl From<common::accessory::AccessoryConnectionState> for crate::AccessoryConnectionState {
    fn from(value: common::accessory::AccessoryConnectionState) -> Self {
        use common::accessory::AccessoryConnectionState as State;
        match value {
            State::Idle => Self::Idle,
            State::Connecting => Self::Connecting,
            State::Connected => Self::Connected,
            State::Failed => Self::Failed,
            State::RadioUnavailable => Self::RadioUnavailable,
            State::OutOfRange => Self::OutOfRange,
        }
    }
}

impl From<crate::AccessoryConnectionState> for common::accessory::AccessoryConnectionState {
    fn from(value: crate::AccessoryConnectionState) -> Self {
        match value {
            crate::AccessoryConnectionState::Idle => Self::Idle,
            crate::AccessoryConnectionState::Connecting => Self::Connecting,
            crate::AccessoryConnectionState::Connected => Self::Connected,
            crate::AccessoryConnectionState::Failed => Self::Failed,
            crate::AccessoryConnectionState::RadioUnavailable => Self::RadioUnavailable,
            crate::AccessoryConnectionState::OutOfRange => Self::OutOfRange,
        }
    }
}

impl From<common::accessory::AccessoryProblem> for crate::AccessoryProblem {
    fn from(problem: common::accessory::AccessoryProblem) -> Self {
        use common::accessory::AccessoryProblem as Problem;

        use crate::accessory_problem::Kind;
        let kind = match problem {
            Problem::RadioOff => Kind::RadioOff,
            Problem::NoRadio => Kind::NoRadio,
            Problem::DongleUnplugged => Kind::DongleUnplugged,
            Problem::DongleOutdated => Kind::DongleOutdated,
            Problem::DongleUnusable => Kind::DongleUnusable,
            Problem::DongleFull => Kind::DongleFull,
            Problem::DonglePairingsFull => Kind::DonglePairingsFull,
            Problem::BoardOutdated => Kind::BoardOutdated,
            Problem::DesktopOutdated => Kind::DesktopOutdated,
            Problem::BoardMismatch => Kind::BoardMismatch,
            Problem::PairAgain => Kind::PairAgain,
            Problem::NotReady => Kind::NotReady,
            Problem::Other(_) => Kind::Other,
        };
        Self {
            kind: kind.into(),
            // Also for the others, so that a client which doesn't know the kind can show it.
            text: problem.to_string(),
        }
    }
}

impl From<crate::AccessoryProblem> for common::accessory::AccessoryProblem {
    fn from(problem: crate::AccessoryProblem) -> Self {
        use crate::accessory_problem::Kind;
        match Kind::try_from(problem.kind).unwrap_or(Kind::Other) {
            Kind::RadioOff => Self::RadioOff,
            Kind::NoRadio => Self::NoRadio,
            Kind::DongleUnplugged => Self::DongleUnplugged,
            Kind::DongleOutdated => Self::DongleOutdated,
            Kind::DongleUnusable => Self::DongleUnusable,
            Kind::DongleFull => Self::DongleFull,
            Kind::DonglePairingsFull => Self::DonglePairingsFull,
            Kind::BoardOutdated => Self::BoardOutdated,
            Kind::DesktopOutdated => Self::DesktopOutdated,
            Kind::BoardMismatch => Self::BoardMismatch,
            Kind::PairAgain => Self::PairAgain,
            Kind::NotReady => Self::NotReady,
            Kind::Other => Self::Other(problem.text),
        }
    }
}

impl From<common::accessory::AccessoryRadioInfo> for crate::AccessoryRadioInfo {
    fn from(value: common::accessory::AccessoryRadioInfo) -> Self {
        Self {
            radio: Some(value.radio.into()),
            name: value.name,
            is_default: value.is_default,
            available: value.available,
            accessory_supported: value.accessory_supported,
            connected_accessories: value.connected_accessories,
            connecting_accessories: value.connecting_accessories,
            connected_trackers: value.connected_trackers,
            capacity: value.capacity,
            accessory_capacity: value.accessory_capacity,
            connections: value
                .connections
                .into_iter()
                .map(|connection| crate::AccessoryConnectionInfo {
                    address: address_to_key(connection.address),
                    state: crate::AccessoryConnectionState::from(connection.state) as i32,
                    problem: connection.problem.map(Into::into),
                    firmware_version_string: connection.firmware_version,
                })
                .collect(),
            nearby: value
                .nearby
                .into_iter()
                .map(|nearby| crate::DiscoveredAccessory {
                    address: address_to_key(nearby.address),
                    name: nearby.name,
                    ty: type_to_wire(nearby.ty),
                    pairing_window_expires_at_ms: nearby.pairing_window_expires_at_ms,
                })
                .collect(),
            problem: value.problem.map(Into::into),
        }
    }
}

impl TryFrom<crate::AccessoryRadioInfo> for common::accessory::AccessoryRadioInfo {
    type Error = &'static str;

    fn try_from(value: crate::AccessoryRadioInfo) -> Result<Self, Self::Error> {
        let links = value
            .connected_accessories
            .checked_add(value.connected_trackers)
            .and_then(|n| n.checked_add(value.connecting_accessories))
            .ok_or("radio count overflow")?;
        if value.capacity.is_some_and(|cap| links > cap)
            || value.accessory_capacity.is_some_and(|cap| {
                value
                    .connected_accessories
                    .saturating_add(value.connecting_accessories)
                    > cap
            })
            || matches!((value.capacity, value.accessory_capacity), (Some(total), Some(accessories)) if accessories > total)
        {
            return Err("radio count exceeds reported capacity");
        }
        Ok(Self {
            radio: value.radio.ok_or("radio info missing radio")?.try_into()?,
            name: value.name,
            is_default: value.is_default,
            available: value.available,
            accessory_supported: value.accessory_supported,
            connected_accessories: value.connected_accessories,
            connecting_accessories: value.connecting_accessories,
            connected_trackers: value.connected_trackers,
            capacity: value.capacity,
            accessory_capacity: value.accessory_capacity,
            connections: value
                .connections
                .into_iter()
                .map(|connection| {
                    Ok(common::accessory::AccessoryConnectionInfo {
                        address: address_from_key(connection.address)?,
                        state: crate::AccessoryConnectionState::try_from(connection.state)
                            .map_err(|_conversion_error| "unknown accessory connection state")?
                            .into(),
                        problem: connection.problem.map(Into::into),
                        firmware_version: connection.firmware_version_string,
                    })
                })
                .collect::<Result<_, Self::Error>>()?,
            nearby: value
                .nearby
                .into_iter()
                .map(|nearby| {
                    Ok(common::accessory::DiscoveredAccessory {
                        address: address_from_key(nearby.address)?,
                        name: nearby.name,
                        ty: AccessoryType::try_from(nearby.ty)
                            .map_or(common::accessory::AccessoryType::Unknown, Into::into),
                        pairing_window_expires_at_ms: nearby.pairing_window_expires_at_ms,
                    })
                })
                .collect::<Result<_, Self::Error>>()?,
            problem: value.problem.map(Into::into),
        })
    }
}

impl From<Vec<common::accessory::AccessoryRadioInfo>> for crate::AccessoryRadiosReply {
    fn from(radios: Vec<common::accessory::AccessoryRadioInfo>) -> Self {
        Self {
            radios: radios.into_iter().map(Into::into).collect(),
        }
    }
}

impl TryFrom<crate::AccessoryRadiosReply> for Vec<common::accessory::AccessoryRadioInfo> {
    type Error = &'static str;

    fn try_from(value: crate::AccessoryRadiosReply) -> Result<Self, Self::Error> {
        value.radios.into_iter().map(TryInto::try_into).collect()
    }
}

impl From<([u8; 6], common::accessory::NewAccessory)> for crate::EnrollAccessoryRequest {
    fn from((address, accessory): ([u8; 6], common::accessory::NewAccessory)) -> Self {
        Self {
            address: address_to_key(address),
            name: accessory.name,
            ty: type_to_wire(accessory.ty),
            radio: Some(accessory.radio.into()),
        }
    }
}

impl TryFrom<crate::EnrollAccessoryRequest> for ([u8; 6], common::accessory::NewAccessory) {
    type Error = &'static str;

    fn try_from(value: crate::EnrollAccessoryRequest) -> Result<Self, Self::Error> {
        let radio = value.radio.ok_or("enrollment missing accessory radio")?;
        let radio = common::accessory::AccessoryRadio::try_from(radio)?;
        if radio == common::accessory::AccessoryRadio::Unknown {
            return Err("unknown accessory radio kind");
        }
        let accessory = common::accessory::NewAccessory {
            name: value.name,
            ty: AccessoryType::try_from(value.ty)
                .map_err(|_conversion_error| "unknown accessory type")?
                .into(),
            radio,
        };
        Ok((address_from_key(value.address)?, accessory))
    }
}

impl From<[u8; 6]> for crate::ForgetAccessoryRequest {
    fn from(address: [u8; 6]) -> Self {
        Self {
            address: address_to_key(address),
        }
    }
}

impl TryFrom<crate::ForgetAccessoryRequest> for [u8; 6] {
    type Error = &'static str;

    fn try_from(value: crate::ForgetAccessoryRequest) -> Result<Self, Self::Error> {
        address_from_key(value.address)
    }
}

impl From<([u8; 6], Option<common::accessory::AccessoryAssignment>)>
    for crate::AssignAccessoryRequest
{
    fn from(
        (address, assignment): ([u8; 6], Option<common::accessory::AccessoryAssignment>),
    ) -> Self {
        use crate::assign_accessory_request::Assignment;
        Self {
            address: address_to_key(address),
            assignment: assignment.map(|assignment| match assignment {
                common::accessory::AccessoryAssignment::Device(uuid) => {
                    Assignment::DeviceUuid(uuid.to_vec())
                }
                common::accessory::AccessoryAssignment::Screen(id) => {
                    Assignment::ScreenId(id.into())
                }
            }),
        }
    }
}

impl TryFrom<crate::AssignAccessoryRequest>
    for ([u8; 6], Option<common::accessory::AccessoryAssignment>)
{
    type Error = &'static str;

    fn try_from(value: crate::AssignAccessoryRequest) -> Result<Self, Self::Error> {
        use crate::assign_accessory_request::Assignment;
        let assignment = value.assignment.map(|assignment| match assignment {
            Assignment::DeviceUuid(uuid) => <[u8; 6]>::try_from(uuid)
                .ok()
                .filter(|uuid| *uuid != [0; 6])
                .map(common::accessory::AccessoryAssignment::Device)
                .ok_or("device uuid must be the 6 bytes of a device"),
            Assignment::ScreenId(id) => common::config::ScreenId::try_from(id)
                .ok()
                .filter(|id| id.is_tracked())
                .map(common::accessory::AccessoryAssignment::Screen)
                .ok_or("screen id out of range"),
        });
        Ok((address_from_key(value.address)?, assignment.transpose()?))
    }
}

impl From<[u8; 6]> for crate::ResetMarkerModeRequest {
    fn from(address: [u8; 6]) -> Self {
        Self {
            address: address_to_key(address),
        }
    }
}

impl TryFrom<crate::ResetMarkerModeRequest> for [u8; 6] {
    type Error = &'static str;

    fn try_from(value: crate::ResetMarkerModeRequest) -> Result<Self, Self::Error> {
        address_from_key(value.address)
    }
}

impl From<([u8; 6], String)> for crate::MarkerOtaRequest {
    fn from((address, desktop_version): ([u8; 6], String)) -> Self {
        Self {
            address: address_to_key(address),
            desktop_version,
        }
    }
}

impl TryFrom<crate::MarkerOtaRequest> for ([u8; 6], String) {
    type Error = &'static str;

    fn try_from(value: crate::MarkerOtaRequest) -> Result<Self, Self::Error> {
        let address = address_from_key(value.address)
            .map_err(|_too_long| "marker address exceeds 48 bits")?;
        Ok((address, value.desktop_version))
    }
}

impl From<common::accessory::MarkerUpdateStep> for crate::MarkerOtaStep {
    fn from(step: common::accessory::MarkerUpdateStep) -> Self {
        use common::accessory::MarkerUpdateStep as From;

        Self {
            step: Some(match step {
                From::Sending { sent, total } => Step::Sending(Sending { sent, total }),
                From::Installed(version) => Step::Installed(version.to_string()),
                From::AlreadyCurrent(version) => Step::AlreadyCurrent(version.to_string()),
            }),
        }
    }
}

impl TryFrom<crate::MarkerOtaStep> for common::accessory::MarkerUpdateStep {
    type Error = &'static str;

    fn try_from(value: crate::MarkerOtaStep) -> Result<Self, Self::Error> {
        let version = |text: &str| text.parse().map_err(|_error| "invalid firmware version");
        Ok(match value.step.ok_or("missing update step")? {
            Step::Sending(Sending { sent, total }) => Self::Sending { sent, total },
            Step::Installed(text) => Self::Installed(version(&text)?),
            Step::AlreadyCurrent(text) => Self::AlreadyCurrent(version(&text)?),
        })
    }
}

#[cfg(test)]
mod tests {
    use odyssey_hub_common::config::ScreenId;
    use prost::Message as _;

    use super::*;

    #[test]
    fn an_assignment_names_a_device_or_a_screen() {
        use common::accessory::AccessoryAssignment;

        use crate::AssignAccessoryRequest;
        use crate::assign_accessory_request::Assignment;

        type Read = ([u8; 6], Option<AccessoryAssignment>);
        let address = [1, 2, 3, 4, 5, 0xff];
        for assignment in [
            None,
            Some(AccessoryAssignment::Device([6; 6])),
            Some(AccessoryAssignment::Screen(ScreenId::new(2))),
        ] {
            let request = AssignAccessoryRequest::from((address, assignment));
            assert_eq!(Read::try_from(request), Ok((address, assignment)));
        }
        for assignment in [
            Assignment::DeviceUuid(vec![1; 5]),
            Assignment::DeviceUuid(vec![0; 6]),
            Assignment::ScreenId(ScreenId::COUNT as u32),
            Assignment::ScreenId(256),
        ] {
            let request = AssignAccessoryRequest {
                address: 1,
                assignment: Some(assignment.clone()),
            };
            assert!(Read::try_from(request).is_err(), "{assignment:?}");
        }
    }

    #[test]
    fn a_new_accessory_needs_a_type_and_a_radio_that_the_hub_knows() {
        use common::accessory::{AccessoryRadio, NewAccessory};

        use crate::EnrollAccessoryRequest;

        type Read = ([u8; 6], NewAccessory);
        let accessory = NewAccessory {
            name: "markers".to_owned(),
            ty: common::accessory::AccessoryType::MarkerControlBoard,
            radio: AccessoryRadio::Dongle { id: "A".to_owned() },
        };
        let request = EnrollAccessoryRequest::from(([1; 6], accessory.clone()));
        assert_eq!(Read::try_from(request.clone()), Ok(([1; 6], accessory)));
        for wrong in [
            EnrollAccessoryRequest {
                ty: UNRECOGNIZED,
                ..request.clone()
            },
            EnrollAccessoryRequest {
                radio: None,
                ..request.clone()
            },
            EnrollAccessoryRequest {
                radio: Some(AccessoryRadio::Unknown.into()),
                ..request
            },
        ] {
            Read::try_from(wrong).expect_err("there is nothing saved to keep");
        }
    }

    #[test]
    fn requests_for_one_accessory_carry_its_whole_address() {
        let address = [1, 2, 3, 4, 5, 0xff];
        let forget = crate::ForgetAccessoryRequest::from(address);
        assert_eq!(<[u8; 6]>::try_from(forget), Ok(address));
        let reset = crate::ResetMarkerModeRequest::from(address);
        assert_eq!(<[u8; 6]>::try_from(reset), Ok(address));
        let update = crate::MarkerOtaRequest::from((address, "1.2.3".to_owned()));
        assert_eq!(
            <([u8; 6], String)>::try_from(update.clone()),
            Ok((address, "1.2.3".to_owned()))
        );
        <([u8; 6], String)>::try_from(crate::MarkerOtaRequest {
            address: 1 << 48,
            ..update
        })
        .expect_err("a longer address must not become another board's");
    }

    #[test]
    fn update_steps_arrive_as_they_were_sent() {
        use common::accessory::MarkerUpdateStep;

        let version = "0.1.4-nightly.20261210.t103752.gf6829a8826cc"
            .parse()
            .unwrap();
        for step in [
            MarkerUpdateStep::Sending { sent: 0, total: 9 },
            MarkerUpdateStep::Installed(version),
            MarkerUpdateStep::AlreadyCurrent(version),
        ] {
            assert_eq!(crate::MarkerOtaStep::from(step).try_into(), Ok(step));
        }
        MarkerUpdateStep::try_from(crate::MarkerOtaStep { step: None })
            .expect_err("a step of a newer hub is no progress");
    }

    #[test]
    fn pairing_window_wire_presence_distinguishes_unknown_closed_and_open() {
        for (bytes, expiry) in [
            (&[8, 1][..], None),
            (&[8, 1, 32, 0][..], Some(0)),
            (&[8, 1, 32, 0xe8, 0x07][..], Some(1000)),
        ] {
            let accessory = crate::DiscoveredAccessory::decode(bytes).unwrap();
            assert_eq!(accessory.pairing_window_expires_at_ms, expiry);
            assert_eq!(accessory.encode_to_vec(), bytes);
        }
    }

    #[test]
    fn radio_routes_reject_malformed_fixed_ids() {
        for radio in [
            crate::AccessoryRadio {
                kind: crate::AccessoryRadioKind::System as i32,
                id: "unexpected".into(),
            },
            crate::AccessoryRadio {
                kind: crate::AccessoryRadioKind::Native as i32,
                id: String::new(),
            },
            crate::AccessoryRadio {
                kind: crate::AccessoryRadioKind::Dongle as i32,
                id: "usb\nid".into(),
            },
        ] {
            common::accessory::AccessoryRadio::try_from(radio)
                .expect_err("invalid radio route must be rejected");
        }
        let legacy = common::accessory::AccessoryInfo::try_from(AccessoryInfo::default()).unwrap();
        assert_eq!(legacy.radio, common::accessory::AccessoryRadio::System);
    }

    #[test]
    fn unknown_capacity_accepts_eighth_link_and_keeps_original_errors() {
        let native = crate::AccessoryRadioInfo {
            radio: Some(
                common::accessory::AccessoryRadio::Native {
                    id: "00:11:22:33:44:55".into(),
                }
                .into(),
            ),
            connected_accessories: 8,
            connecting_accessories: 2,
            available: true,
            accessory_supported: true,
            problem: Some(
                common::accessory::AccessoryProblem::from(
                    "org.bluez.Error.Failed: connection canceled",
                )
                .into(),
            ),
            ..Default::default()
        };
        let decoded = common::accessory::AccessoryRadioInfo::try_from(native.clone()).unwrap();
        assert_eq!(decoded.connected_accessories, 8);
        assert_eq!(decoded.capacity, None);
        assert_eq!(
            decoded.problem,
            Some("org.bluez.Error.Failed: connection canceled".into())
        );
        let mut bounded = native;
        bounded.capacity = Some(9);
        assert_eq!(
            common::accessory::AccessoryRadioInfo::try_from(bounded).unwrap_err(),
            "radio count exceeds reported capacity"
        );
    }

    #[test]
    fn problems_arrive_as_they_were_sent() {
        use common::accessory::AccessoryProblem as Problem;

        for problem in [
            Problem::RadioOff,
            Problem::NoRadio,
            Problem::DongleUnplugged,
            Problem::DongleOutdated,
            Problem::DongleUnusable,
            Problem::DongleFull,
            Problem::DonglePairingsFull,
            Problem::BoardOutdated,
            Problem::DesktopOutdated,
            Problem::BoardMismatch,
            Problem::PairAgain,
            Problem::NotReady,
            Problem::Other("GATT failed".to_owned()),
        ] {
            let sent = crate::AccessoryProblem::from(problem.clone());
            assert_eq!(sent.text, problem.to_string());
            assert_eq!(Problem::from(sent), problem);
        }
        let newer = crate::AccessoryProblem {
            kind: 1000,
            text: "The battery is empty. Charge it.".to_owned(),
        };
        assert_eq!(Problem::from(newer.clone()), Problem::Other(newer.text));
    }

    #[test]
    fn unknown_accessory_values_keep_the_whole_map() {
        let status = |name: &str, ty, features, kind| AccessoryStatus {
            accessory: Some(AccessoryInfo {
                name: name.to_owned(),
                ty,
                features,
                radio: Some(crate::AccessoryRadio {
                    kind,
                    id: String::new(),
                }),
                ..AccessoryInfo::default()
            }),
            connected: true,
        };
        let impact = AccessoryFeature::Impact as i32;
        let map = common::accessory::AccessoryMap::try_from(AccessoryMapReply {
            accessory_map: [
                (1, status("known", 0, vec![impact], 0)),
                (2, status("type", i32::MAX, vec![i32::MAX], 0)),
                (3, status("feature", 0, vec![impact, i32::MAX], 0)),
                (4, status("radio", 0, vec![impact], i32::MAX)),
            ]
            .into(),
        })
        .expect("added values do not invalidate the map");
        assert_eq!(map.len(), 4);
        let info = |key| &map[&address_from_key(key).unwrap()].0;
        assert_eq!(info(1).ty, common::accessory::AccessoryType::DryFireMag);
        assert_eq!(info(2).ty, common::accessory::AccessoryType::Unknown);
        assert_eq!(info(2).name, "type");
        assert!(info(2).features.is_empty());
        assert_eq!(info(3).features, info(1).features);
        assert_eq!(info(4).radio, common::accessory::AccessoryRadio::Unknown);

        let sent = AccessoryInfoMap::from(common::accessory::AccessoryInfoMap::from([
            ([1; 6], info(2).clone()),
            ([2; 6], info(4).clone()),
        ]));
        let sent = common::accessory::AccessoryInfoMap::try_from(sent).unwrap();
        assert_eq!(&sent[&[1; 6]], info(2));
        assert_eq!(&sent[&[2; 6]], info(4));
    }

    #[test]
    fn marker_screen_assignment_round_trips_and_rejects_oversized_ids() {
        let mut board = common::accessory::AccessoryInfo::with_defaults(
            "markers",
            common::accessory::AccessoryType::MarkerControlBoard,
        );
        for screen in [None, Some(0), Some(u8::MAX)] {
            board.screen_id = screen.map(ScreenId::new);
            let encoded = AccessoryInfo::from(board.clone());
            assert_eq!(
                common::accessory::AccessoryInfo::try_from(encoded).unwrap(),
                board
            );
        }
        for screen in [256, u32::MAX] {
            let mut encoded = AccessoryInfo::from(board.clone());
            encoded.screen_id = Some(screen);
            assert_eq!(
                common::accessory::AccessoryInfo::try_from(encoded).unwrap_err(),
                "screen id out of range",
            );
        }
    }

    #[test]
    fn accessory_status_requires_its_info() {
        let reply = AccessoryMapReply {
            accessory_map: [(
                1,
                AccessoryStatus {
                    accessory: None,
                    connected: true,
                },
            )]
            .into(),
        };
        common::accessory::AccessoryMap::try_from(reply)
            .expect_err("accessory status without info must be rejected");
    }
}
