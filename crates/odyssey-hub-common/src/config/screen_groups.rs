//! Named screen groups, and which group the trackers use.
//!
//! A group is a name, one marker power, the screens in it, and the exposure and gain they need.
//! Every tracker uses the same group, unless one was given its own. A screen can be in several
//! groups, such as one for a bright room and one for a dark one.

use odyssey_common::MarkerPower;

use super::{ExposureMode, ScreenExposurePreset};

/// The longest group name, in characters.
pub const SCREEN_GROUP_NAME_MAX: usize = 40;

/// Ids of the groups Odyssey makes by itself, one per marker power.
const LOW_POWER_GROUP: u32 = 1;
const HIGH_POWER_GROUP: u32 = 2;
/// The first id a group the user adds can get.
const FIRST_ADDED_GROUP: u32 = 3;

/// A calibrated screen, as far as grouping cares.
pub type ScreenPower = (u8, MarkerPower);

/// Why a change to the groups was refused. The text is shown to the user.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum ScreenGroupError {
    #[error("Enter a name for the group.")]
    NameEmpty,
    #[error("Enter a name with up to {SCREEN_GROUP_NAME_MAX} characters.")]
    NameTooLong,
    #[error("Another group has this name. Enter a different name.")]
    NameTaken,
    #[error("Every screen in a group must use the group's marker power.")]
    WrongMarkers,
    #[error("This group no longer exists.")]
    NotFound,
    #[error("This screen has no calibration any more.")]
    NotCalibrated,
    #[error("Odyssey needs at least one group. Add another group before you remove this one.")]
    LastGroup,
    #[error("Add a calibrated screen to this group first.")]
    NoScreen,
}

/// Screens that are played on together. All of them use the same marker power.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ScreenGroup {
    pub id: u32,
    pub name: String,
    pub marker_power: MarkerPower,
    pub screens: Vec<u8>,
    /// The exposure and gain of every tracker that takes them from its group.
    #[serde(default)]
    pub exposure: Option<ScreenExposurePreset>,
}

/// The group [`ScreenGroups::place_screen`] puts a screen in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScreenPlace<'a> {
    Group(u32),
    /// A new group with this name and the screen's marker power.
    New(&'a str),
}

/// What one tracker does differently from the others.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct TrackerGroups {
    pub uuid: [u8; 6],
    /// The group this tracker always uses. `None` uses the same as everyone.
    #[serde(default)]
    pub active: Option<u32>,
    #[serde(default)]
    pub exposure: ExposureMode,
    /// The tracker's own exposure and gain. The tracker holds only one pair at a time, so they are
    /// kept here while a group's replace them.
    #[serde(default)]
    pub own: Option<ScreenExposurePreset>,
    /// The group's exposure and gain that replaced `own`. A tracker that stayed on still has them.
    #[serde(default)]
    pub replaced_by: Option<ScreenExposurePreset>,
    /// Files from when each tracker chose its group and saved an exposure for it have this.
    /// Reading one moves it to the groups.
    #[serde(default, rename = "presets", skip_serializing)]
    old_presets: Option<Vec<GroupPreset>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Deserialize)]
struct GroupPreset {
    group: u32,
    preset: ScreenExposurePreset,
}

/// A group that was removed and what used it, to put it back.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RemovedGroup {
    /// Where it was in the list.
    index: usize,
    group: ScreenGroup,
    /// Whether it was the group every tracker used.
    was_active: bool,
    /// The trackers that always used it.
    followers: Vec<[u8; 6]>,
}

impl RemovedGroup {
    pub const fn id(&self) -> u32 {
        self.group.id
    }
}

impl TrackerGroups {
    pub fn new(uuid: [u8; 6]) -> Self {
        Self {
            uuid,
            active: None,
            exposure: ExposureMode::default(),
            own: None,
            replaced_by: None,
            old_presets: None,
        }
    }

    /// Takes in what the tracker reports before a group's exposure is applied. A tracker that
    /// stayed on still reports the group's from last time, which says nothing about its own.
    pub fn note_own(&mut self, reported: ScreenExposurePreset) {
        if self.own.is_none() || self.replaced_by != Some(reported) {
            self.own = Some(reported);
        }
    }
}

/// Every group, the one in use, and the trackers that differ.
///
/// The saved list doesn't have to mention a screen that was calibrated later. [`Self::resolved`]
/// puts it in the first group with its marker power, or in a new group when there is none, so a
/// newly calibrated screen is tracked without a visit to the groups.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct ScreenGroups {
    groups: Vec<ScreenGroup>,
    /// The group in use. `None` uses the first group that has a screen.
    active: Option<u32>,
    /// Calibrated screens the user left out of every group. They stay out.
    ungrouped: Vec<u8>,
    /// The next id to give out. Ids aren't reused, so a tracker can't mistake a new group for a
    /// removed one.
    next_id: u32,
    trackers: Vec<TrackerGroups>,
}

