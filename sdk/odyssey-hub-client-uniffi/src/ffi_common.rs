use odyssey_hub_common as common;

/// Implements `From` by converting each named field.
///
/// Since: UniFFI SDK 0.2.1 (earliest tagged release).
#[macro_export]
macro_rules! impl_from_simple {
    ($from:path => $to:ty, $($field:ident),+) => {
        impl From<$from> for $to {
            fn from(value: $from) -> Self {
                Self {
                    $(
                        $field: value.$field.into(),
                    )+
                }
            }
        }
    };
}

/// A device known to the hub.
///
/// Since: UniFFI SDK 0.2.1 (earliest tagged release).
#[derive(uniffi::Record, Clone, Debug)]
pub struct Device {
    pub uuid: Vec<u8>,
    pub transport: common::device::Transport,
    /// Whether the hub holds a control link.
    ///
    /// Since: UniFFI SDK 0.4.0.
    pub control: bool,
    /// Whether the unit is in its bootloader or the application accepts a USB DFU detach.
    ///
    /// Since: UniFFI SDK 0.4.0.
    pub dfu: common::device::DfuMode,
    pub firmware_version: Option<Vec<u32>>,
    /// Since: UniFFI SDK 0.4.0.
    pub firmware_version_string: Option<String>,
    pub events_transport: common::device::EventsTransport,
    pub events_connected: bool,
    pub product_id: Option<u16>,
    pub name: String,
    /// Whether the hub has a settled reading for `netcore_version`.
    ///
    /// Since: UniFFI SDK 0.4.0.
    pub netcore_known: bool,
    /// Version of the radio controller firmware in the format of `firmware_version_string`.
    /// It is absent when unknown, but its absence is meaningful only when `netcore_known` is true.
    ///
    /// Since: UniFFI SDK 0.4.0.
    pub netcore_version: Option<String>,
    /// Version of the installed stage2 bootloader in the format of `firmware_version_string`.
    /// It is absent when unknown.
    ///
    /// Since: UniFFI SDK 0.4.0.
    pub bootloader_version: Option<String>,
    /// Reason the hub limits service for this device.
    ///
    /// Since: UniFFI SDK 0.4.0.
    pub gate: common::device::DeviceGate,
}

/// An event from the hub.
///
/// Since: UniFFI SDK 0.2.1 (earliest tagged release).
#[derive(uniffi::Enum, Clone, Debug)]
pub enum Event {
    AccessoryEvent(AccessoryEvent),
    DeviceEvent(DeviceEvent),
    DonglePairingResult(DonglePairingResult),
}

/// How a change to a device's zero ended.
///
/// Since: UniFFI SDK 0.5.0.
#[derive(uniffi::Enum, Clone, Debug, PartialEq, Eq)]
pub enum ZeroOutcome {
    Done,
    /// Nobody knows where the device is, because its camera doesn't see the markers of a
    /// calibrated screen. Its zero is as before.
    NoAim,
    /// The zero stays in use, but only until Odyssey Desktop closes. `problem` says why.
    NotSaved {
        problem: String,
    },
    /// Odyssey Desktop took the request and didn't say how it ended. Versions up to 0.7.5 only
    /// send a `ZeroResult` or `SaveZeroResult` event.
    Unknown,
}

impl From<common::zero::ZeroOutcome> for ZeroOutcome {
    fn from(outcome: common::zero::ZeroOutcome) -> Self {
        use common::zero::ZeroOutcome as Hub;

        match outcome {
            Hub::Done => Self::Done,
            Hub::NoAim => Self::NoAim,
            Hub::NotSaved(problem) => Self::NotSaved { problem },
            // The SDK has no call that puts back a zero.
            Hub::NothingToPutBack | Hub::Unknown => Self::Unknown,
        }
    }
}

/// The outcome of pairing a device with a dongle. Only Odyssey Desktop 0.7.5 and older send it.
///
/// Since: UniFFI SDK 0.2.1 (earliest tagged release).
#[derive(uniffi::Record, Clone, Debug)]
pub struct DonglePairingResult {
    pub dongle_id: String,
    pub success: bool,
    pub paired_address: Vec<u8>,
    pub paired_name: String,
    pub error: String,
}

