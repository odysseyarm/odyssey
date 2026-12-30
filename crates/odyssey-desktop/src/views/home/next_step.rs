//! What Home asks for next. The page only shows it.

use odyssey_hub_common::device::{Availability, Device, DeviceGate, DfuMode};

/// How the chosen tracker is doing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum TrackerStatus {
    Ready,
    /// Listed by the hub, but its tracking events do not arrive.
    NoEvents,
    /// In its bootloader, or held back by a firmware or protocol gate.
    NeedsAttention,
    /// Plugged in, but the system doesn't let the hub open it.
    Refused,
    /// It connects through a dongle that needs an update.
    DongleOutdated,
    /// Selected, but the hub does not list it.
    Offline,
    /// The hub is unreachable, so its last device list may be stale.
    Unknown,
}

impl TrackerStatus {
    pub(super) fn of(device: Option<&Device>, hub_connected: bool) -> Self {
        if !hub_connected {
            return Self::Unknown;
        }
        let Some(device) = device else {
            return Self::Offline;
        };
        if matches!(
            device.gate,
            DeviceGate::NoUsbPermission | DeviceGate::UsbInUse
        ) {
            Self::Refused
        } else if device.gate == DeviceGate::DongleUpdateRequired {
            Self::DongleOutdated
        } else if device.gate != DeviceGate::None
            || device.dfu == DfuMode::Bootloader
            || device.availability.tracking == Availability::Unavailable
        {
            Self::NeedsAttention
        } else if device.events_connected {
            Self::Ready
        } else {
            Self::NoEvents
        }
    }

    pub(super) const fn label(self) -> &'static str {
        match self {
            Self::Ready => "Ready",
            Self::NoEvents => "No aim data",
            Self::NeedsAttention => "Needs update",
            Self::Refused => "Can't connect",
            Self::DongleOutdated => "Dongle needs update",
            Self::Offline => "Offline",
            Self::Unknown => "Status unknown",
        }
    }
}

/// What is known about the chosen display's calibration.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Calibration {
    Loading,
    /// It can't be read, or the display may be one that was calibrated before.
    NeedsAnswer,
    Missing,
    Done,
}

/// What the next step depends on.
#[derive(Clone, Copy, Debug)]
pub(super) struct Now {
    /// `None` until a display is chosen.
    pub(super) calibration: Option<Calibration>,
    /// `None` until a tracker is chosen.
    pub(super) tracker: Option<TrackerStatus>,
    pub(super) any_tracker: bool,
    /// The chosen tracker can't be zeroed with this version of Odyssey.
    pub(super) cannot_zero: bool,
    /// The chosen tracker aims at other screens.
    pub(super) elsewhere: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Step {
    /// The app is still finding out.
    Wait,
    ChooseDisplay,
    Calibrate,
    ConnectTracker,
    ChooseTracker,
    FixTracker(TrackerStatus),
    MoveTracker,
    /// To zero and to play. Zeroing is part of using a tracker, not of setting it up.
    Ready,
}

/// The screen comes first, because a tracker can't aim without one.
pub(super) fn next_step(now: Now) -> Step {
    match now.calibration {
        None | Some(Calibration::NeedsAnswer) => return Step::ChooseDisplay,
        Some(Calibration::Loading) => return Step::Wait,
        // Its camera is what a calibration is checked with.
        Some(Calibration::Missing) => {
            return match now.tracker {
                Some(TrackerStatus::NeedsAttention) => {
                    Step::FixTracker(TrackerStatus::NeedsAttention)
                }
                _ => Step::Calibrate,
            };
        }
        Some(Calibration::Done) => {}
    }
    match now.tracker {
        None if now.any_tracker => Step::ChooseTracker,
        None => Step::ConnectTracker,
        Some(TrackerStatus::Unknown) => Step::Wait,
        Some(TrackerStatus::Ready) if now.cannot_zero => {
            Step::FixTracker(TrackerStatus::NeedsAttention)
        }
        Some(TrackerStatus::Ready) if now.elsewhere => Step::MoveTracker,
        Some(TrackerStatus::Ready) => Step::Ready,
        Some(problem) => Step::FixTracker(problem),
    }
}

#[cfg(test)]
mod tests {
    use odyssey_hub_common::device::{DeviceAvailability, EventsTransport, Transport};
    use odyssey_hub_common::firmware_version::FirmwareVersion;

    use super::*;

    const SET_UP: Now = Now {
        calibration: Some(Calibration::Done),
        tracker: Some(TrackerStatus::Ready),
        any_tracker: true,
        cannot_zero: false,
        elsewhere: false,
    };