impl ScreenGroups {
    /// The groups as they apply to the calibrated `screens`, without screens that have no
    /// calibration.
    pub fn resolved(&self, screens: &[ScreenPower]) -> Vec<ScreenGroup> {
        let mut groups = self.settled(screens);
        for group in &mut groups {
            group.screens.retain(|id| is_calibrated(screens, *id));
        }
        groups
    }

    /// The groups after each screen has found its place. A member that has no calibration right
    /// now keeps its place, because its file may only be unreadable.
    fn settled(&self, screens: &[ScreenPower]) -> Vec<ScreenGroup> {
        let mut groups = self.groups.clone();
        for group in &mut groups {
            // A screen calibrated again with other markers no longer fits.
            group.screens.retain(|id| {
                screens
                    .iter()
                    .all(|(screen, power)| screen != id || *power == group.marker_power)
            });
        }
        for power in [MarkerPower::Low, MarkerPower::High] {
            let loose: Vec<u8> = screens
                .iter()
                .filter(|(id, screen_power)| {
                    *screen_power == power
                        && !self.ungrouped.contains(id)
                        && !groups.iter().any(|group| group.screens.contains(id))
                })
                .map(|(id, _)| *id)
                .collect();
            if loose.is_empty() {
                continue;
            }
            if let Some(group) = groups.iter_mut().find(|group| group.marker_power == power) {
                group.screens.extend(loose);
                group.screens.sort_unstable();
            } else {
                let (id, name) = match power {
                    MarkerPower::Low => (LOW_POWER_GROUP, "Low power"),
                    MarkerPower::High => (HIGH_POWER_GROUP, "High power"),
                };
                let name = free_name(name, &groups);
                groups.push(ScreenGroup {
                    id,
                    name,
                    marker_power: power,
                    screens: loose,
                    exposure: None,
                });
            }
        }
        groups
    }

    /// Adds a group when `id` is `None`, and otherwise renames that group and replaces its
    /// screens. An existing group keeps its marker power. Returns the group's id.
    ///
    /// # Errors
    ///
    /// Returns an error, and changes nothing, if the name is empty, too long or taken, a screen
    /// has no calibration with the group's marker power, or the group doesn't exist.
    pub fn save_group(
        &mut self,
        id: Option<u32>,
        name: &str,
        marker_power: MarkerPower,
        chosen: &[u8],
        screens: &[ScreenPower],
    ) -> Result<u32, ScreenGroupError> {
        let mut groups = self.settled(screens);
        let others = groups.iter().filter(|group| Some(group.id) != id);
        let name = check_group_name(name, others.map(|group| group.name.as_str()))?;
        let marker_power = match id {
            None => marker_power,
            Some(id) => {
                groups
                    .iter()
                    .find(|group| group.id == id)
                    .ok_or(ScreenGroupError::NotFound)?
                    .marker_power
            }
        };
        if !chosen
            .iter()
            .all(|id| screens.contains(&(*id, marker_power)))
        {
            return Err(ScreenGroupError::WrongMarkers);
        }
        let mut members = chosen.to_vec();
        let id = if let Some(group) = groups.iter_mut().find(|group| Some(group.id) == id) {
            members.extend(
                group
                    .screens
                    .iter()
                    .filter(|id| !is_calibrated(screens, **id)),
            );
            name.clone_into(&mut group.name);
            group.screens = sorted(members);
            group.id
        } else {
            self.push_group(&mut groups, name, marker_power, sorted(members))
        };
        self.replace_groups(groups, screens);
        Ok(id)
    }