/// An event from one device.
///
/// Since: UniFFI SDK 0.2.1 (earliest tagged release).
#[derive(uniffi::Record, Clone, Debug)]
pub struct DeviceEvent {
    device: Device,
    kind: DeviceEventKind,
}

/// What a device event reports.
///
/// Since: UniFFI SDK 0.2.1 (earliest tagged release).
#[derive(uniffi::Enum, Clone, Debug)]
pub enum DeviceEventKind {
    ImuEvent(ImuEvent),
    TrackingEvent(TrackingEvent),
    ImpactEvent(ImpactEvent),
    ZeroResult(bool),
    SaveZeroResult(bool),
    /// The device snapshot reflects a change in its state.
    ///
    /// Since: UniFFI SDK 0.4.0.
    StateChanged,
    PairingResult(PairingResult),
    BatteryEvent(BatteryEvent),
}

/// The outcome of pairing a device. Only Odyssey Desktop 0.7.5 and older send it.
///
/// Since: UniFFI SDK 0.2.1 (earliest tagged release).
#[derive(uniffi::Record, Clone, Debug)]
pub struct PairingResult {
    pub success: bool,
    pub paired_address: Vec<u8>,
    pub paired_name: String,
    pub error: String,
}

/// A device's battery level and whether it is charging.
///
/// Since: UniFFI SDK 0.2.1 (earliest tagged release).
#[derive(uniffi::Record, Clone, Debug)]
pub struct BatteryEvent {
    pub percent: u8,
    pub charging: bool,
}

/// An event from an accessory.
///
/// Since: UniFFI SDK 0.2.1 (earliest tagged release).
#[derive(uniffi::Record, Clone, Debug)]
pub struct AccessoryEvent {
    pub info: AccessoryInfo,
    pub kind: AccessoryEventKind,
}

/// What an accessory event reports.
///
/// Since: UniFFI SDK 0.2.1 (earliest tagged release).
#[derive(uniffi::Enum, Clone, Debug)]
pub enum AccessoryEventKind {
    Connect(Option<u64>),
    Disconnect,
    AssignmentChange(Option<u64>),
}

/// Raw motion data from a device's sensors.
///
/// Since: UniFFI SDK 0.2.1 (earliest tagged release).
#[derive(uniffi::Record, Clone, Debug)]
pub struct ImuEvent {
    pub timestamp: u32,
    pub accel: crate::funny::Vector3f32,
    pub gyro: crate::funny::Vector3f32,
    pub euler_angles: crate::funny::Vector3f32,
}

/// One tracking update: where a device is aimed and where it is.
///
/// Since: UniFFI SDK 0.2.1 (earliest tagged release).
#[derive(uniffi::Record, Clone, Debug)]
pub struct TrackingEvent {
    pub timestamp: u32,
    pub aimpoint: crate::funny::Vector2f32,
    /// The tracker, whatever its zero.
    pub pose: Pose,
    /// Where the zeroed sight line starts and points. Its −Z axis meets the screen at `aimpoint`.
    /// Equal to `pose` without a zero, or with an Odyssey Desktop that does not send it.
    ///
    /// Since: UniFFI SDK 0.4.1.
    pub aim_pose: Pose,
    pub distance: f32,
    pub screen_id: u32,
}

/// A shot that a device or accessory detected.
///
/// Since: UniFFI SDK 0.2.1 (earliest tagged release).
#[derive(uniffi::Record, Clone, Debug)]
pub struct ImpactEvent {
    pub timestamp: u32,
}

/// Where a device is in front of the screen and which way it points.
///
/// Since: UniFFI SDK 0.2.1 (earliest tagged release).
#[derive(uniffi::Record, Clone, Debug, Default)]
pub struct Pose {
    pub rotation: crate::funny::Matrix3f32,
    pub translation: crate::funny::Matrix3x1f32,
}