    #[test]
    fn a_new_setup_goes_through_every_step_in_order() {
        let mut now = Now {
            calibration: None,
            tracker: None,
            any_tracker: false,
            ..SET_UP
        };
        assert_eq!(next_step(now), Step::ChooseDisplay);
        now.calibration = Some(Calibration::Missing);
        assert_eq!(next_step(now), Step::Calibrate);
        now.calibration = Some(Calibration::Done);
        assert_eq!(next_step(now), Step::ConnectTracker);
        now.any_tracker = true;
        assert_eq!(next_step(now), Step::ChooseTracker);
        now.tracker = Some(TrackerStatus::Ready);
        assert_eq!(next_step(now), Step::Ready);
    }

    #[test]
    fn a_tracker_with_a_problem_or_on_another_screen_cannot_be_zeroed() {
        for problem in [
            TrackerStatus::NoEvents,
            TrackerStatus::NeedsAttention,
            TrackerStatus::Refused,
            TrackerStatus::Offline,
        ] {
            let now = Now {
                tracker: Some(problem),
                elsewhere: true,
                ..SET_UP
            };
            assert_eq!(next_step(now), Step::FixTracker(problem));
        }
        let elsewhere = Now {
            elsewhere: true,
            ..SET_UP
        };
        assert_eq!(next_step(elsewhere), Step::MoveTracker);
    }

    #[test]
    fn a_calibration_can_start_without_a_tracker_but_not_with_an_outdated_one() {
        let now = Now {
            calibration: Some(Calibration::Missing),
            ..SET_UP
        };
        for tracker in [
            None,
            Some(TrackerStatus::Offline),
            Some(TrackerStatus::Ready),
        ] {
            assert_eq!(next_step(Now { tracker, ..now }), Step::Calibrate);
        }
        let outdated = Now {
            tracker: Some(TrackerStatus::NeedsAttention),
            ..now
        };
        assert_eq!(
            next_step(outdated),
            Step::FixTracker(TrackerStatus::NeedsAttention)
        );
    }

    #[test]
    fn nothing_is_asked_before_the_app_knows() {
        let loading = Now {
            calibration: Some(Calibration::Loading),
            ..SET_UP
        };
        let starting = Now {
            tracker: Some(TrackerStatus::Unknown),
            ..SET_UP
        };
        assert_eq!(next_step(loading), Step::Wait);
        assert_eq!(next_step(starting), Step::Wait);
    }

    fn device(gate: DeviceGate, dfu: DfuMode, events_connected: bool) -> Device {
        Device {
            uuid: [0; 6],
            transport: Transport::Usb,
            control: true,
            dfu,
            availability: DeviceAvailability::default(),
            gate,
            firmware_identity: FirmwareVersion::default(),
            firmware_version: [0; 3],
            events_transport: EventsTransport::Wired,
            events_connected,
            product_id: 0x5210,
            name: Device::name_bytes(""),
            netcore_version: FirmwareVersion::default(),
            netcore_known: false,
            bootloader_version: FirmwareVersion::default(),
        }
    }

    #[test]
    fn tracker_status_separates_offline_unknown_and_degraded() {
        let ready = device(DeviceGate::None, DfuMode::Application, true);
        let silent = device(DeviceGate::None, DfuMode::Application, false);
        let gated = device(DeviceGate::UpdateRequired, DfuMode::Application, true);
        let bootloader = device(DeviceGate::None, DfuMode::Bootloader, true);
        let forbidden = device(DeviceGate::NoUsbPermission, DfuMode::None, false);
        let in_use = device(DeviceGate::UsbInUse, DfuMode::None, false);
        let behind_old_dongle = device(DeviceGate::DongleUpdateRequired, DfuMode::None, false);
        let mut unsupported = ready.clone();
        unsupported.availability.tracking = Availability::Unavailable;
        for (device, hub_connected, want) in [
            (Some(&ready), true, TrackerStatus::Ready),
            (Some(&silent), true, TrackerStatus::NoEvents),
            (Some(&gated), true, TrackerStatus::NeedsAttention),
            (Some(&unsupported), true, TrackerStatus::NeedsAttention),
            (Some(&bootloader), true, TrackerStatus::NeedsAttention),
            (Some(&forbidden), true, TrackerStatus::Refused),
            (Some(&in_use), true, TrackerStatus::Refused),
            (
                Some(&behind_old_dongle),
                true,
                TrackerStatus::DongleOutdated,
            ),
            (None, true, TrackerStatus::Offline),
            (Some(&ready), false, TrackerStatus::Unknown),
            (None, false, TrackerStatus::Unknown),
        ] {
            assert_eq!(
                TrackerStatus::of(device, hub_connected),
                want,
                "{device:?} hub_connected={hub_connected}"
            );
        }
    }
}