    /// Takes a calibrated screen out of `from` and puts it in `to`. Its places in other groups stay.
    /// With no `from`, a screen nobody has placed yet goes only to `to`, not also to the group it
    /// would have joined by itself. Returns the group it is in now.
    ///
    /// # Errors
    ///
    /// Returns an error, and changes nothing, if the screen has no calibration, `to` doesn't exist or
    /// has another marker power, or the new group's name is empty, too long or taken.
    pub fn place_screen(
        &mut self,
        screen: u8,
        from: Option<u32>,
        to: Option<ScreenPlace<'_>>,
        screens: &[ScreenPower],
    ) -> Result<Option<u32>, ScreenGroupError> {
        let power = screens
            .iter()
            .find(|(id, _)| *id == screen)
            .ok_or(ScreenGroupError::NotCalibrated)?
            .1;
        let mut next = self.clone();
        if from.is_none() {
            next.ungrouped.push(screen);
        }
        let mut groups = next.settled(screens);
        if let Some(group) = groups.iter_mut().find(|group| Some(group.id) == from) {
            group.screens.retain(|id| *id != screen);
        }
        let placed = match to {
            None => None,
            Some(ScreenPlace::New(name)) => {
                let name = check_group_name(name, groups.iter().map(|group| group.name.as_str()))?;
                Some(next.push_group(&mut groups, name, power, vec![screen]))
            }
            Some(ScreenPlace::Group(id)) => {
                let group = groups
                    .iter_mut()
                    .find(|group| group.id == id)
                    .ok_or(ScreenGroupError::NotFound)?;
                if group.marker_power != power {
                    return Err(ScreenGroupError::WrongMarkers);
                }
                group.screens.push(screen);
                group.screens = sorted(std::mem::take(&mut group.screens));
                Some(id)
            }
        };
        next.replace_groups(groups, screens);
        *self = next;
        Ok(placed)
    }

    /// Adds a group with an id no group has had, and returns the id.
    fn push_group(
        &mut self,
        groups: &mut Vec<ScreenGroup>,
        name: &str,
        marker_power: MarkerPower,
        screens: Vec<u8>,
    ) -> u32 {
        let id = self.next_id.max(FIRST_ADDED_GROUP);
        self.next_id = id + 1;
        groups.push(ScreenGroup {
            id,
            name: name.to_owned(),
            marker_power,
            screens,
            exposure: None,
        });
        id
    }

    /// Removes a group. Its screens keep their calibration. One that was in no other group is then
    /// in none. Returns what to give [`Self::put_back_group`] to undo it.
    ///
    /// # Errors
    ///
    /// Returns an error, and changes nothing, if the group doesn't exist or is the only one.
    pub fn remove_group(
        &mut self,
        id: u32,
        screens: &[ScreenPower],
    ) -> Result<RemovedGroup, ScreenGroupError> {
        let mut groups = self.settled(screens);
        let index = groups
            .iter()
            .position(|group| group.id == id)
            .ok_or(ScreenGroupError::NotFound)?;
        if groups.len() == 1 {
            return Err(ScreenGroupError::LastGroup);
        }
        let removed = RemovedGroup {
            index,
            group: groups.remove(index),
            was_active: self.active.take_if(|active| *active == id).is_some(),
            followers: self
                .trackers
                .iter_mut()
                .filter_map(|tracker| {
                    tracker.active.take_if(|active| *active == id)?;
                    Some(tracker.uuid)
                })
                .collect(),
        };
        self.replace_groups(groups, screens);
        Ok(removed)
    }

    /// Undoes [`Self::remove_group`]. A group chosen since stays chosen.
    ///
    /// # Errors
    ///
    /// Returns an error, and changes nothing, if another group has taken the name.
    pub fn put_back_group(
        &mut self,
        removed: &RemovedGroup,
        screens: &[ScreenPower],
    ) -> Result<(), ScreenGroupError> {
        let id = removed.id();
        let mut groups = self.settled(screens);
        if groups
            .iter()
            .any(|group| group.id == id || same_name(&group.name, &removed.group.name))
        {
            return Err(ScreenGroupError::NameTaken);
        }
        groups.insert(removed.index.min(groups.len()), removed.group.clone());
        if removed.was_active {
            self.active.get_or_insert(id);
        }
        for tracker in &mut self.trackers {
            if removed.followers.contains(&tracker.uuid) {
                tracker.active.get_or_insert(id);
            }
        }
        self.replace_groups(groups, screens);
        Ok(())
    }

    /// Makes `id` the group of every tracker that wasn't given its own.
    ///
    /// # Errors
    ///
    /// Returns an error, and changes nothing, if the group doesn't exist or has no screen.
    pub fn use_group(&mut self, id: u32, screens: &[ScreenPower]) -> Result<(), ScreenGroupError> {
        self.check_usable(id, screens)?;
        self.active = Some(id);
        Ok(())
    }

    /// Has one tracker always use `group`, or the same as everyone with `None`.
    ///
    /// # Errors
    ///
    /// Returns an error, and changes nothing, if the group doesn't exist or has no screen.
    pub fn assign(
        &mut self,
        uuid: [u8; 6],
        group: Option<u32>,
        screens: &[ScreenPower],
    ) -> Result<(), ScreenGroupError> {
        if let Some(id) = group {
            self.check_usable(id, screens)?;
        }
        let mut tracker = self
            .tracker(uuid)
            .cloned()
            .unwrap_or_else(|| TrackerGroups::new(uuid));
        tracker.active = group;
        self.set_tracker(tracker);
        Ok(())
    }