/// The corners of a calibrated screen, in meters.
///
/// Since: UniFFI SDK 0.2.1 (earliest tagged release).
#[derive(uniffi::Record, Clone, Debug)]
pub struct ScreenInfo {
    pub id: u8,
    pub tl: crate::funny::Vector2f32,
    pub tr: crate::funny::Vector2f32,
    pub bl: crate::funny::Vector2f32,
    pub br: crate::funny::Vector2f32,
}

/// The kind of accessory.
///
/// Since: UniFFI SDK 0.2.1 (earliest tagged release).
#[derive(uniffi::Enum, Clone, Debug)]
pub enum AccessoryType {
    DryFireMag,
    MantisX,
    /// Since: UniFFI SDK 0.4.0.
    MarkerControlBoard,
    /// Odyssey Desktop reported a type this SDK does not recognize. If you pass it to
    /// `update_accessory_info_map`, the accessory keeps its type.
    ///
    /// Since: UniFFI SDK 0.4.0.
    Unknown,
}

/// The radio an accessory connects through.
///
/// Since: UniFFI SDK 0.4.0.
#[derive(uniffi::Enum, Clone, Debug, PartialEq, Eq)]
pub enum AccessoryRadio {
    Native {
        id: String,
    },
    Dongle {
        id: String,
    },
    /// Odyssey Desktop reported a radio this SDK does not recognize. If you pass it to
    /// `update_accessory_info_map`, the accessory keeps its radio.
    Unknown,
}

/// What `assign_accessory` has an accessory belong to.
///
/// Since: UniFFI SDK 0.5.0.
#[derive(uniffi::Enum, Clone, Debug, PartialEq, Eq)]
pub enum AccessoryAssignment {
    /// The device with this `Device.uuid`, for a shot sensor such as a dry fire magazine.
    Device { uuid: Vec<u8> },
    /// The screen with this ID, for a marker board.
    Screen { id: u8 },
}

/// An accessory's settings.
///
/// Since: UniFFI SDK 0.2.1 (earliest tagged release).
#[derive(uniffi::Record, Clone, Debug)]
pub struct AccessoryInfo {
    pub name: String,
    pub ty: AccessoryType,
    pub assignment: Option<u64>,
    /// Zero-based screen index. `None` leaves a marker board unassigned.
    ///
    /// Since: UniFFI SDK 0.4.0.
    #[uniffi(default = None)]
    pub screen_id: Option<u8>,
    /// `None` selects the system Bluetooth radio.
    ///
    /// Since: UniFFI SDK 0.4.0.
    #[uniffi(default = None)]
    pub radio: Option<AccessoryRadio>,
}

/// An accessory's settings and whether it is connected.
///
/// Since: UniFFI SDK 0.2.1 (earliest tagged release).
#[derive(uniffi::Record, Clone, Debug)]
pub struct AccessoryStatus {
    pub info: AccessoryInfo,
    pub connected: bool,
}

/// One accessory in the accessory map, keyed by its address.
///
/// Since: UniFFI SDK 0.2.1 (earliest tagged release).
#[derive(uniffi::Record, Clone, Debug)]
pub struct AccessoryMapEntry {
    pub key: u64,
    pub status: AccessoryStatus,
}

/// One accessory's settings, keyed by its address.
///
/// Since: UniFFI SDK 0.2.1 (earliest tagged release).
#[derive(uniffi::Record, Clone, Debug)]
pub struct AccessoryInfoMapEntry {
    pub key: u64,
    pub info: AccessoryInfo,
}

impl_from_simple!(common::events::ImuEvent => ImuEvent, timestamp, accel, gyro, euler_angles);
impl_from_simple!(common::events::ImpactEvent => ImpactEvent, timestamp);
impl_from_simple!(common::events::Pose => Pose, rotation, translation);
impl_from_simple!(Pose => common::events::Pose, rotation, translation);

impl From<common::accessory::AccessoryType> for AccessoryType {
    fn from(accessory_type: common::accessory::AccessoryType) -> Self {
        match accessory_type {
            common::accessory::AccessoryType::DryFireMag => Self::DryFireMag,
            common::accessory::AccessoryType::MantisX => Self::MantisX,
            common::accessory::AccessoryType::MarkerControlBoard => Self::MarkerControlBoard,
            common::accessory::AccessoryType::Unknown => Self::Unknown,
        }
    }
}

