//! Which screens go together, and which of them each tracker is on.
//!
//! A group is one screen, or several that are played on together. Its screens share one marker
//! power, exposure and gain. Every calibrated screen gets a group of its own until someone puts it
//! with others. A tracker is in one group and stays there until someone moves it.

use std::collections::BTreeMap;

use odyssey_common::MarkerPower;

use super::{ExposureMode, ScreenExposurePreset};

/// The longest group name, in characters.
pub const SCREEN_GROUP_NAME_MAX: usize = 40;

/// Ids of the groups Odyssey made by itself when screens with the same marker power shared one.
const LOW_POWER_GROUP: u32 = 1;
const HIGH_POWER_GROUP: u32 = 2;
const LOW_POWER_NAME: &str = "Low power";
const HIGH_POWER_NAME: &str = "High power";
/// The first id a group the user adds can get.
const FIRST_ADDED_GROUP: u32 = 3;
/// The first id of the groups that screens get by themselves. The id follows from the screen, so
/// every reader of the same file and calibrations agrees on it before it is saved.
const FIRST_OWN_GROUP: u32 = 1 << 16;
const OWN_GROUP_STEP: u32 = 1 << 8;

/// A calibrated screen, as far as grouping cares.
pub type ScreenPower = (u8, MarkerPower);

/// Why a change to the groups was refused. The text is shown to the user.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum ScreenGroupError {
    #[error("Enter a name with up to {SCREEN_GROUP_NAME_MAX} characters.")]
    NameTooLong,
    #[error("Another screen or group has this name. Enter a different name.")]
    NameTaken,
    #[error("Screens in a group need the same marker power, because they share one exposure.")]
    WrongMarkers,
    #[error("This screen or group no longer exists.")]
    NotFound,
    #[error("Select at least one calibrated screen.")]
    NoScreen,
    #[error("The screens or trackers changed since then, so this can't be undone.")]
    ChangedSince,
}

/// One screen, or several that are played on together. All of them use the same marker power.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ScreenGroup {
    pub id: u32,
    /// Empty until someone names it. [`ScreenGroups::resolved`] fills in the screens' numbers.
    pub name: String,
    pub marker_power: MarkerPower,
    pub screens: Vec<u8>,
    /// The exposure and gain of every tracker that takes them from its group.
    #[serde(default)]
    pub exposure: Option<ScreenExposurePreset>,
}

/// What Odyssey remembers about one tracker.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct TrackerGroups {
    pub uuid: [u8; 6],
    /// The group this tracker was moved to by itself. `None` is where trackers start.
    #[serde(default, rename = "active")]
    pub group: Option<u32>,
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

/// Which screens are together and where the trackers are, to undo a change to either.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Arrangement {
    groups: Vec<ScreenGroup>,
    start: Option<u32>,
    trackers: BTreeMap<[u8; 6], u32>,
}