    fn check_usable(&self, id: u32, screens: &[ScreenPower]) -> Result<(), ScreenGroupError> {
        let groups = self.resolved(screens);
        let group = groups
            .iter()
            .find(|group| group.id == id)
            .ok_or(ScreenGroupError::NotFound)?;
        if group.screens.is_empty() {
            return Err(ScreenGroupError::NoScreen);
        }
        Ok(())
    }

    /// The group chosen for every tracker without its own. It can be gone or without a screen.
    pub const fn active(&self) -> Option<u32> {
        self.active
    }

    /// The group chosen for a tracker. It can be gone or without a screen.
    pub fn chosen(&self, uuid: [u8; 6]) -> Option<u32> {
        self.tracker(uuid)
            .and_then(|tracker| tracker.active)
            .or(self.active)
    }

    /// Sets the exposure and gain of every tracker that takes them from this group.
    ///
    /// # Errors
    ///
    /// Returns an error, and changes nothing, if the group doesn't exist.
    pub fn set_exposure(
        &mut self,
        id: u32,
        exposure: ScreenExposurePreset,
        screens: &[ScreenPower],
    ) -> Result<(), ScreenGroupError> {
        let mut groups = self.settled(screens);
        groups
            .iter_mut()
            .find(|group| group.id == id)
            .ok_or(ScreenGroupError::NotFound)?
            .exposure = Some(exposure);
        self.replace_groups(groups, screens);
        Ok(())
    }

    /// The trackers that always use a group of their own.
    pub fn assigned(&self) -> impl Iterator<Item = ([u8; 6], u32)> + '_ {
        self.trackers
            .iter()
            .filter_map(|tracker| Some((tracker.uuid, tracker.active?)))
    }

    /// The trackers that don't take their exposure from their group.
    pub fn exposure_overrides(&self) -> impl Iterator<Item = ([u8; 6], ExposureMode)> + '_ {
        self.trackers
            .iter()
            .filter(|tracker| tracker.exposure != ExposureMode::Group)
            .map(|tracker| (tracker.uuid, tracker.exposure))
    }

    fn replace_groups(&mut self, groups: Vec<ScreenGroup>, screens: &[ScreenPower]) {
        self.ungrouped = screens
            .iter()
            .map(|(id, _)| *id)
            .filter(|id| !groups.iter().any(|group| group.screens.contains(id)))
            .collect();
        self.groups = groups;
    }

    pub fn tracker(&self, uuid: [u8; 6]) -> Option<&TrackerGroups> {
        self.trackers.iter().find(|tracker| tracker.uuid == uuid)
    }

    pub fn set_tracker(&mut self, tracker: TrackerGroups) {
        self.trackers.retain(|saved| saved.uuid != tracker.uuid);
        self.trackers.push(tracker);
    }

    pub fn retain_trackers(&mut self, keep: impl Fn([u8; 6]) -> bool) {
        self.trackers.retain(|tracker| keep(tracker.uuid));
    }

    /// Takes over the choices saved when each tracker chose its own group and exposure. The group
    /// most trackers used becomes everyone's, and the others keep theirs. A group without an
    /// exposure gets the one a tracker saved for it. A tracker that used another one keeps it as
    /// its own.
    pub(super) fn adopt_tracker_choices(&mut self) {
        let old: Vec<usize> = (0..self.trackers.len())
            .filter(|index| self.trackers[*index].old_presets.is_some())
            .collect();
        if old.is_empty() {
            return;
        }
        if self.active.is_none() {
            let users = |group: &u32| {
                self.trackers
                    .iter()
                    .filter(|tracker| tracker.active == Some(*group))
                    .count()
            };
            self.active = self
                .trackers
                .iter()
                .filter_map(|tracker| tracker.active)
                .max_by_key(users);
        }
        let mut saved: Vec<(usize, bool, GroupPreset)> = Vec::new();
        for index in old {
            let tracker = &mut self.trackers[index];
            let used = tracker.active.or(self.active);
            tracker.active = tracker.active.filter(|group| Some(*group) != self.active);
            for preset in tracker.old_presets.take().unwrap_or_default() {
                saved.push((index, Some(preset.group) == used, preset));
            }
        }
        // What a tracker uses right now matters more than what it had for another group.
        saved.sort_by_key(|(_, used, _)| !used);
        for (index, used, GroupPreset { group, preset }) in saved {
            let Some(shared) = self.old_group(group) else {
                continue;
            };
            let exposure = *shared.exposure.get_or_insert(preset);
            let tracker = &mut self.trackers[index];
            if used && exposure != preset && tracker.exposure == ExposureMode::Group {
                tracker.exposure = ExposureMode::Fixed;
                tracker.own = Some(preset);
                tracker.replaced_by = None;
            }
        }
    }

    /// A saved group. The ones Odyssey makes by itself are only saved after the first change.
    fn old_group(&mut self, id: u32) -> Option<&mut ScreenGroup> {
        let made = match id {
            LOW_POWER_GROUP => Some((MarkerPower::Low, "Low power")),
            HIGH_POWER_GROUP => Some((MarkerPower::High, "High power")),
            _ => None,
        };
        if let Some((marker_power, name)) = made
            && self.groups.iter().all(|group| group.id != id)
        {
            self.groups.push(ScreenGroup {
                id,
                name: free_name(name, &self.groups),
                marker_power,
                screens: Vec::new(),
                exposure: None,
            });
        }
        self.groups.iter_mut().find(|group| group.id == id)
    }

    /// Takes over the choices saved when there was one fixed group per marker power.
    pub(super) fn adopt(&mut self, saved: Vec<PowerGroups>) {
        for old in saved {
            if self.tracker(old.uuid).is_some() {
                continue;
            }
            let id = |power| match power {
                MarkerPower::Low => LOW_POWER_GROUP,
                MarkerPower::High => HIGH_POWER_GROUP,
            };
            let presets = [(MarkerPower::Low, old.low), (MarkerPower::High, old.high)];
            self.set_tracker(TrackerGroups {
                active: Some(id(old.active)),
                exposure: old.exposure,
                old_presets: Some(
                    presets
                        .into_iter()
                        .filter_map(|(power, preset)| {
                            Some(GroupPreset {
                                group: id(power),
                                preset: preset?,
                            })
                        })
                        .collect(),
                ),
                ..TrackerGroups::new(old.uuid)
            });
        }
    }
}