impl TryFrom<AccessoryAssignment> for common::accessory::AccessoryAssignment {
    type Error = crate::client::ClientError;

    fn try_from(assignment: AccessoryAssignment) -> Result<Self, Self::Error> {
        match assignment {
            AccessoryAssignment::Device { uuid } => match uuid.try_into() {
                Ok(uuid) => Ok(Self::Device(uuid)),
                Err(_wrong_length) => Err(Self::Error::InvalidArgument {
                    message: "device uuid must have 6 bytes".to_string(),
                }),
            },
            AccessoryAssignment::Screen { id } => Ok(Self::Screen(id.into())),
        }
    }
}

impl From<common::accessory::AccessoryInfo> for AccessoryInfo {
    fn from(info: common::accessory::AccessoryInfo) -> Self {
        Self {
            name: info.name,
            ty: info.ty.into(),
            assignment: info.assignment.map(std::num::NonZero::get),
            screen_id: info.screen_id.map(Into::into),
            radio: match info.radio {
                common::accessory::AccessoryRadio::System => None,
                common::accessory::AccessoryRadio::Native { id } => {
                    Some(AccessoryRadio::Native { id })
                }
                common::accessory::AccessoryRadio::Dongle { id } => {
                    Some(AccessoryRadio::Dongle { id })
                }
                common::accessory::AccessoryRadio::Unknown => Some(AccessoryRadio::Unknown),
            },
        }
    }
}

impl From<AccessoryType> for common::accessory::AccessoryType {
    fn from(accessory_type: AccessoryType) -> Self {
        match accessory_type {
            AccessoryType::DryFireMag => Self::DryFireMag,
            AccessoryType::MantisX => Self::MantisX,
            AccessoryType::MarkerControlBoard => Self::MarkerControlBoard,
            AccessoryType::Unknown => Self::Unknown,
        }
    }
}

impl TryFrom<AccessoryInfo> for common::accessory::AccessoryInfo {
    type Error = crate::client::ClientError;

    fn try_from(info: AccessoryInfo) -> Result<Self, Self::Error> {
        let mut result = Self::with_defaults(info.name, info.ty.into());
        result.assignment = info
            .assignment
            .map(|value| {
                std::num::NonZeroU64::new(value).ok_or_else(|| Self::Error::InvalidArgument {
                    message: "accessory assignment must be nonzero when present".to_string(),
                })
            })
            .transpose()?;
        result.screen_id = info.screen_id.map(Into::into);
        result.radio = match info.radio {
            None => common::accessory::AccessoryRadio::System,
            Some(AccessoryRadio::Native { id }) => common::accessory::AccessoryRadio::Native { id },
            Some(AccessoryRadio::Dongle { id }) => common::accessory::AccessoryRadio::Dongle { id },
            Some(AccessoryRadio::Unknown) => common::accessory::AccessoryRadio::Unknown,
        };
        if let common::accessory::AccessoryRadio::Native { id }
        | common::accessory::AccessoryRadio::Dongle { id } = &result.radio
            && id.trim().is_empty()
        {
            return Err(Self::Error::InvalidArgument {
                message: "accessory radio.id must not be blank".to_string(),
            });
        }
        Ok(result)
    }
}

impl From<common::ScreenInfo> for ScreenInfo {
    fn from(screen_info: common::ScreenInfo) -> Self {
        Self {
            id: screen_info.id.into(),
            tl: screen_info.bounds[0].into(),
            tr: screen_info.bounds[1].into(),
            bl: screen_info.bounds[2].into(),
            br: screen_info.bounds[3].into(),
        }
    }
}

impl From<common::events::TrackingEvent> for TrackingEvent {
    fn from(e: common::events::TrackingEvent) -> Self {
        Self {
            timestamp: e.timestamp,
            aimpoint: e.aimpoint.into(),
            pose: e.pose.into(),
            aim_pose: e.aim_pose.into(),
            distance: e.distance,
            screen_id: e.screen_id.into(),
        }
    }
}

