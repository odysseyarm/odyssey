//! What the list of trackers says about each one, and which ones it shows first.

use std::collections::HashMap;

use odyssey_hub_common::device::{Device, DeviceGate, DfuMode};
use odyssey_hub_server_interface::ExposureMode;

use crate::components::firmware_update::UpdateNote;
use crate::screen_groups::ScreenGroups;
use crate::views::device_label::{device_name_in, format_address, matches_search, transport_name};

/// A battery at or below this many percent needs charging soon.
const LOW_BATTERY: u8 = 15;

/// One line of the list.
pub(super) struct Entry {
    pub(super) uuid: [u8; 6],
    pub(super) name: String,
    pub(super) group: Option<u32>,
    pub(super) group_name: String,
    /// The tracker always uses its group, and stays when everyone else switches.
    pub(super) own_group: bool,
    /// Where the tracker takes its exposure from. `None` until the hub has said.
    pub(super) exposure: Option<ExposureMode>,
    /// Percent, and whether it is charging.
    pub(super) battery: Option<(u8, bool)>,
    pub(super) transport: &'static str,
    /// What someone has to look at. These entries come first.
    pub(super) problem: Option<String>,
    /// Worth knowing, but the tracker works.
    pub(super) note: Option<String>,
}

pub(super) const fn exposure_name(mode: ExposureMode) -> &'static str {
    match mode {
        ExposureMode::Group => "Same as group",
        ExposureMode::Fixed => "Only this tracker",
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
        let group = reply.and_then(|reply| reply.active_group);
        let battery = batteries.get(&device.uuid).copied();
        let has_screens = groups
            .groups()
            .iter()
            .any(|group| !group.screen_ids.is_empty());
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
                    .then_some("Couldn't read its group")
            })
            .or_else(|| {
                (has_screens && reply.is_some() && group.is_none())
                    .then_some("Not following a group")
            })
            .or_else(|| {
                battery
                    .is_some_and(|(percent, charging)| percent <= LOW_BATTERY && !charging)
                    .then_some("Low battery")
            });
        Self {
            uuid: device.uuid,
            name: device_name_in(device, devices),
            group,
            group_name: group
                .and_then(|id| groups.groups().iter().find(|group| group.id == id))
                .map_or_else(String::new, |group| group.name.clone()),
            own_group: group.is_some() && groups.own_group(device.uuid) == group,
            exposure: reply.map(|reply| {
                if reply.presets_supported {
                    ExposureMode::try_from(reply.exposure_mode).unwrap_or_default()
                } else {
                    groups
                        .exposure_override(device.uuid)
                        .unwrap_or(ExposureMode::Fixed)
                }
            }),
            battery,
            transport: transport_name(device.transport),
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
                &self.group_name,
                self.exposure.map_or("", exposure_name),
                self.transport,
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
    Group(u32),
}

impl Filter {
    pub(super) fn keeps(self, entry: &Entry) -> bool {
        match self {
            Self::All => true,
            Self::Problems => entry.problem.is_some(),
            Self::Group(id) => entry.group == Some(id),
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
            group: Some(group),
            group_name: format!("Bay {group}"),
            own_group: false,
            exposure: Some(if id == 3 {
                ExposureMode::Auto
            } else {
                ExposureMode::Group
            }),
            battery: None,
            transport: "USB",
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
        assert_eq!(names(Filter::Group(1), ""), ["Green", "Red"]);
    }

    #[test]
    fn a_search_looks_at_the_whole_line_and_the_address() {
        assert_eq!(names(Filter::All, "bay 2"), ["Blue"]);
        assert_eq!(names(Filter::All, "auto"), ["Green"]);
        assert_eq!(names(Filter::All, "BATTERY green"), ["Green"]);
        assert_eq!(names(Filter::All, "00:02"), ["Blue"]);
        assert_eq!(names(Filter::Group(1), "blue"), [""; 0]);
    }
}