/// A tracker's choice from before groups had names: one group for each marker power.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(super) struct PowerGroups {
    uuid: [u8; 6],
    active: MarkerPower,
    low: Option<ScreenExposurePreset>,
    high: Option<ScreenExposurePreset>,
    #[serde(default)]
    exposure: ExposureMode,
}

fn is_calibrated(screens: &[ScreenPower], id: u8) -> bool {
    screens.iter().any(|(screen, _)| *screen == id)
}

fn sorted(mut ids: Vec<u8>) -> Vec<u8> {
    ids.sort_unstable();
    ids.dedup();
    ids
}

fn same_name(a: &str, b: &str) -> bool {
    a.to_lowercase() == b.to_lowercase()
}

/// `name` without the spaces around it, if a group can have it beside groups called `others`.
///
/// # Errors
///
/// Returns an error if the name is empty, too long, or one of `others` in any case.
pub fn check_group_name<'a, 'b>(
    name: &'a str,
    mut others: impl Iterator<Item = &'b str>,
) -> Result<&'a str, ScreenGroupError> {
    let name = name.trim();
    if name.is_empty() {
        return Err(ScreenGroupError::NameEmpty);
    }
    if name.chars().count() > SCREEN_GROUP_NAME_MAX {
        return Err(ScreenGroupError::NameTooLong);
    }
    if others.any(|other| same_name(other, name)) {
        return Err(ScreenGroupError::NameTaken);
    }
    Ok(name)
}