impl TryFrom<TrackingEvent> for common::events::TrackingEvent {
    type Error = crate::client::ClientError;

    fn try_from(e: TrackingEvent) -> Result<Self, Self::Error> {
        let screen_id = e.screen_id.try_into();
        Ok(Self {
            timestamp: e.timestamp,
            aimpoint: e.aimpoint.into(),
            pose: e.pose.into(),
            aim_pose: e.aim_pose.into(),
            distance: e.distance,
            screen_id: screen_id.map_err(|_too_high| Self::Error::InvalidArgument {
                message: "tracking event screen_id must be at most 255".to_string(),
            })?,
        })
    }
}

impl From<common::device::Device> for Device {
    fn from(device: common::device::Device) -> Self {
        Self {
            uuid: device.uuid.into(),
            transport: device.transport,
            control: device.control,
            dfu: device.dfu,
            firmware_version: if device.firmware_version == [0, 0, 0] {
                None
            } else {
                Some(device.firmware_version.to_vec())
            },
            firmware_version_string: device
                .firmware_identity
                .known()
                .map(|version| version.to_string()),
            events_transport: device.events_transport,
            events_connected: device.events_connected,
            product_id: if device.product_id == 0 {
                None
            } else {
                Some(device.product_id)
            },
            name: device.name().to_string(),
            netcore_known: device.netcore_known,
            netcore_version: device
                .netcore_version
                .known()
                .map(|version| version.to_string()),
            bootloader_version: device
                .bootloader_version
                .known()
                .map(|version| version.to_string()),
            gate: device.gate,
        }
    }
}

pub(crate) fn uuid(bytes: Vec<u8>) -> Result<[u8; 6], crate::client::ClientError> {
    bytes
        .try_into()
        .map_err(|_length| crate::client::ClientError::InvalidArgument {
            message: "device UUID must contain exactly 6 bytes".to_string(),
        })
}

impl TryFrom<Device> for common::device::Device {
    type Error = crate::client::ClientError;

    fn try_from(device: Device) -> Result<Self, Self::Error> {
        let uuid = uuid(device.uuid)?;
        let firmware_version = device
            .firmware_version
            .map(|version| {
                version
                    .try_into()
                    .map_err(|_length| Self::Error::InvalidArgument {
                        message: "firmware version must contain exactly 3 components".to_string(),
                    })
            })
            .transpose()?
            .unwrap_or([0, 0, 0]);
        Ok(Self {
            uuid,
            transport: device.transport,
            control: device.control,
            dfu: device.dfu,
            firmware_version,
            firmware_identity: device
                .firmware_version_string
                .as_deref()
                .map(str::parse)
                .transpose()
                .map_err(|_parse_error| Self::Error::InvalidArgument {
                    message: "firmware version is not an Odyssey release".to_owned(),
                })?
                .unwrap_or_default(),
            events_transport: device.events_transport,
            events_connected: device.events_connected,
            product_id: device.product_id.unwrap_or(0),
            name: Self::name_bytes(&device.name),
            netcore_known: device.netcore_known,
            netcore_version: parse_version(device.netcore_version.as_deref())?,
            bootloader_version: parse_version(device.bootloader_version.as_deref())?,
            availability: common::device::DeviceAvailability::default(),
            gate: device.gate,
        })
    }
}

/// An absent version is unknown.
fn parse_version(
    text: Option<&str>,
) -> Result<common::firmware_version::FirmwareVersion, crate::client::ClientError> {
    text.map(str::parse)
        .transpose()
        .map_err(|_parse_error| crate::client::ClientError::InvalidArgument {
            message: "firmware version is not an Odyssey release".to_owned(),
        })
        .map(Option::unwrap_or_default)
}