impl TrackerGroups {
    pub fn new(uuid: [u8; 6]) -> Self {
        Self {
            uuid,
            group: None,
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

/// Every group, and which one each tracker is in.
///
/// The saved list doesn't have to mention a screen that was calibrated later. [`Self::resolved`]
/// gives it a group of its own, and [`Self::keep_up`] saves that.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ScreenGroups {
    #[serde(default)]
    groups: Vec<ScreenGroup>,
    /// The group that every tracker was last in together. A tracker that nobody moved is there.
    /// `None` is the first group with a screen.
    #[serde(default, rename = "active")]
    start: Option<u32>,
    /// The next id to give out. Ids aren't reused, so a tracker can't mistake a new group for one
    /// that is gone.
    #[serde(default)]
    next_id: u32,
    #[serde(default)]
    trackers: Vec<TrackerGroups>,
    /// False in files from when screens with the same marker power shared a group without asking.
    /// [`Self::keep_up`] keeps those together once, and sets this.
    #[serde(default)]
    separate: bool,
    /// Calibrated screens that such a file left out of every group.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    ungrouped: Vec<u8>,
}

impl Default for ScreenGroups {
    fn default() -> Self {
        Self {
            separate: true,
            ..Self::from_older_file()
        }
    }
}

impl ScreenGroups {
    /// What a file from before groups were saved says about them.
    pub(super) const fn from_older_file() -> Self {
        Self {
            groups: Vec::new(),
            start: None,
            next_id: 0,
            trackers: Vec::new(),
            separate: false,
            ungrouped: Vec::new(),
        }
    }

    /// The groups as they apply to the calibrated `screens`: each with a name, and without screens
    /// that have no calibration. Leaves out a group that has neither a name nor a screen.
    pub fn resolved(&self, screens: &[ScreenPower]) -> Vec<ScreenGroup> {
        let mut groups = self.settled(screens);
        for group in &mut groups {
            group.screens.retain(|id| is_calibrated(screens, *id));
            group.name = shown_name(group, screens);
        }
        groups.retain(|group| !group.name.is_empty());
        groups
    }

    /// The groups after each screen has found its place. A member that has no calibration right
    /// now keeps its place, because its file may only be unreadable.
    fn settled(&self, screens: &[ScreenPower]) -> Vec<ScreenGroup> {
        let mut groups = self.groups.clone();
        let mut rewired = Vec::new();
        for group in &mut groups {
            let power = |id: &u8| screens.iter().find(|(screen, _)| screen == id);
            if let [only] = &*group.screens
                && let Some((_, power)) = power(only)
                && *power != group.marker_power
            {
                // The group is that screen, so it goes along with the new markers. The exposure was
                // right for the old ones.
                group.marker_power = *power;
                group.exposure = None;
                rewired.push(group.id);
            }
            let fits = group.marker_power;
            group
                .screens
                .retain(|id| power(id).is_none_or(|(_, power)| *power == fits));
        }
        // A screen can come back to its group when an earlier calibration is put back.
        let elsewhere: Vec<u32> = groups
            .iter()
            .filter(|group| {
                is_own(group)
                    && groups.iter().any(|other| {
                        other.id != group.id
                            && other.screens.contains(&group.screens[0])
                            && (!is_own(other) || other.id < group.id)
                    })
            })
            .map(|group| group.id)
            .collect();
        groups.retain(|group| !elsewhere.contains(&group.id));
        for id in rewired {
            if let Some(index) = groups.iter().position(|group| group.id == id) {
                groups[index].exposure = usual_exposure(groups[index].marker_power, &groups);
            }
        }
        for (screen, power) in screens {
            if !groups.iter().any(|group| group.screens.contains(screen)) {
                let exposure = usual_exposure(*power, &groups);
                let own = own_group(*screen, *power, exposure, &groups);
                groups.push(own);
            }
        }
        groups
    }

    /// Gives every newly calibrated screen its own group for good, and remembers where trackers
    /// start, so that later calibrations can't move them.
    pub fn keep_up(&mut self, screens: &[ScreenPower]) {
        if screens.is_empty() {
            return;
        }
        if !self.separate {
            self.keep_shared_screens(screens);
        }
        let settled = self.settled(screens);
        if self.start.is_none() {
            self.start = settled
                .iter()
                .find(|group| group.screens.iter().any(|id| is_calibrated(screens, *id)))
                .map(|group| group.id);
        }
        // A screen that is back in an earlier group brings the trackers from its own one along.
        let back: Vec<(u32, u32)> = self
            .groups
            .iter()
            .filter(|saved| settled.iter().all(|group| group.id != saved.id))
            .filter_map(|saved| {
                let screen = saved.screens.first()?;
                let to = settled
                    .iter()
                    .find(|group| group.screens.contains(screen))?;
                is_calibrated(screens, *screen).then_some((saved.id, to.id))
            })
            .collect();
        for (own, group) in back {
            self.groups.retain(|saved| saved.id != own);
            self.redirect(own, Some(group));
        }
        for group in settled {
            if self.groups.iter().all(|saved| saved.id != group.id) {
                self.groups.push(group);
            }
        }
    }

    /// Keeps the screens together that shared a group before each got its own. Screens with the same
    /// marker power did, unless someone had taken them out. Groups that Odyssey named by their marker
    /// power lose that name.
    fn keep_shared_screens(&mut self, screens: &[ScreenPower]) {
        for (power, id) in [
            (MarkerPower::Low, LOW_POWER_GROUP),
            (MarkerPower::High, HIGH_POWER_GROUP),
        ] {
            let loose: Vec<u8> = screens
                .iter()
                .filter(|(screen, screen_power)| {
                    *screen_power == power
                        && !self.ungrouped.contains(screen)
                        && !self.groups.iter().any(|group| {
                            group.marker_power == power && group.screens.contains(screen)
                        })
                })
                .map(|(screen, _)| *screen)
                .collect();
            if loose.is_empty() {
                continue;
            }
            let shared = self
                .groups
                .iter()
                .position(|group| group.marker_power == power);
            let index = shared.unwrap_or_else(|| {
                self.groups.push(ScreenGroup {
                    id,
                    name: String::new(),
                    marker_power: power,
                    screens: Vec::new(),
                    exposure: None,
                });
                self.groups.len() - 1
            });
            let group = &mut self.groups[index];
            group.screens = sorted(group.screens.iter().copied().chain(loose).collect());
        }
        for group in &mut self.groups {
            if [
                (LOW_POWER_GROUP, LOW_POWER_NAME),
                (HIGH_POWER_GROUP, HIGH_POWER_NAME),
            ]
            .contains(&(group.id, group.name.as_str()))
            {
                group.name.clear();
            }
        }
        self.ungrouped.clear();
        self.separate = true;
    }

    /// Puts `chosen` together in a new group when `id` is `None`, and otherwise renames that group
    /// and replaces its screens. An empty name shows the screens' numbers. Returns the group's id.
    ///
    /// A screen that joins leaves its other groups, and a group that is empty then goes away. Its
    /// trackers come along. A screen that leaves gets a group of its own.
    ///
    /// # Errors
    ///
    /// Returns an error, and changes nothing, if the name is too long or taken, no screen is
    /// chosen, a screen has no calibration or another marker power, or the group doesn't exist.
    pub fn save_group(
        &mut self,
        id: Option<u32>,
        name: &str,
        chosen: &[u8],
        screens: &[ScreenPower],
    ) -> Result<u32, ScreenGroupError> {
        let mut groups = self.settled(screens);
        let others: Vec<String> = groups
            .iter()
            .filter(|group| Some(group.id) != id)
            // A screen that joins takes its number with it.
            .filter(|group| !group.name.is_empty() || !is_subset(&group.screens, chosen))
            .map(|group| shown_name(group, screens))
            .collect();
        let name = check_group_name(name, others.iter().map(String::as_str))?.to_owned();
        let current = match id {
            None => None,
            Some(id) => Some(
                groups
                    .iter()
                    .position(|group| group.id == id)
                    .ok_or(ScreenGroupError::NotFound)?,
            ),
        };
        let before: Vec<u8> = current.map_or_else(Vec::new, |index| groups[index].screens.clone());
        let (missing, calibrated): (Vec<u8>, Vec<u8>) = before
            .iter()
            .partition(|screen| !is_calibrated(screens, **screen));
        let power = match (chosen.first(), current) {
            (None, Some(index)) if calibrated.is_empty() => groups[index].marker_power,
            (None, _) => return Err(ScreenGroupError::NoScreen),
            (Some(first), _) => screens
                .iter()
                .find(|(screen, _)| screen == first)
                .map(|(_, power)| *power)
                .ok_or(ScreenGroupError::WrongMarkers)?,
        };
        let kept = chosen.iter().any(|screen| before.contains(screen));
        if !chosen
            .iter()
            .all(|screen| screens.contains(&(*screen, power)))
            || (kept && current.is_some_and(|index| groups[index].marker_power != power))
        {
            return Err(ScreenGroupError::WrongMarkers);
        }

        let joins = |screen: &u8| chosen.contains(screen) && !before.contains(screen);
        // A new group starts with the exposure its first screen had.
        let exposure = chosen
            .first()
            .and_then(|first| groups.iter().find(|group| group.screens.contains(first)))
            .and_then(|group| group.exposure);
        let mut emptied = Vec::new();
        let mut place = groups.len();
        for (index, group) in groups.iter_mut().enumerate() {
            if Some(index) == current || group.screens.is_empty() {
                continue;
            }
            group.screens.retain(|screen| !joins(screen));
            if group.screens.is_empty() {
                emptied.push(group.id);
                place = place.min(index);
            }
        }
        let members = sorted(chosen.iter().copied().chain(missing).collect());
        let id = if let Some(index) = current {
            let group = &mut groups[index];
            group.name = name;
            group.screens = members;
            group.marker_power = power;
            let (id, exposure) = (group.id, group.exposure);
            let left = calibrated
                .into_iter()
                .filter(|screen| !chosen.contains(screen));
            give_own_groups(left, power, exposure, index + 1, &mut groups);
            id
        } else {
            let id = self.next_id.max(FIRST_ADDED_GROUP);
            self.next_id = id + 1;
            groups.insert(
                place,
                ScreenGroup {
                    id,
                    name,
                    marker_power: power,
                    screens: members,
                    exposure,
                },
            );
            id
        };
        groups.retain(|group| !emptied.contains(&group.id));
        self.groups = groups;
        for group in emptied {
            self.redirect(group, Some(id));
        }
        Ok(id)
    }

    /// Takes a group apart. A screen that is in no other group then gets its own, and the group's
    /// trackers go to its first screen.
    ///
    /// # Errors
    ///
    /// Returns an error, and changes nothing, if the group doesn't exist.
    pub fn remove_group(
        &mut self,
        id: u32,
        screens: &[ScreenPower],
    ) -> Result<(), ScreenGroupError> {
        let mut groups = self.settled(screens);
        let index = groups
            .iter()
            .position(|group| group.id == id)
            .ok_or(ScreenGroupError::NotFound)?;
        let removed = groups.remove(index);
        give_own_groups(
            removed.screens.iter().copied(),
            removed.marker_power,
            removed.exposure,
            index,
            &mut groups,
        );
        let first = removed
            .screens
            .iter()
            .find(|screen| is_calibrated(screens, **screen));
        let to = first
            .and_then(|first| groups.iter().find(|group| group.screens.contains(first)))
            .map(|group| group.id);
        self.groups = groups;
        self.redirect(id, to);
        Ok(())
    }

    /// Sends the trackers of a group that is gone to another one.
    fn redirect(&mut self, from: u32, to: Option<u32>) {
        if self.start == Some(from) {
            self.start = to;
        }
        for tracker in &mut self.trackers {
            if tracker.group == Some(from) {
                tracker.group = to;
            }
        }
    }

    /// Moves every tracker to `id`, connected or not. New trackers start there too.
    ///
    /// # Errors
    ///
    /// Returns an error, and changes nothing, if the group doesn't exist or has no screen.
    pub fn move_all(&mut self, id: u32, screens: &[ScreenPower]) -> Result<(), ScreenGroupError> {
        self.check_usable(id, screens)?;
        self.start = Some(id);
        for tracker in &mut self.trackers {
            tracker.group = None;
        }
        Ok(())
    }

    /// Moves some trackers to `id`. New trackers start there once every known tracker is there.
    ///
    /// # Errors
    ///
    /// Returns an error, and changes nothing, if the group doesn't exist or has no screen.
    pub fn move_trackers(
        &mut self,
        uuids: &[[u8; 6]],
        id: u32,
        screens: &[ScreenPower],
    ) -> Result<(), ScreenGroupError> {
        self.check_usable(id, screens)?;
        for uuid in uuids {
            let mut tracker = self
                .tracker(*uuid)
                .cloned()
                .unwrap_or_else(|| TrackerGroups::new(*uuid));
            tracker.group = Some(id);
            self.set_tracker(tracker);
        }
        if self
            .trackers
            .iter()
            .all(|tracker| tracker.group.or(self.start) == Some(id))
        {
            self.move_all(id, screens)?;
        }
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

    /// The group that trackers start in. It can be gone or without a screen.
    pub const fn start(&self) -> Option<u32> {
        self.start
    }

    /// The group a tracker is in. It can be gone or without a screen.
    pub fn group_of(&self, uuid: [u8; 6]) -> Option<u32> {
        self.tracker(uuid)
            .and_then(|tracker| tracker.group)
            .or(self.start)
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
        self.groups = groups;
        Ok(())
    }

    /// The trackers that don't take their exposure from their group.
    pub fn exposure_overrides(&self) -> impl Iterator<Item = ([u8; 6], ExposureMode)> + '_ {
        self.trackers
            .iter()
            .filter(|tracker| tracker.exposure != ExposureMode::Group)
            .map(|tracker| (tracker.uuid, tracker.exposure))
    }

    pub fn arrangement(&self) -> Arrangement {
        Arrangement {
            groups: self.groups.clone(),
            start: self.start,
            trackers: self
                .trackers
                .iter()
                .filter_map(|tracker| Some((tracker.uuid, tracker.group?)))
                .collect(),
        }
    }

    /// Puts the screens and trackers back where they were. What a tracker remembers about its
    /// exposure stays.
    pub fn put_back(&mut self, before: &Arrangement) {
        self.groups.clone_from(&before.groups);
        self.start = before.start;
        for tracker in &mut self.trackers {
            tracker.group = before.trackers.get(&tracker.uuid).copied();
        }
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
    /// most trackers used becomes where trackers start, and the others stay where they are. A group without an
    /// exposure gets the one a tracker saved for it. A tracker that used another one keeps it as
    /// its own.
    pub(super) fn adopt_tracker_choices(&mut self) {
        let old: Vec<usize> = (0..self.trackers.len())
            .filter(|index| self.trackers[*index].old_presets.is_some())
            .collect();
        if old.is_empty() {
            return;
        }
        if self.start.is_none() {
            let users = |group: &u32| {
                self.trackers
                    .iter()
                    .filter(|tracker| tracker.group == Some(*group))
                    .count()
            };
            self.start = self
                .trackers
                .iter()
                .filter_map(|tracker| tracker.group)
                .max_by_key(users);
        }
        let mut saved: Vec<(usize, bool, GroupPreset)> = Vec::new();
        for index in old {
            let tracker = &mut self.trackers[index];
            let used = tracker.group.or(self.start);
            tracker.group = tracker.group.filter(|group| Some(*group) != self.start);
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
            LOW_POWER_GROUP => Some((MarkerPower::Low, LOW_POWER_NAME)),
            HIGH_POWER_GROUP => Some((MarkerPower::High, HIGH_POWER_NAME)),
            _ => None,
        };
        if let Some((marker_power, name)) = made
            && self.groups.iter().all(|group| group.id != id)
        {
            self.groups.push(ScreenGroup {
                id,
                name: name.to_owned(),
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
                group: Some(id(old.active)),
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

fn is_subset(screens: &[u8], of: &[u8]) -> bool {
    screens.iter().all(|screen| of.contains(screen))
}

fn sorted(mut ids: Vec<u8>) -> Vec<u8> {
    ids.sort_unstable();
    ids.dedup();
    ids
}

/// Whether this is a group that a screen got by itself and nobody changed since.
fn is_own(group: &ScreenGroup) -> bool {
    group.id >= FIRST_OWN_GROUP && group.name.is_empty() && group.screens.len() == 1
}

/// The exposure that a screen with these markers starts with: that of the first group with the same.
fn usual_exposure(power: MarkerPower, groups: &[ScreenGroup]) -> Option<ScreenExposurePreset> {
    groups
        .iter()
        .filter(|group| group.marker_power == power)
        .find_map(|group| group.exposure)
}

fn own_group(
    screen: u8,
    marker_power: MarkerPower,
    exposure: Option<ScreenExposurePreset>,
    groups: &[ScreenGroup],
) -> ScreenGroup {
    let mut id = FIRST_OWN_GROUP + u32::from(screen);
    while groups.iter().any(|group| group.id == id) {
        id += OWN_GROUP_STEP;
    }
    ScreenGroup {
        id,
        name: String::new(),
        marker_power,
        screens: vec![screen],
        exposure,
    }
}

/// Inserts a group at `index` for each of `screens` that is in none.
fn give_own_groups(
    screens: impl Iterator<Item = u8>,
    power: MarkerPower,
    exposure: Option<ScreenExposurePreset>,
    index: usize,
    groups: &mut Vec<ScreenGroup>,
) {
    let mut index = index;
    for screen in screens {
        if !groups.iter().any(|group| group.screens.contains(&screen)) {
            let own = own_group(screen, power, exposure, groups);
            groups.insert(index, own);
            index += 1;
        }
    }
}

/// The group's name, or the numbers of its calibrated screens when nobody named it. Empty when it
/// has neither.
fn shown_name(group: &ScreenGroup, screens: &[ScreenPower]) -> String {
    if !group.name.is_empty() {
        return group.name.clone();
    }
    let calibrated: Vec<u8> = group
        .screens
        .iter()
        .copied()
        .filter(|id| is_calibrated(screens, *id))
        .collect();
    screens_label(&calibrated)
}

/// What a group of these screens is called while it has no name.
pub fn screens_label(screens: &[u8]) -> String {
    let numbers: Vec<String> = screens
        .iter()
        .map(|id| (u32::from(*id) + 1).to_string())
        .collect();
    match &*numbers {
        [] => String::new(),
        [one] => format!("Screen {one}"),
        [more @ .., last] => format!("Screens {} and {last}", more.join(", ")),
    }
}

fn same_name(a: &str, b: &str) -> bool {
    a.to_lowercase() == b.to_lowercase()
}

/// `name` without the spaces around it, if a group can have it beside groups called `others`. It
/// can be empty.
///
/// # Errors
///
/// Returns an error if the name is too long, or one of `others` in any case.
fn check_group_name<'a, 'b>(
    name: &'a str,
    mut others: impl Iterator<Item = &'b str>,
) -> Result<&'a str, ScreenGroupError> {
    let name = name.trim();
    if name.chars().count() > SCREEN_GROUP_NAME_MAX {
        return Err(ScreenGroupError::NameTooLong);
    }
    if !name.is_empty() && others.any(|other| same_name(other, name)) {
        return Err(ScreenGroupError::NameTaken);
    }
    Ok(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    const LOW: MarkerPower = MarkerPower::Low;
    const HIGH: MarkerPower = MarkerPower::High;
    const UUID: [u8; 6] = [7; 6];
    const OTHER: [u8; 6] = [9; 6];
    const PRESET: ScreenExposurePreset = ScreenExposurePreset {
        exposure_us: 200,
        gain: 4,
    };
    /// The group that a screen gets by itself.
    const fn own(screen: u8) -> u32 {
        FIRST_OWN_GROUP + screen as u32
    }

    fn shown(groups: &ScreenGroups, screens: &[ScreenPower]) -> Vec<(String, Vec<u8>)> {
        groups
            .resolved(screens)
            .into_iter()
            .map(|group| (group.name, group.screens))
            .collect()
    }

    fn list(groups: &[(&str, &[u8])]) -> Vec<(String, Vec<u8>)> {
        groups
            .iter()
            .map(|(name, screens)| ((*name).to_owned(), screens.to_vec()))
            .collect()
    }

    /// Groups that know about `screens`, as the hub keeps them.
    fn kept(screens: &[ScreenPower]) -> ScreenGroups {
        let mut groups = ScreenGroups::default();
        groups.keep_up(screens);
        groups
    }

    #[test]
    fn every_screen_is_on_its_own_until_someone_groups_it() {
        let groups = ScreenGroups::default();
        assert_eq!(groups.resolved(&[]), []);
        let screens = [(0, HIGH), (1, LOW), (2, HIGH)];
        assert_eq!(
            shown(&groups, &screens),
            list(&[("Screen 1", &[0]), ("Screen 2", &[1]), ("Screen 3", &[2])])
        );
        // Saving them changes nothing that anyone sees.
        assert_eq!(kept(&screens).resolved(&screens), groups.resolved(&screens));
    }

    #[test]
    fn a_new_calibration_moves_no_tracker() {
        let mut groups = kept(&[(1, LOW)]);
        assert_eq!(groups.group_of(UUID), Some(own(1)));
        let screens = [(0, LOW), (1, LOW)];
        groups.keep_up(&screens);
        assert_eq!(groups.group_of(UUID), Some(own(1)));
        assert_eq!(
            shown(&groups, &screens),
            list(&[("Screen 2", &[1]), ("Screen 1", &[0])])
        );
    }

    #[test]
    fn a_new_screen_starts_with_the_exposure_of_one_with_the_same_markers() {
        let mut groups = kept(&[(0, LOW)]);
        groups.set_exposure(own(0), PRESET, &[(0, LOW)]).unwrap();
        let screens = [(0, LOW), (1, LOW), (2, HIGH)];
        groups.keep_up(&screens);
        let exposures: Vec<_> = groups.groups.iter().map(|group| group.exposure).collect();
        assert_eq!(exposures, [Some(PRESET), Some(PRESET), None]);
    }

    #[test]
    fn a_tracker_stays_where_it_was_put_until_it_is_moved() {
        let screens = [(0, LOW), (1, HIGH), (2, LOW)];
        let mut groups = kept(&screens);
        groups.set_tracker(TrackerGroups::new(UUID));
        groups.set_tracker(TrackerGroups::new(OTHER));
        groups.move_trackers(&[UUID], own(1), &screens).unwrap();
        assert_eq!(
            [UUID, OTHER, [1; 6]].map(|uuid| groups.group_of(uuid)),
            [Some(own(1)), Some(own(0)), Some(own(0))]
        );

        // New trackers start where all the others are.
        groups.move_trackers(&[OTHER], own(1), &screens).unwrap();
        assert_eq!(groups.group_of([1; 6]), Some(own(1)));

        groups.move_trackers(&[UUID], own(2), &screens).unwrap();
        groups.move_all(own(0), &screens).unwrap();
        assert_eq!(
            [UUID, OTHER, [1; 6]].map(|uuid| groups.group_of(uuid)),
            [Some(own(0)); 3]
        );

        let before = groups.clone();
        let gone = Err(ScreenGroupError::NotFound);
        assert_eq!(groups.move_all(99, &screens), gone);
        assert_eq!(groups.move_trackers(&[UUID], 99, &screens), gone);
        assert_eq!(groups.set_exposure(99, PRESET, &screens), gone);
        assert_eq!(groups, before, "a refused change does nothing");
    }

    #[test]
    fn grouped_screens_become_one_and_bring_their_trackers() {
        let screens = [(0, LOW), (1, LOW), (2, LOW)];
        let mut groups = kept(&screens);
        groups.set_exposure(own(1), PRESET, &screens).unwrap();
        groups.move_all(own(0), &screens).unwrap();
        groups.set_tracker(TrackerGroups::new(OTHER));
        groups.move_trackers(&[UUID], own(2), &screens).unwrap();

        let both = groups.save_group(None, "", &[2, 1], &screens).unwrap();
        assert_eq!(
            shown(&groups, &screens),
            list(&[("Screen 1", &[0]), ("Screens 2 and 3", &[1, 2])])
        );
        assert_eq!(groups.group_of(UUID), Some(both));
        assert_eq!(groups.group_of(OTHER), Some(own(0)));

        // One more joins, and the group gets a name.
        groups
            .save_group(Some(both), " Range ", &[0, 1, 2], &screens)
            .unwrap();
        assert_eq!(shown(&groups, &screens), list(&[("Range", &[0, 1, 2])]));
        assert_eq!(groups.group_of(OTHER), Some(both));

        // One leaves with the group's exposure, and the trackers stay.
        groups.set_exposure(both, PRESET, &screens).unwrap();
        groups
            .save_group(Some(both), "", &[0, 2], &screens)
            .unwrap();
        assert_eq!(
            shown(&groups, &screens),
            list(&[("Screens 1 and 3", &[0, 2]), ("Screen 2", &[1])])
        );
        assert_eq!(groups.resolved(&screens)[1].exposure, Some(PRESET));
        assert_eq!(groups.group_of(UUID), Some(both));

        groups.remove_group(both, &screens).unwrap();
        assert_eq!(
            shown(&groups, &screens),
            list(&[("Screen 1", &[0]), ("Screen 3", &[2]), ("Screen 2", &[1])])
        );
        assert_eq!(groups.group_of(UUID), Some(own(0)), "its first screen");
    }

    type Edit = fn(&mut ScreenGroups, &[ScreenPower]);

    #[test]
    fn a_change_can_be_put_back() {
        let screens = [(0, LOW), (1, LOW)];
        let mut groups = kept(&screens);
        groups.set_tracker(TrackerGroups::new(OTHER));
        groups.move_trackers(&[UUID], own(1), &screens).unwrap();
        let start = groups.clone();

        let edits: [Edit; 3] = [
            |groups, screens| groups.move_all(own(0), screens).unwrap(),
            |groups, screens| {
                groups.save_group(None, "Both", &[0, 1], screens).unwrap();
            },
            |groups, screens| groups.remove_group(own(1), screens).unwrap(),
        ];
        for edit in edits {
            let mut groups = start.clone();
            edit(&mut groups, &screens);
            groups.put_back(&start.arrangement());
            assert_eq!(groups.arrangement(), start.arrangement());
            assert_eq!(groups.trackers, start.trackers);
        }
    }

    #[test]
    fn a_screen_can_be_in_two_groups_from_an_earlier_file() {
        let mut groups: ScreenGroups = json5::from_str(
            r#"{ next_id: 5, groups: [
                { id: 3, name: "Bright room", marker_power: "low", screens: [0] },
                { id: 4, name: "Dark room", marker_power: "low", screens: [0] },
            ], active: 4 }"#,
        )
        .unwrap();
        let screens = [(0, LOW)];
        groups.keep_up(&screens);
        // Renaming one leaves the other alone.
        groups.save_group(Some(3), "Day", &[0], &screens).unwrap();
        assert_eq!(
            shown(&groups, &screens),
            list(&[("Day", &[0]), ("Dark room", &[0])])
        );
        // The screen is still in the other one, so it needs no group of its own.
        groups.remove_group(4, &screens).unwrap();
        assert_eq!(shown(&groups, &screens), list(&[("Day", &[0])]));
        assert_eq!(groups.group_of(UUID), Some(3));
    }

    #[test]
    fn a_screen_calibrated_with_other_markers_leaves_the_others() {
        let low = [(0, LOW), (1, LOW)];
        let mut groups = kept(&low);
        let both = groups.save_group(None, "Bay", &[0, 1], &low).unwrap();
        groups.set_exposure(both, PRESET, &low).unwrap();
        let rewired = [(0, LOW), (1, HIGH)];
        groups.keep_up(&rewired);
        assert_eq!(
            shown(&groups, &rewired),
            list(&[("Bay", &[0]), ("Screen 2", &[1])])
        );
        assert_eq!(groups.resolved(&rewired)[1].exposure, None);
        groups.set_tracker(TrackerGroups::new(OTHER));
        groups.move_trackers(&[UUID], own(1), &rewired).unwrap();
        // Putting the earlier calibration back puts the screen back too.
        assert_eq!(shown(&groups, &low), list(&[("Bay", &[0, 1])]));
        groups.keep_up(&low);
        assert_eq!(shown(&groups, &low), list(&[("Bay", &[0, 1])]));
        assert_eq!(groups.group_of(UUID), Some(both), "and its tracker");
    }

    #[test]
    fn a_screen_on_its_own_keeps_its_trackers_when_its_markers_change() {
        let mut groups = kept(&[(0, LOW), (1, LOW)]);
        groups.move_all(own(1), &[(0, LOW), (1, LOW)]).unwrap();
        groups
            .set_exposure(own(1), PRESET, &[(0, LOW), (1, LOW)])
            .unwrap();
        let rewired = [(0, LOW), (1, HIGH)];
        groups.keep_up(&rewired);
        let resolved = groups.resolved(&rewired);
        assert_eq!(
            (
                resolved[1].id,
                resolved[1].marker_power,
                resolved[1].exposure
            ),
            (own(1), HIGH, None)
        );
        assert_eq!(groups.group_of(UUID), Some(own(1)));
    }

    #[test]
    fn an_unreadable_calibration_keeps_its_place_through_an_edit() {
        let both = [(0, LOW), (1, LOW)];
        let mut groups = kept(&both);
        let bay = groups.save_group(None, "Bay", &[0, 1], &both).unwrap();
        groups
            .save_group(Some(bay), "Bay A", &[0], &[(0, LOW)])
            .unwrap();
        assert_eq!(shown(&groups, &[(0, LOW)]), list(&[("Bay A", &[0])]));
        assert_eq!(shown(&groups, &both), list(&[("Bay A", &[0, 1])]));
        assert_eq!(
            shown(&kept(&both), &[(1, LOW)]),
            list(&[("Screen 2", &[1])])
        );
    }

    #[test]
    fn a_refused_edit_changes_nothing() {
        let screens = [(0, LOW), (1, HIGH), (2, LOW)];
        let mut groups = kept(&screens);
        groups
            .save_group(Some(own(0)), "Bay", &[0], &screens)
            .unwrap();
        let before = groups.clone();
        for (id, name, chosen, want) in [
            (
                None,
                &*"x".repeat(41),
                &[2][..],
                ScreenGroupError::NameTooLong,
            ),
            (None, "bay", &[2], ScreenGroupError::NameTaken),
            (None, "SCREEN 2", &[2], ScreenGroupError::NameTaken),
            (None, "Mixed", &[0, 1], ScreenGroupError::WrongMarkers),
            (None, "Empty slot", &[5], ScreenGroupError::WrongMarkers),
            (None, "Nothing", &[], ScreenGroupError::NoScreen),
            (Some(own(0)), "Bay", &[], ScreenGroupError::NoScreen),
            (Some(own(0)), "Bay", &[0, 1], ScreenGroupError::WrongMarkers),
            (Some(99), "Gone", &[0], ScreenGroupError::NotFound),
        ] {
            assert_eq!(
                groups.save_group(id, name, chosen, &screens),
                Err(want),
                "{name}"
            );
        }
        assert_eq!(
            groups.remove_group(99, &screens),
            Err(ScreenGroupError::NotFound)
        );
        assert_eq!(groups, before);
        // Its own name isn't taken, whatever its case, and neither is that of a screen that joins.
        groups
            .save_group(Some(own(0)), "BAY", &[0], &screens)
            .unwrap();
        groups
            .save_group(Some(own(0)), "Screen 3", &[0, 2], &screens)
            .unwrap();
    }

    #[test]
    fn screens_that_shared_a_group_stay_together_after_an_update() {
        let screens = [(0, LOW), (1, LOW), (2, HIGH), (3, LOW)];
        // Nobody had saved anything about groups.
        let mut groups = ScreenGroups::from_older_file();
        groups.keep_up(&screens);
        assert_eq!(
            shown(&groups, &screens),
            list(&[("Screens 1, 2 and 4", &[0, 1, 3]), ("Screen 3", &[2])])
        );
        // Only once. The next screen is on its own.
        groups.keep_up(&[&screens[..], &[(4, LOW)]].concat());
        assert_eq!(groups.groups.last().unwrap().screens, [4]);

        let mut groups: ScreenGroups = json5::from_str(
            r#"{ next_id: 4, ungrouped: [3], active: 3, groups: [
                { id: 1, name: "Low power", marker_power: "low", screens: [0] },
                { id: 3, name: "Hall", marker_power: "high", screens: [] },
            ] }"#,
        )
        .unwrap();
        // Reading and saving the file before any screen is known loses nothing.
        groups.keep_up(&[]);
        let saved = serde_json::to_string(&groups).unwrap();
        let mut groups: ScreenGroups = json5::from_str(&saved).unwrap();
        groups.keep_up(&screens);
        assert_eq!(
            shown(&groups, &screens),
            list(&[
                ("Screens 1 and 2", &[0, 1]),
                ("Hall", &[2]),
                ("Screen 4", &[3])
            ])
        );
        assert_eq!(groups.group_of(UUID), Some(3));
    }

    #[test]
    fn power_groups_become_groups_of_the_screens_with_those_markers() {
        let mut groups = ScreenGroups::from_older_file();
        let old: PowerGroups = json5::from_str(
            r#"{ uuid: [7,7,7,7,7,7], active: "high", low: null, high: { exposure_us: 200, gain: 4 } }"#,
        )
        .unwrap();
        groups.adopt(vec![old]);
        groups.adopt_tracker_choices();
        let screens = [(0, LOW), (1, HIGH)];
        groups.keep_up(&screens);
        let resolved = groups.resolved(&screens);
        let used = resolved
            .iter()
            .find(|group| Some(group.id) == groups.group_of(UUID))
            .unwrap();
        assert_eq!(
            (used.name.as_str(), &*used.screens, used.exposure),
            ("Screen 2", &[1][..], Some(PRESET))
        );

        // A choice made since then wins.
        let mut newer = TrackerGroups::new(UUID);
        newer.group = Some(1);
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
            [1, 2, 3].map(|id| groups.group_of([id; 6])),
            [Some(1), Some(1), Some(3)]
        );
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