/// `name`, or `name 2` and so on when a group already has it.
fn free_name(name: &str, groups: &[ScreenGroup]) -> String {
    let taken = |name: &str| groups.iter().any(|group| same_name(&group.name, name));
    if !taken(name) {
        return name.to_owned();
    }
    let mut number = 2;
    loop {
        let candidate = format!("{name} {number}");
        if !taken(&candidate) {
            return candidate;
        }
        number += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LOW: MarkerPower = MarkerPower::Low;
    const HIGH: MarkerPower = MarkerPower::High;
    const UUID: [u8; 6] = [7; 6];
    const PRESET: ScreenExposurePreset = ScreenExposurePreset {
        exposure_us: 200,
        gain: 4,
    };

    fn members(groups: &[ScreenGroup]) -> Vec<(u32, &str, &[u8])> {
        groups
            .iter()
            .map(|group| (group.id, group.name.as_str(), group.screens.as_slice()))
            .collect()
    }

    #[test]
    fn screens_nobody_grouped_share_one_group_per_marker_power() {
        let groups = ScreenGroups::default();
        assert_eq!(groups.resolved(&[]), []);
        assert_eq!(
            members(&groups.resolved(&[(0, HIGH), (1, LOW), (2, HIGH)])),
            [(1, "Low power", &[1][..]), (2, "High power", &[0, 2][..])]
        );
    }

    #[test]
    fn one_group_and_one_exposure_are_everyones_unless_a_tracker_has_its_own() {
        let screens = [(0, LOW), (1, HIGH)];
        let mut groups = ScreenGroups::default();
        groups.use_group(2, &screens).unwrap();
        groups.assign(UUID, Some(1), &screens).unwrap();
        assert_eq!(
            (groups.chosen([1; 6]), groups.chosen(UUID)),
            (Some(2), Some(1))
        );
        groups.assign(UUID, None, &screens).unwrap();
        assert_eq!(groups.chosen(UUID), Some(2));

        groups.set_exposure(1, PRESET, &screens).unwrap();
        groups
            .save_group(Some(1), "Hall", LOW, &[], &screens)
            .unwrap();
        assert_eq!(groups.resolved(&screens)[0].exposure, Some(PRESET));

        let before = groups.clone();
        assert_eq!(
            groups.use_group(1, &screens),
            Err(ScreenGroupError::NoScreen)
        );
        assert_eq!(
            groups.assign(UUID, Some(9), &screens),
            Err(ScreenGroupError::NotFound)
        );
        assert_eq!(
            groups.set_exposure(9, PRESET, &screens),
            Err(ScreenGroupError::NotFound)
        );
        assert_eq!(groups, before, "a refused change does nothing");
    }

    #[test]
    fn two_groups_can_use_the_same_markers_and_the_same_screen() {
        let screens = [(0, LOW), (1, LOW)];
        let mut groups = ScreenGroups::default();
        let bright = groups
            .save_group(None, " Bright room ", LOW, &[1, 1], &screens)
            .unwrap();
        assert_eq!(
            members(&groups.resolved(&screens)),
            [
                (1, "Low power", &[0, 1][..]),
                (bright, "Bright room", &[1][..])
            ]
        );
    }

    #[test]
    fn a_new_calibration_joins_the_first_group_with_its_markers() {
        let mut groups = ScreenGroups::default();
        let first = groups.save_group(None, "Bay 1", LOW, &[], &[]).unwrap();
        groups.save_group(None, "Bay 2", LOW, &[], &[]).unwrap();
        let resolved = groups.resolved(&[(3, LOW)]);
        assert_eq!(members(&resolved)[0], (first, "Bay 1", &[3][..]));
        assert_eq!(resolved[1].screens, [0_u8; 0]);
    }

    #[test]
    fn a_screen_goes_where_it_is_put_and_keeps_its_other_places() {
        let screens = [(0, LOW), (1, LOW), (2, HIGH)];
        let mut groups = ScreenGroups::default();
        let one = groups
            .save_group(None, "Bay 1", LOW, &[0], &screens[..1])
            .unwrap();
        let two = groups
            .save_group(None, "Bay 2", LOW, &[0], &screens[..1])
            .unwrap();
        groups.remove_group(1, &screens[..1]).unwrap();
        let members = |groups: &ScreenGroups, id: u32| {
            let resolved = groups.resolved(&screens);
            let group = resolved.iter().find(|group| group.id == id);
            group.map(|group| group.screens.clone()).unwrap()
        };

        // A new screen goes to the group someone picked, not also to the first one that fits.
        assert_eq!(members(&groups, one), [0, 1]);
        assert_eq!(
            groups.place_screen(1, None, Some(ScreenPlace::Group(two)), &screens),
            Ok(Some(two))
        );
        assert_eq!(
            (members(&groups, one), members(&groups, two)),
            (vec![0], vec![0, 1])
        );

        // Moving it and moving it back leaves everything as it was.
        let before = groups.clone();
        let three = groups
            .place_screen(1, Some(two), Some(ScreenPlace::New(" Bay 3 ")), &screens)
            .unwrap()
            .unwrap();
        assert_eq!(
            (members(&groups, two), members(&groups, three)),
            (vec![0], vec![1])
        );
        groups
            .place_screen(1, Some(three), Some(ScreenPlace::Group(two)), &screens)
            .unwrap();
        assert_eq!(members(&groups, two), members(&before, two));

        // Out of its only group, it stays out.
        assert_eq!(groups.place_screen(1, Some(two), None, &screens), Ok(None));
        assert_eq!(
            (members(&groups, one), members(&groups, two)),
            (vec![0], vec![0])
        );

        let before = groups.clone();
        for (screen, to, want) in [
            (9, ScreenPlace::Group(one), ScreenGroupError::NotCalibrated),
            (2, ScreenPlace::Group(one), ScreenGroupError::WrongMarkers),
            (0, ScreenPlace::Group(99), ScreenGroupError::NotFound),
            (0, ScreenPlace::New("bay 2"), ScreenGroupError::NameTaken),
        ] {
            assert_eq!(
                groups.place_screen(screen, Some(one), Some(to), &screens),
                Err(want)
            );
        }
        assert_eq!(groups, before, "a refused change does nothing");
    }

    #[test]
    fn a_screen_calibrated_with_other_markers_changes_group() {
        let mut groups = ScreenGroups::default();
        let bay = groups
            .save_group(None, "Bay", LOW, &[0], &[(0, LOW)])
            .unwrap();
        groups.remove_group(1, &[(0, LOW)]).unwrap();
        assert_eq!(
            members(&groups.resolved(&[(0, HIGH)])),
            [(bay, "Bay", &[][..]), (2, "High power", &[0][..])]
        );
    }

    #[test]
    fn an_unreadable_calibration_keeps_its_place_through_an_edit() {
        let mut groups = ScreenGroups::default();
        let both = [(0, LOW), (1, LOW)];
        let bay = groups.save_group(None, "Bay", LOW, &[0, 1], &both).unwrap();
        groups.remove_group(1, &both).unwrap();
        groups
            .save_group(Some(bay), "Bay A", LOW, &[0], &[(0, LOW)])
            .unwrap();
        assert_eq!(groups.resolved(&[(0, LOW)])[0].screens, [0]);
        assert_eq!(groups.resolved(&both)[0].screens, [0, 1]);
    }

    #[test]
    fn a_refused_edit_changes_nothing() {
        let screens = [(0, LOW), (1, HIGH)];
        let mut groups = ScreenGroups::default();
        let bay = groups.save_group(None, "Bay", LOW, &[0], &screens).unwrap();
        let before = groups.clone();
        for (id, name, chosen, want) in [
            (None, "  ", &[][..], ScreenGroupError::NameEmpty),
            (None, &*"x".repeat(41), &[], ScreenGroupError::NameTooLong),
            (None, "bay", &[], ScreenGroupError::NameTaken),
            (None, "LOW POWER", &[], ScreenGroupError::NameTaken),
            (None, "Mixed", &[0, 1], ScreenGroupError::WrongMarkers),
            (None, "Empty slot", &[5], ScreenGroupError::WrongMarkers),
            (Some(bay), "Bay", &[1], ScreenGroupError::WrongMarkers),
            (Some(99), "Gone", &[], ScreenGroupError::NotFound),
        ] {
            assert_eq!(
                groups.save_group(id, name, LOW, chosen, &screens),
                Err(want),
                "{name}"
            );
        }
        assert_eq!(
            groups.remove_group(99, &screens),
            Err(ScreenGroupError::NotFound)
        );
        assert_eq!(groups, before);
        // Its own name isn't taken, whatever its case.
        groups
            .save_group(Some(bay), "BAY", HIGH, &[0], &screens)
            .unwrap();
        let resolved = groups.resolved(&screens);
        let bay = resolved.iter().find(|group| group.id == bay).unwrap();
        assert_eq!((bay.name.as_str(), bay.marker_power), ("BAY", LOW));
    }

    #[test]
    fn a_screen_taken_out_of_every_group_stays_out() {
        let screens = [(0, LOW), (1, LOW)];
        let mut groups = ScreenGroups::default();
        groups
            .save_group(Some(1), "Desk", LOW, &[0], &screens)
            .unwrap();
        assert_eq!(members(&groups.resolved(&screens)), [(1, "Desk", &[0][..])]);
        groups
            .save_group(Some(1), "Desk", LOW, &[0, 1], &screens)
            .unwrap();
        assert_eq!(groups.resolved(&screens)[0].screens, [0, 1]);
    }

    #[test]
    fn removing_a_group_forgets_it_everywhere_and_keeps_one() {
        let screens = [(0, LOW)];
        let mut groups = ScreenGroups::default();
        assert_eq!(
            groups.remove_group(1, &screens),
            Err(ScreenGroupError::LastGroup)
        );
        let bay = groups.save_group(None, "Bay", LOW, &[0], &screens).unwrap();
        groups.use_group(1, &screens).unwrap();
        groups.assign(UUID, Some(bay), &screens).unwrap();
        groups.remove_group(bay, &screens).unwrap();
        assert_eq!(groups.chosen(UUID), Some(1), "back to everyone's");
        let next = groups.save_group(None, "Bay", LOW, &[], &screens).unwrap();
        assert_ne!(next, bay, "ids are not reused");
    }

    #[test]
    fn putting_a_group_back_leaves_everything_as_it_was() {
        let screens = [(0, LOW), (1, LOW)];
        let mut groups = ScreenGroups::default();
        let bay = groups.save_group(None, "Bay", LOW, &[1], &screens).unwrap();
        let hall = groups
            .save_group(None, "Hall", LOW, &[0], &screens)
            .unwrap();
        groups.use_group(bay, &screens).unwrap();
        groups.assign(UUID, Some(bay), &screens).unwrap();
        groups.assign([9; 6], Some(bay), &screens).unwrap();
        let before = groups.clone();

        let removed = groups.remove_group(bay, &screens).unwrap();
        assert_eq!(groups.chosen(UUID), None);
        let mut undone = groups.clone();
        undone.put_back_group(&removed, &screens).unwrap();
        assert_eq!(undone, before);

        // Someone chose other groups in the meantime.
        groups.use_group(hall, &screens).unwrap();
        groups.assign([9; 6], Some(hall), &screens).unwrap();
        groups.put_back_group(&removed, &screens).unwrap();
        assert_eq!(groups.active, Some(hall));
        assert_eq!(groups.chosen(UUID), Some(bay));
        assert_eq!(groups.chosen([9; 6]), Some(hall));
        assert_eq!(
            groups.put_back_group(&removed, &screens),
            Err(ScreenGroupError::NameTaken)
        );
    }

    #[test]
    fn power_groups_become_the_groups_odyssey_makes() {
        let mut groups = ScreenGroups::default();
        let old: PowerGroups = json5::from_str(
            r#"{ uuid: [7,7,7,7,7,7], active: "high", low: null, high: { exposure_us: 200, gain: 4 } }"#,
        )
        .unwrap();
        groups.adopt(vec![old]);
        groups.adopt_tracker_choices();
        let resolved = groups.resolved(&[(0, LOW), (1, HIGH)]);
        let active = resolved
            .iter()
            .find(|group| Some(group.id) == groups.chosen(UUID))
            .unwrap();
        assert_eq!(
            (active.name.as_str(), &*active.screens, active.exposure),
            ("High power", &[1][..], Some(PRESET))
        );

        // A choice made since then wins.
        let mut newer = TrackerGroups::new(UUID);
        newer.active = Some(1);
        groups.set_tracker(newer.clone());
        groups.adopt(vec![old]);
        assert_eq!(groups.tracker(UUID), Some(&newer));
    }

    #[test]
    fn trackers_that_chose_for_themselves_keep_what_they_used() {
        let mut groups: ScreenGroups = json5::from_str(
            r#"{
                groups: [
                    { id: 1, name: "Bay 1", marker_power: "low", screens: [0] },
                    { id: 3, name: "Bay 2", marker_power: "low", screens: [1] },
                ],
                trackers: [
                    { uuid: [1,1,1,1,1,1], active: 1, presets: [
                        { group: 3, preset: { exposure_us: 900, gain: 1 } },
                        { group: 1, preset: { exposure_us: 800, gain: 4 } },
                    ] },
                    { uuid: [2,2,2,2,2,2], active: 1, presets: [
                        { group: 1, preset: { exposure_us: 500, gain: 2 } },
                    ] },
                    { uuid: [3,3,3,3,3,3], active: 3, exposure: "auto", presets: [
                        { group: 3, preset: { exposure_us: 700, gain: 3 } },
                    ] },
                ],
            }"#,
        )
        .unwrap();
        groups.adopt_tracker_choices();

        let preset = |exposure_us, gain| Some(ScreenExposurePreset { exposure_us, gain });
        let exposures: Vec<_> = groups.groups.iter().map(|group| group.exposure).collect();
        assert_eq!(exposures, [preset(800, 4), preset(700, 3)]);
        assert_eq!(
            [1, 2, 3].map(|id| groups.chosen([id; 6])),
            [Some(1), Some(1), Some(3)]
        );
        assert_eq!(groups.assigned().collect::<Vec<_>>(), [([3; 6], 3)]);
        let odd = groups.tracker([2; 6]).unwrap();
        assert_eq!(
            (odd.exposure, odd.own),
            (ExposureMode::Fixed, preset(500, 2))
        );
        assert_eq!(groups.tracker([3; 6]).unwrap().exposure, ExposureMode::Auto);

        // A saved file is only taken over once.
        let saved = serde_json::to_string(&groups).unwrap();
        let mut again: ScreenGroups = json5::from_str(&saved).unwrap();
        again.adopt_tracker_choices();
        assert_eq!(again, groups);
    }
}