impl From<common::events::Event> for Event {
    fn from(event: common::events::Event) -> Self {
        match event {
            common::events::Event::DeviceEvent(common::events::DeviceEvent(d, evt)) => {
                Self::DeviceEvent(DeviceEvent {
                    device: d.into(),
                    kind: match evt {
                        common::events::DeviceEventKind::ImuEvent(e) => {
                            DeviceEventKind::ImuEvent(e.into())
                        }
                        common::events::DeviceEventKind::TrackingEvent(e) => {
                            DeviceEventKind::TrackingEvent(e.into())
                        }
                        common::events::DeviceEventKind::ImpactEvent(e) => {
                            DeviceEventKind::ImpactEvent(e.into())
                        }
                        common::events::DeviceEventKind::ZeroResult(b) => {
                            DeviceEventKind::ZeroResult(b)
                        }
                        common::events::DeviceEventKind::SaveZeroResult(b) => {
                            DeviceEventKind::SaveZeroResult(b)
                        }
                        common::events::DeviceEventKind::StateChanged => {
                            DeviceEventKind::StateChanged
                        }
                        common::events::DeviceEventKind::PairingResult {
                            success,
                            paired_address,
                            paired_name,
                            error,
                        } => DeviceEventKind::PairingResult(PairingResult {
                            success,
                            paired_address: paired_address.to_vec(),
                            paired_name,
                            error,
                        }),
                        common::events::DeviceEventKind::BatteryEvent(e) => {
                            DeviceEventKind::BatteryEvent(BatteryEvent {
                                percent: e.percent,
                                charging: e.charging,
                            })
                        }
                    },
                })
            }
            common::events::Event::DonglePairingResult {
                dongle_id,
                success,
                paired_address,
                paired_name,
                error,
            } => Self::DonglePairingResult(DonglePairingResult {
                dongle_id,
                success,
                paired_address: paired_address.to_vec(),
                paired_name,
                error,
            }),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::ClientError;

    fn device() -> Device {
        Device {
            uuid: vec![1, 2, 3, 4, 5, 6],
            transport: common::device::Transport::Usb,
            control: false,
            dfu: common::device::DfuMode::None,
            firmware_version: Some(vec![1, 2, 3]),
            firmware_version_string: None,
            events_transport: common::device::EventsTransport::Wired,
            events_connected: false,
            product_id: None,
            name: String::new(),
            netcore_known: false,
            netcore_version: None,
            bootloader_version: None,
            gate: common::device::DeviceGate::None,
        }
    }

    #[test]
    fn preserves_device_state_in_both_directions() {
        let mut sdk_device = device();
        sdk_device.gate = common::device::DeviceGate::Unknown;
        sdk_device.control = true;
        sdk_device.dfu = common::device::DfuMode::Application;
        sdk_device.netcore_known = true;
        sdk_device.netcore_version = Some("0.1.1-dev+gabcdef012345".to_owned());
        sdk_device.bootloader_version = Some("0.2.1".to_owned());
        let common_device =
            common::device::Device::try_from(sdk_device.clone()).expect("valid device");
        assert_eq!(common_device.gate, sdk_device.gate);
        let round_trip = Device::from(common_device);
        assert_eq!(round_trip.gate, sdk_device.gate);
        assert_eq!(round_trip.control, sdk_device.control);
        assert_eq!(round_trip.dfu, sdk_device.dfu);
        assert_eq!(round_trip.netcore_version, sdk_device.netcore_version);
        assert_eq!(round_trip.bootloader_version, sdk_device.bootloader_version);
        assert_eq!(round_trip.netcore_known, sdk_device.netcore_known);
    }

    #[test]
    fn device_vector_lengths_are_validated_at_the_boundary() {
        for length in [0, 5, 7] {
            let mut device = device();
            device.uuid.resize(length, 0);
            assert!(matches!(
                common::device::Device::try_from(device),
                Err(ClientError::InvalidArgument { .. }),
            ));
        }
        for length in [0, 2, 4] {
            let mut device = device();
            device.firmware_version = Some(vec![0; length]);
            assert!(matches!(
                common::device::Device::try_from(device),
                Err(ClientError::InvalidArgument { .. }),
            ));
        }
        for unreadable in ["0.1", "v0.1.0"] {
            let mut device = device();
            device.netcore_version = Some(unreadable.to_owned());
            assert!(matches!(
                common::device::Device::try_from(device),
                Err(ClientError::InvalidArgument { .. }),
            ));
        }
        let converted = common::device::Device::try_from(device()).expect("valid device");
        assert_eq!(converted.uuid, [1, 2, 3, 4, 5, 6]);
        assert_eq!(converted.firmware_version, [1, 2, 3]);
    }

    #[test]
    fn zero_is_not_silently_converted_to_an_unassigned_accessory() {
        let result = common::accessory::AccessoryInfo::try_from(AccessoryInfo {
            name: "accessory".to_string(),
            ty: AccessoryType::DryFireMag,
            assignment: Some(0),
            screen_id: None,
            radio: None,
        });
        assert!(matches!(result, Err(ClientError::InvalidArgument { .. })));
    }

    #[test]
    fn unknown_accessory_values_survive_a_read_and_a_save() {
        // The hub checks the screen range, which a later Odyssey Desktop can extend.
        let reported = common::accessory::AccessoryInfo {
            radio: common::accessory::AccessoryRadio::Unknown,
            screen_id: Some(u8::MAX.into()),
            ..common::accessory::AccessoryInfo::with_defaults(
                "accessory",
                common::accessory::AccessoryType::Unknown,
            )
        };
        let read = AccessoryInfo::from(reported.clone());
        assert!(matches!(read.ty, AccessoryType::Unknown));
        assert_eq!(read.radio, Some(AccessoryRadio::Unknown));
        assert!(
            matches!(common::accessory::AccessoryInfo::try_from(read), Ok(saved) if saved == reported)
        );
    }

    #[test]
    fn tracking_events_reach_the_wire_without_loss() {
        let pose = |base: f32| Pose {
            rotation: nalgebra::Matrix3::from_fn(|row, column| base + (3 * row + column) as f32)
                .into(),
            translation: nalgebra::Vector3::new(base + 9.0, base + 10.0, base + 11.0).into(),
        };
        let event = TrackingEvent {
            timestamp: u32::MAX,
            aimpoint: nalgebra::Vector2::new(0.25, 0.75).into(),
            pose: pose(1.0),
            aim_pose: pose(20.0),
            distance: 2.5,
            screen_id: 7,
        };
        let wire = odyssey_hub_server_interface::device_event::TrackingEvent::from(
            common::events::TrackingEvent::try_from(event.clone()).expect("a known screen"),
        );
        assert_eq!(wire.timestamp, event.timestamp);
        assert_eq!(wire.screen_id, event.screen_id);
        assert_eq!(wire.distance.to_bits(), event.distance.to_bits());
        assert_eq!(
            nalgebra::Vector2::<f32>::from(wire.aimpoint.expect("aimpoint")),
            event.aimpoint.into()
        );
        for (sent, original) in [(wire.pose, event.pose), (wire.aim_pose, event.aim_pose)] {
            let sent = Pose::from(
                common::events::Pose::try_from(sent.expect("pose")).expect("complete pose"),
            );
            assert_eq!(format!("{sent:?}"), format!("{original:?}"));
        }
    }

    #[test]
    fn unknown_transports_survive_a_round_trip() {
        let mut sdk_device = device();
        sdk_device.transport = common::device::Transport::Unknown;
        sdk_device.events_transport = common::device::EventsTransport::Unknown;
        let round_trip = Device::from(
            common::device::Device::try_from(sdk_device.clone()).expect("valid device"),
        );
        assert_eq!(round_trip.transport, sdk_device.transport);
        assert_eq!(round_trip.events_transport, sdk_device.events_transport);
    }

    #[test]
    fn radio_ids_reject_empty_and_whitespace() {
        for id in ["", " \t"] {
            for radio in [
                AccessoryRadio::Native { id: id.to_string() },
                AccessoryRadio::Dongle { id: id.to_string() },
            ] {
                let result = common::accessory::AccessoryInfo::try_from(AccessoryInfo {
                    name: "markers".to_string(),
                    ty: AccessoryType::MarkerControlBoard,
                    assignment: None,
                    screen_id: Some(5),
                    radio: Some(radio),
                });
                assert!(
                    matches!(result, Err(ClientError::InvalidArgument { .. })),
                    "{id:?}"
                );
            }
        }
    }
}
