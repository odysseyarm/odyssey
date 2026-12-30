//! What the list of trackers says about each one, and which ones it shows first.

use std::collections::HashMap;

use odyssey_hub_common::config::{ExposureMode, ScreenGroupId};
use odyssey_hub_common::device::{Device, DeviceGate, DfuMode, Transport};

use crate::components::firmware_update::UpdateNote;
use crate::components::ui::LOW_BATTERY;
use crate::screen_groups::ScreenGroups;
use crate::views::device_label::{device_name_in, format_address, matches_search, transport_name};

/// One line of the list.
pub(super) struct Entry {
    pub(super) uuid: [u8; 6],
    pub(super) name: String,
    /// The screen groups it is on.
    pub(super) groups: Vec<ScreenGroupId>,
    /// The screens it uses.
    pub(super) place: String,
    /// Where the tracker takes its exposure from. `None` until the hub has said.
    pub(super) exposure: Option<ExposureMode>,
    /// Percent, and whether it is charging.
    pub(super) battery: Option<(u8, bool)>,
    pub(super) transport: Transport,
    /// What someone has to look at. These entries come first.
    pub(super) problem: Option<String>,
    /// Worth knowing, but the tracker works.
    pub(super) note: Option<String>,
}

pub(super) const fn exposure_name(mode: ExposureMode) -> &'static str {
    match mode {
        ExposureMode::Group => "Shared",
        ExposureMode::Fixed => "Custom",
        ExposureMode::Auto => "Auto",
    }
}

const fn gate_problem(gate: DeviceGate) -> Option<&'static str> {
    Some(match gate {
        DeviceGate::None => return None,
        DeviceGate::UpdateRequired => "Needs a firmware update",
        DeviceGate::DesktopUpdateRequired | DeviceGate::Unknown => "Needs a newer Odyssey app",
        DeviceGate::ConnectOverUsb => "Connect it by USB",
        DeviceGate::SchemaMismatch => "Doesn't match this Odyssey app",
        DeviceGate::NoUsbPermission => "Needs USB permission",
        DeviceGate::UsbInUse => "Used by another program",
        DeviceGate::DongleUpdateRequired => "Its dongle needs an update",
    })
}

impl Entry {
    pub(super) fn new(
        device: &Device,
        devices: &[Device],
        groups: &ScreenGroups,
        batteries: &HashMap<[u8; 6], (u8, bool)>,
        update: Option<UpdateNote>,
    ) -> Self {
        let reply = groups.view(device.uuid);
        let battery = batteries.get(&device.uuid).copied();
        let has_screens = groups
            .groups()
            .iter()
            .any(|group| !group.screens.is_empty());
        let (failed, note) = match update {
            Some(UpdateNote::Failed(text)) => (Some(text), None),
            Some(UpdateNote::Info(text)) => (None, Some(text)),
            None => (None, None),
        };
        let problem = failed
            .or_else(|| gate_problem(device.gate))
            .or_else(|| {
                (device.dfu == DfuMode::Bootloader && note.is_none()).then_some("In update mode")
            })
            .or_else(|| {
                groups
                    .view_failed(device.uuid)
                    .then_some("Couldn't read its screen")
            })
            .or_else(|| {
                (has_screens && reply.is_some_and(|reply| reply.uses.is_none()))
                    .then_some("Not aiming at any screen")
            })
            .or_else(|| {
                battery
                    .is_some_and(|(percent, charging)| percent <= LOW_BATTERY && !charging)
                    .then_some("Low battery")
            });
        Self {
            uuid: device.uuid,
            name: device_name_in(device, devices),
            groups: groups.groups_of(device.uuid),
            place: groups
                .place(device.uuid)
                .map_or_else(String::new, |place| place.name.clone()),
            exposure: reply.map(|reply| {
                if reply.presets_supported {
                    reply.exposure_mode
                } else {
                    groups
                        .exposure_override(device.uuid)
                        .unwrap_or(ExposureMode::Fixed)
                }
            }),
            battery,
            transport: device.transport,
            problem: problem.map(ToOwned::to_owned),
            note: note.map(ToOwned::to_owned),
        }
    }

    /// Whether every word of `search` is somewhere in the line or the address.
    fn matches(&self, search: &str) -> bool {
        matches_search(
            search,
            &[
                &self.name,
                &format_address(self.uuid),
                &self.place,
                self.exposure.map_or("", exposure_name),
                transport_name(self.transport),
                self.problem.as_deref().unwrap_or_default(),
                self.note.as_deref().unwrap_or_default(),
            ],
        )
    }
}

/// Which part of the list shows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Filter {
    #[default]
    All,
    Problems,
    Group(ScreenGroupId),
}

impl Filter {
    pub(super) fn keeps(self, entry: &Entry) -> bool {
        match self {
            Self::All => true,
            Self::Problems => entry.problem.is_some(),
            Self::Group(id) => entry.groups.contains(&id),
        }
    }
}

/// The entries to show: problems first, then by name, so a line stays where it was when a device
/// reconnects.
pub(super) fn shown(entries: Vec<Entry>, filter: Filter, search: &str) -> Vec<Entry> {
    let mut shown: Vec<Entry> = entries
        .into_iter()
        .filter(|entry| filter.keeps(entry) && entry.matches(search))
        .collect();
    shown.sort_by_cached_key(|entry| (entry.problem.is_none(), entry.name.to_lowercase()));
    shown
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(id: u8, name: &str, group: u32, problem: Option<&str>) -> Entry {
        Entry {
            uuid: [0, 0, 0, 0, 0, id],
            name: name.into(),
            groups: vec![group.into()],
            place: format!("Bay {group}"),
            exposure: Some(if id == 3 {
                ExposureMode::Auto
            } else {
                ExposureMode::Group
            }),
            battery: None,
            transport: Transport::Usb,
            problem: problem.map(Into::into),
            note: None,
        }
    }

    fn names(filter: Filter, search: &str) -> Vec<String> {
        let entries = vec![
            entry(1, "Red", 1, None),
            entry(2, "Blue", 2, None),
            entry(3, "Green", 1, Some("Low battery")),
        ];
        shown(entries, filter, search)
            .into_iter()
            .map(|entry| entry.name)
            .collect()
    }

    #[test]
    fn problems_come_first_and_then_names_in_order() {
        assert_eq!(names(Filter::All, ""), ["Green", "Blue", "Red"]);
        assert_eq!(names(Filter::Problems, ""), ["Green"]);
        assert_eq!(names(Filter::Group(1.into()), ""), ["Green", "Red"]);
    }

    #[test]
    fn a_search_looks_at_the_whole_line_and_the_address() {
        assert_eq!(names(Filter::All, "bay 2"), ["Blue"]);
        assert_eq!(names(Filter::All, "auto"), ["Green"]);
        assert_eq!(names(Filter::All, "BATTERY green"), ["Green"]);
        assert_eq!(names(Filter::All, "00:02"), ["Blue"]);
        assert_eq!(names(Filter::Group(1.into()), "blue"), [""; 0]);
    }
}
