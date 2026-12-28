//! Which screens go together, and which of them each tracker is on.
//!
//! A tracker holds one exposure at a time, so the screens it aims at share one marker power,
//! exposure and gain. Odyssey puts every calibrated screen that can share them in one group, and
//! leaves out screens that a tracker can mistake for one that is there. A tracker is in one group
//! and stays there until someone moves it.
//!
//! Groups that someone made in an earlier version stay as they are.
//!
//! Someone can also choose the screens of a tracker. That says nothing about the groups, so other
//! trackers don't lose a screen to it.

use std::collections::BTreeMap;
use std::ops::Deref;

use odyssey_common::{MarkerPower, ScreenId};

use super::{ExposureMode, ScreenExposurePreset};

/// The number of a [`ScreenGroup`]. It isn't the number of a screen. No group has zero.
#[derive(
    Clone,
    Copy,
    Debug,
    Default,
    PartialEq,
    Eq,
    PartialOrd,
    Ord,
    Hash,
    serde::Serialize,
    serde::Deserialize,
)]
#[serde(transparent)]
pub struct ScreenGroupId(u32);

impl ScreenGroupId {
    pub const fn new(id: u32) -> Self {
        Self(id)
    }

    pub const fn get(self) -> u32 {
        self.0
    }

    /// Whether this stands for the screens that someone chose for one tracker, see
    /// [`ScreenGroups::chosen`].
    const fn is_chosen(self) -> bool {
        self.0 >= CHOSEN_SCREENS
    }

    /// Whether `screen` is one of the screens that someone chose.
    const fn has_chosen(self, screen: ScreenId) -> bool {
        self.is_chosen() && self.0 & (1 << screen.get()) != 0
    }

    /// Adds `screen` to the screens that someone chose.
    const fn choosing(self, screen: ScreenId) -> Self {
        Self(self.0 | CHOSEN_SCREENS | 1 << screen.get())
    }
}

impl From<u32> for ScreenGroupId {
    fn from(id: u32) -> Self {
        Self(id)
    }
}

impl From<ScreenGroupId> for u32 {
    fn from(id: ScreenGroupId) -> Self {
        id.0
    }
}

/// Which change to the groups something is about, to undo that one. Later changes have higher
/// numbers.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ScreenGroupChange(u64);

impl ScreenGroupChange {
    #[must_use]
    pub const fn next(self) -> Self {
        Self(self.0 + 1)
    }
}

impl From<u64> for ScreenGroupChange {
    fn from(change: u64) -> Self {
        Self(change)
    }
}

impl From<ScreenGroupChange> for u64 {
    fn from(change: ScreenGroupChange) -> Self {
        change.0
    }
}

/// Ids of the groups Odyssey made by itself when every screen with the same marker power shared one.
const LOW_POWER_GROUP: ScreenGroupId = ScreenGroupId(1);
const HIGH_POWER_GROUP: ScreenGroupId = ScreenGroupId(2);
const LOW_POWER_NAME: &str = "Low power";
const HIGH_POWER_NAME: &str = "High power";
/// The first id of a group that someone made.
const FIRST_ADDED_GROUP: u32 = 3;
/// The first id of the groups that Odyssey makes now. The id follows from the group's first screen,
/// so every reader of the same file and calibrations agrees on it before it is saved.
const FIRST_OWN_GROUP: u32 = 1 << 16;
const OWN_GROUP_STEP: u32 = 1 << 8;
/// Ids from here on are the screens that someone chose for a tracker, with a bit for each.
const CHOSEN_SCREENS: u32 = 1 << 24;
const _: () = assert!(
    ScreenId::COUNT <= CHOSEN_SCREENS.trailing_zeros() as usize,
    "every screen has a bit below that"
);

/// A calibrated screen's id and marker power.
pub type ScreenPower = (ScreenId, MarkerPower);

/// The calibrated screens, as far as grouping cares.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CalibratedScreens {
    powers: Vec<ScreenPower>,
    look_alikes: Vec<(ScreenId, ScreenId)>,
}

impl CalibratedScreens {
    /// `look_alikes` are the pairs whose markers a tracker can mistake for each other.
    pub const fn new(powers: Vec<ScreenPower>, look_alikes: Vec<(ScreenId, ScreenId)>) -> Self {
        Self {
            powers,
            look_alikes,
        }
    }

    pub fn look_alikes(&self) -> &[(ScreenId, ScreenId)] {
        &self.look_alikes
    }

    fn alike(&self, a: ScreenId, b: ScreenId) -> bool {
        self.look_alikes.contains(&(a, b)) || self.look_alikes.contains(&(b, a))
    }

    /// The screens that a tracker can mistake `id` for.
    pub fn like(&self, id: ScreenId) -> impl Iterator<Item = ScreenId> + '_ {
        self.look_alikes
            .iter()
            .filter_map(move |(a, b)| match (*a == id, *b == id) {
                (true, _) => Some(*b),
                (_, true) => Some(*a),
                _ => None,
            })
    }

    fn power(&self, id: ScreenId) -> Option<MarkerPower> {
        let screen = self.powers.iter().find(|(screen, _)| *screen == id);
        screen.map(|(_, power)| *power)
    }
}

impl Deref for CalibratedScreens {
    type Target = [ScreenPower];

    fn deref(&self) -> &Self::Target {
        &self.powers
    }
}

/// Why a change to the groups was refused. The text is shown to the user.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum ScreenGroupError {
    #[error("This screen or group no longer exists.")]
    NotFound,
    #[error("Select at least one calibrated screen.")]
    NoScreen,
    #[error("These screens look the same to a tracker, so it can't use both. Move a marker first.")]
    LookAlike,
    #[error("These screens need different exposures, so a tracker can't use them together.")]
    DifferentExposure,
    #[error("The screens or trackers changed since then, so this can't be undone.")]
    ChangedSince,
}

/// The screens that a tracker can aim at without being moved. All of them use the same marker power.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ScreenGroup {
    pub id: ScreenGroupId,
    /// Empty unless someone named it. [`Self::label`] is what it is called.
    pub name: String,
    pub marker_power: MarkerPower,
    pub screens: Vec<ScreenId>,
    /// The exposure and gain of every tracker that takes them from its group.
    #[serde(default)]
    pub exposure: Option<ScreenExposurePreset>,
}

impl ScreenGroup {
    /// Whether Odyssey decides which screens are in it. Someone made the others in an earlier
    /// version.
    pub const fn is_automatic(&self) -> bool {
        self.id.0 >= FIRST_OWN_GROUP || (self.id.0 < FIRST_ADDED_GROUP && self.name.is_empty())
    }

    /// Whether these are the screens that someone chose for one tracker, see [`ScreenGroups::chosen`].
    pub const fn is_chosen(&self) -> bool {
        self.id.is_chosen()
    }

    /// Its name, or the numbers of its screens. Empty when it has neither.
    pub fn label(&self) -> String {
        if self.name.is_empty() {
            screens_label(&self.screens)
        } else {
            self.name.clone()
        }
    }
}

/// What Odyssey remembers about one tracker.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct TrackerGroups {
    pub uuid: [u8; 6],
    /// The group this tracker was moved to by itself. `None` is where trackers start.
    #[serde(default, rename = "active")]
    pub group: Option<ScreenGroupId>,
    /// The only screens it uses, because someone chose them. Empty for all of its group's.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub screens: Vec<ScreenId>,
    #[serde(default)]
    pub exposure: ExposureMode,
    /// The tracker's own exposure and gain. The tracker holds only one pair at a time, so they are
    /// kept here while a group's replace them.
    #[serde(default)]
    pub own: Option<ScreenExposurePreset>,
    /// The group's exposure and gain that replaced `own`. A tracker that stayed on still has them.
    #[serde(default)]
    pub replaced_by: Option<ScreenExposurePreset>,
    /// An exposure and gain that were sent to the tracker and not confirmed. It may have taken
    /// them all the same.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unconfirmed: Option<ScreenExposurePreset>,
    /// Files from when each tracker chose its group and saved an exposure for it have this.
    /// Reading one moves it to the groups.
    #[serde(default, rename = "presets", skip_serializing)]
    old_presets: Option<Vec<GroupPreset>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Deserialize)]
struct GroupPreset {
    group: ScreenGroupId,
    preset: ScreenExposurePreset,
}

/// Which screens are together and where the trackers are, to undo a change to either.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Arrangement {
    groups: Vec<ScreenGroup>,
    start: Option<ScreenGroupId>,
    trackers: BTreeMap<[u8; 6], Place>,
}

/// A tracker's group and the screens someone chose for it.
type Place = (Option<ScreenGroupId>, Vec<ScreenId>);

impl TrackerGroups {
    pub fn new(uuid: [u8; 6]) -> Self {
        Self {
            uuid,
            group: None,
            screens: Vec::new(),
            exposure: ExposureMode::default(),
            own: None,
            replaced_by: None,
            unconfirmed: None,
            old_presets: None,
        }
    }

    /// Takes in what the tracker reports before a group's exposure is applied. A tracker that
    /// stayed on still reports the group's from last time, which says nothing about its own. So
    /// does what was sent to it without an answer.
    pub fn note_own(&mut self, reported: ScreenExposurePreset) {
        if self.own.is_none() || ![self.replaced_by, self.unconfirmed].contains(&Some(reported)) {
            self.own = Some(reported);
        }
    }

    /// Takes in that the tracker now has this exposure of a group, or its own.
    pub fn note_replaced_by(&mut self, group: Option<ScreenExposurePreset>) {
        self.replaced_by = group;
        self.unconfirmed = None;
    }

    /// Whether the tracker can have an exposure that isn't its own.
    pub const fn is_replaced(&self) -> bool {
        self.replaced_by.is_some() || self.unconfirmed.is_some()
    }
}

/// Every group, and which one each tracker is in.
///
/// The saved list can be behind the calibrated screens. [`Self::keep_up`] brings it in line, and
/// [`Self::resolved`] shows how it would be then.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ScreenGroups {
    #[serde(default)]
    groups: Vec<ScreenGroup>,
    /// The group that every tracker was last in together. A tracker that nobody moved is there.
    /// `None` is the first group with a screen.
    #[serde(default, rename = "active")]
    start: Option<ScreenGroupId>,
    /// Earlier versions give out this id next. Odyssey no longer adds groups with such ids.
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
    ungrouped: Vec<ScreenId>,
    /// What a group had before its screens got markers with another power, in case the earlier
    /// calibration is put back.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    earlier_exposures: Vec<(MarkerPower, ScreenExposurePreset)>,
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
            earlier_exposures: Vec::new(),
        }
    }

    /// The groups as they apply to the calibrated `screens`, without screens that have no
    /// calibration. Leaves out a group that has neither a name nor a screen.
    pub fn resolved(&self, screens: &CalibratedScreens) -> Vec<ScreenGroup> {
        let mut groups = self.settled(screens).groups;
        for group in &mut groups {
            group.screens = members(group, screens);
            group.screens.retain(|id| screens.power(*id).is_some());
        }
        groups.retain(|group| !group.name.is_empty() || !group.screens.is_empty());
        groups
    }

    /// This, brought in line with `screens`.
    #[must_use]
    pub fn settled(&self, screens: &CalibratedScreens) -> Self {
        let mut settled = self.clone();
        settled.keep_up(screens);
        settled
    }

    /// Puts screens together that a tracker can use without being moved, and takes apart those that
    /// no longer go together. A tracker stays on the screens it was on. Also remembers where
    /// trackers start, so that later calibrations can't move them.
    ///
    /// A screen without a calibration keeps its place, because its file may only be unreadable.
    pub fn keep_up(&mut self, screens: &CalibratedScreens) {
        if screens.is_empty() {
            return;
        }
        if !self.separate {
            self.keep_shared_screens(screens);
        }
        self.follow_new_markers(screens);
        self.fill_in_exposures();
        let before = self.groups.clone();
        self.take_apart(screens);
        self.place_loose_screens(screens, &before);
        self.join_groups(screens);
        for old in before {
            if self.groups.iter().all(|group| group.id != old.id) {
                let to = old
                    .screens
                    .iter()
                    .find_map(|id| self.group_with(*id, screens));
                self.redirect(old.id, to);
            }
        }
        if self.start.is_none() {
            let usable = |group: &&ScreenGroup| {
                let mut members = members(group, screens).into_iter();
                members.any(|id| screens.power(id).is_some())
            };
            self.start = self.groups.iter().find(usable).map(|group| group.id);
        }
    }

    /// The look-alikes that would go together if a tracker could tell them apart: those that Odyssey
    /// places, unless their exposure differs, and those that someone put in one group. The first of
    /// each pair stays. None matter while someone chose the screens of every tracker.
    pub fn kept_apart(&self, screens: &CalibratedScreens) -> Vec<(ScreenId, ScreenId)> {
        let chosen = |tracker: &TrackerGroups| !tracker.screens.is_empty();
        if !self.trackers.is_empty() && self.trackers.iter().all(chosen) {
            return Vec::new();
        }
        let made = |id: ScreenId| {
            let mut groups = self.groups.iter().filter(|group| !group.is_automatic());
            groups
                .find(|group| group.screens.contains(&id))
                .map(|group| group.id)
        };
        let exposure = |id: ScreenId| {
            let own = self.group_with(id, screens)?;
            let mut groups = self.groups.iter();
            groups.find(|group| group.id == own)?.exposure
        };
        let look_alikes = screens.look_alikes().iter().copied();
        look_alikes
            .filter(|(a, b)| match (made(*a), made(*b)) {
                (None, None) => exposure(*a).zip(exposure(*b)).is_none_or(|(a, b)| a == b),
                (a, b) => a == b,
            })
            .collect()
    }

    /// A group whose screens all have markers with another power now goes along with them. Its
    /// exposure was right for the old ones.
    fn follow_new_markers(&mut self, screens: &CalibratedScreens) {
        for index in 0..self.groups.len() {
            let group = &self.groups[index];
            let mut powers = group.screens.iter().filter_map(|id| screens.power(*id));
            let Some(power) = powers.next().filter(|power| {
                *power != group.marker_power && powers.all(|other| other == *power)
            }) else {
                continue;
            };
            let old = (group.marker_power, group.exposure);
            if let (before, Some(exposure)) = old {
                self.earlier_exposures.retain(|(power, _)| *power != before);
                self.earlier_exposures.push((before, exposure));
            }
            self.groups[index].marker_power = power;
            self.groups[index].exposure = None;
            self.groups[index].exposure = self.usual_exposure(power);
        }
    }

    /// Groups from before there was a default for their markers have no exposure. They get one now.
    fn fill_in_exposures(&mut self) {
        for index in 0..self.groups.len() {
            let ScreenGroup {
                marker_power,
                exposure,
                ..
            } = self.groups[index];
            if exposure.is_none() && default_exposure(marker_power).is_some() {
                self.groups[index].exposure = self.usual_exposure(marker_power);
            }
        }
    }

    /// Takes screens out of the groups that Odyssey made when they don't fit in any more, or are in
    /// another group.
    fn take_apart(&mut self, screens: &CalibratedScreens) {
        let mut placed: Vec<ScreenId> = self
            .groups
            .iter()
            .filter(|group| !group.is_automatic())
            .flat_map(|group| members(group, screens))
            .collect();
        for group in self.groups.iter_mut().filter(|group| group.is_automatic()) {
            group.name.clear();
            group.screens = members(group, screens);
            group.screens.retain(|id| !placed.contains(id));
            placed.extend(&group.screens);
        }
        self.groups
            .retain(|group| !group.is_automatic() || !group.screens.is_empty());
    }

    /// Gives each screen that is in no group its own.
    fn place_loose_screens(&mut self, screens: &CalibratedScreens, before: &[ScreenGroup]) {
        for (screen, power) in screens.iter() {
            if self.group_with(*screen, screens).is_some() {
                continue;
            }
            // A screen that left a group keeps its exposure.
            let exposure = before
                .iter()
                .filter(|group| group.marker_power == *power && group.screens.contains(screen))
                .find_map(|group| group.exposure)
                .or_else(|| self.usual_exposure(*power));
            let own = self.own_group(*screen, *power, exposure);
            self.groups.push(own);
        }
    }

    /// Joins the groups that Odyssey made as far as their screens go together.
    fn join_groups(&mut self, screens: &CalibratedScreens) {
        let mut index = 0;
        while index < self.groups.len() {
            let mut other = index + 1;
            while other < self.groups.len() {
                if !go_together(&self.groups[index], &self.groups[other], screens) {
                    other += 1;
                    continue;
                }
                let joined = self.groups.remove(other);
                let group = &mut self.groups[index];
                group.exposure = group.exposure.or(joined.exposure);
                group.screens = sorted(
                    group
                        .screens
                        .iter()
                        .copied()
                        .chain(joined.screens)
                        .collect(),
                );
            }
            index += 1;
        }
    }

    /// The first group with this screen.
    fn group_with(&self, screen: ScreenId, screens: &CalibratedScreens) -> Option<ScreenGroupId> {
        self.groups
            .iter()
            .find(|group| members(group, screens).contains(&screen))
            .map(|group| group.id)
    }

    /// The exposure that a screen with these markers starts with: that of the first group with the
    /// same, or else the default.
    fn usual_exposure(&self, power: MarkerPower) -> Option<ScreenExposurePreset> {
        let earlier = self
            .earlier_exposures
            .iter()
            .find(|(earlier, _)| *earlier == power);
        self.groups
            .iter()
            .filter(|group| group.marker_power == power)
            .find_map(|group| group.exposure)
            .or(earlier.map(|(_, exposure)| *exposure))
            .or(default_exposure(power))
    }

    fn own_group(
        &self,
        screen: ScreenId,
        marker_power: MarkerPower,
        exposure: Option<ScreenExposurePreset>,
    ) -> ScreenGroup {
        let mut id = ScreenGroupId(FIRST_OWN_GROUP + u32::from(screen));
        while self.groups.iter().any(|group| group.id == id) {
            id.0 += OWN_GROUP_STEP;
        }
        ScreenGroup {
            id,
            name: String::new(),
            marker_power,
            screens: vec![screen],
            exposure,
        }
    }

    /// Keeps the screens together that shared a group in a file from before Odyssey compared them.
    /// Screens with the same marker power did, unless someone had taken them out. Groups that Odyssey
    /// named by their marker power lose that name.
    fn keep_shared_screens(&mut self, screens: &CalibratedScreens) {
        for (power, id) in [
            (MarkerPower::Low, LOW_POWER_GROUP),
            (MarkerPower::High, HIGH_POWER_GROUP),
        ] {
            let loose: Vec<ScreenId> = screens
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

    /// Lets Odyssey decide again where the screens of a group go that someone made. Its trackers
    /// stay on its first screen.
    ///
    /// # Errors
    ///
    /// Returns an error if nobody made this group, or it is gone.
    pub fn remove_group(
        &mut self,
        id: ScreenGroupId,
        screens: &CalibratedScreens,
    ) -> Result<(), ScreenGroupError> {
        self.keep_up(screens);
        let index = self
            .groups
            .iter()
            .position(|group| group.id == id && !group.is_automatic())
            .ok_or(ScreenGroupError::NotFound)?;
        let removed = self.groups.remove(index);
        let loose: Vec<ScreenId> = members(&removed, screens)
            .into_iter()
            .filter(|screen| self.group_with(*screen, screens).is_none())
            .collect();
        for (place, screen) in loose.into_iter().enumerate() {
            let own = self.own_group(screen, removed.marker_power, removed.exposure);
            self.groups.insert(index + place, own);
        }
        let to = removed
            .screens
            .iter()
            .filter(|screen| screens.power(**screen).is_some())
            .find_map(|screen| self.group_with(*screen, screens));
        self.redirect(id, to);
        self.keep_up(screens);
        Ok(())
    }

    /// Sends the trackers of a group that is gone to another one.
    fn redirect(&mut self, from: ScreenGroupId, to: Option<ScreenGroupId>) {
        if self.start == Some(from) {
            self.start = to;
        }
        for tracker in &mut self.trackers {
            if tracker.group == Some(from) {
                tracker.group = to;
            }
        }
    }

    /// Moves every tracker to `id`, connected or not. New trackers start there too. They use all of
    /// its screens then, whatever someone chose before.
    ///
    /// # Errors
    ///
    /// Returns an error if the group doesn't exist or has no screen.
    pub fn move_all(
        &mut self,
        id: ScreenGroupId,
        screens: &CalibratedScreens,
    ) -> Result<(), ScreenGroupError> {
        self.keep_up(screens);
        self.check_usable(id, screens)?;
        self.start = Some(id);
        for tracker in &mut self.trackers {
            tracker.group = None;
            tracker.screens.clear();
        }
        Ok(())
    }

    /// Moves some trackers to `id`, where they use every screen. New trackers start there once every
    /// known tracker is there.
    ///
    /// # Errors
    ///
    /// Returns an error if the group doesn't exist or has no screen.
    pub fn move_trackers(
        &mut self,
        uuids: &[[u8; 6]],
        id: ScreenGroupId,
        screens: &CalibratedScreens,
    ) -> Result<(), ScreenGroupError> {
        self.keep_up(screens);
        self.check_usable(id, screens)?;
        for uuid in uuids {
            self.edit_tracker(*uuid, |tracker| {
                tracker.group = Some(id);
                tracker.screens.clear();
            });
        }
        if self
            .trackers
            .iter()
            .all(|tracker| tracker.screens.is_empty() && tracker.group.or(self.start) == Some(id))
        {
            self.move_all(id, screens)?;
        }
        Ok(())
    }

    /// Has some trackers use only `chosen`. With none, they use every screen of the group they are
    /// in again.
    ///
    /// # Errors
    ///
    /// Returns an error if one of the screens isn't calibrated, or a tracker can't use them
    /// together.
    pub fn choose_screens(
        &mut self,
        uuids: &[[u8; 6]],
        chosen: &[ScreenId],
        screens: &CalibratedScreens,
    ) -> Result<(), ScreenGroupError> {
        self.keep_up(screens);
        let chosen = sorted(chosen.to_vec());
        for (index, id) in chosen.iter().enumerate() {
            let group = self.on(*id, screens).ok_or(ScreenGroupError::NotFound)?;
            for other in &chosen[..index] {
                let other_group = self.on(*other, screens).ok_or(ScreenGroupError::NotFound)?;
                if screens.alike(*id, *other) {
                    return Err(ScreenGroupError::LookAlike);
                }
                if !same_exposure(group, other_group) {
                    return Err(ScreenGroupError::DifferentExposure);
                }
            }
        }
        // It stays near its screens when it goes back to all of them.
        let near = chosen.first().and_then(|id| self.group_with(*id, screens));
        for uuid in uuids {
            self.edit_tracker(*uuid, |tracker| {
                tracker.group = near.or(tracker.group);
                tracker.screens.clone_from(&chosen);
            });
        }
        Ok(())
    }

    /// The group of a calibrated screen.
    fn on(&self, screen: ScreenId, screens: &CalibratedScreens) -> Option<&ScreenGroup> {
        screens.power(screen)?;
        let id = self.group_with(screen, screens)?;
        self.groups.iter().find(|group| group.id == id)
    }

    /// The screens that someone chose for a tracker, as a group of their own. Leaves out those that
    /// it can't use together with the first any more. `None` when none are chosen or calibrated.
    pub fn chosen(&self, uuid: [u8; 6], screens: &CalibratedScreens) -> Option<ScreenGroup> {
        let mut usable: Option<ScreenGroup> = None;
        for id in &self.tracker(uuid)?.screens {
            let Some(group) = self.on(*id, screens) else {
                continue;
            };
            let made = usable.get_or_insert_with(|| ScreenGroup {
                id: ScreenGroupId(CHOSEN_SCREENS),
                name: String::new(),
                screens: Vec::new(),
                ..group.clone()
            });
            if same_exposure(made, group)
                && !made.screens.iter().any(|other| screens.alike(*id, *other))
            {
                made.id = made.id.choosing(*id);
                made.screens.push(*id);
                made.exposure = made.exposure.or(group.exposure);
            }
        }
        usable
    }

    fn check_usable(
        &self,
        id: ScreenGroupId,
        screens: &CalibratedScreens,
    ) -> Result<(), ScreenGroupError> {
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
    pub const fn start(&self) -> Option<ScreenGroupId> {
        self.start
    }

    /// The group a tracker is in. It can be gone or without a screen.
    pub fn group_of(&self, uuid: [u8; 6]) -> Option<ScreenGroupId> {
        self.tracker(uuid)
            .and_then(|tracker| tracker.group)
            .or(self.start)
    }

    /// Sets the exposure and gain of every tracker that takes them from this group. Screens that
    /// only had another exposure join it. For the screens of [`Self::chosen`], it is that of the
    /// groups they are in.
    ///
    /// # Errors
    ///
    /// Returns an error if the group doesn't exist.
    pub fn set_exposure(
        &mut self,
        id: ScreenGroupId,
        exposure: ScreenExposurePreset,
        screens: &CalibratedScreens,
    ) -> Result<(), ScreenGroupError> {
        self.keep_up(screens);
        let ids: Vec<ScreenGroupId> = if id.is_chosen() {
            ScreenId::all()
                .filter(|screen| id.has_chosen(*screen))
                .filter_map(|screen| self.group_with(screen, screens))
                .collect()
        } else {
            vec![id]
        };
        let mut found = false;
        for group in self
            .groups
            .iter_mut()
            .filter(|group| ids.contains(&group.id))
        {
            group.exposure = Some(exposure);
            found = true;
        }
        if !found {
            return Err(ScreenGroupError::NotFound);
        }
        self.keep_up(screens);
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
                .map(|tracker| (tracker.uuid, (tracker.group, tracker.screens.clone())))
                .filter(|(_, place)| *place != Place::default())
                .collect(),
        }
    }

    /// Puts the screens and trackers back where they were. What a tracker remembers about its
    /// exposure stays.
    pub fn put_back(&mut self, before: &Arrangement) {
        self.groups.clone_from(&before.groups);
        self.start = before.start;
        for tracker in &mut self.trackers {
            let place = before.trackers.get(&tracker.uuid).cloned();
            (tracker.group, tracker.screens) = place.unwrap_or_default();
        }
    }

    pub fn tracker(&self, uuid: [u8; 6]) -> Option<&TrackerGroups> {
        self.trackers.iter().find(|tracker| tracker.uuid == uuid)
    }

    pub fn set_tracker(&mut self, tracker: TrackerGroups) {
        self.trackers.retain(|saved| saved.uuid != tracker.uuid);
        self.trackers.push(tracker);
    }

    /// Changes what is remembered about a tracker, also one that never was here.
    pub fn edit_tracker(&mut self, uuid: [u8; 6], edit: impl FnOnce(&mut TrackerGroups)) {
        if let Some(tracker) = self.trackers.iter_mut().find(|saved| saved.uuid == uuid) {
            edit(tracker);
        } else {
            let mut tracker = TrackerGroups::new(uuid);
            edit(&mut tracker);
            self.trackers.push(tracker);
        }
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
            let users = |group: &ScreenGroupId| {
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
    fn old_group(&mut self, id: ScreenGroupId) -> Option<&mut ScreenGroup> {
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

/// What trackers use on a screen with these markers until someone sets something else. `None` leaves
/// each tracker on its own exposure. High-power markers are too bright for that one.
const fn default_exposure(power: MarkerPower) -> Option<ScreenExposurePreset> {
    match power {
        MarkerPower::Low => None,
        MarkerPower::High => Some(ScreenExposurePreset {
            exposure_us: 500,
            gain: 1,
        }),
    }
}

/// The screens of a group that go together: those with its marker power that don't look like an
/// earlier one.
fn members(group: &ScreenGroup, screens: &CalibratedScreens) -> Vec<ScreenId> {
    let mut members: Vec<ScreenId> = Vec::new();
    for id in &group.screens {
        let fits = screens
            .power(*id)
            .is_none_or(|power| power == group.marker_power);
        if fits && !members.iter().any(|member| screens.alike(*member, *id)) {
            members.push(*id);
        }
    }
    members
}

/// Whether a tracker sees the markers of both groups with one exposure.
fn same_exposure(a: &ScreenGroup, b: &ScreenGroup) -> bool {
    a.marker_power == b.marker_power && a.exposure.zip(b.exposure).is_none_or(|(a, b)| a == b)
}

/// Whether one tracker can use the screens of both groups. Only for groups that Odyssey made.
fn go_together(a: &ScreenGroup, b: &ScreenGroup, screens: &CalibratedScreens) -> bool {
    let known = |group: &ScreenGroup| group.screens.iter().any(|id| screens.power(*id).is_some());
    a.is_automatic()
        && b.is_automatic()
        && same_exposure(a, b)
        && known(a)
        && known(b)
        && !a
            .screens
            .iter()
            .any(|a| b.screens.iter().any(|b| screens.alike(*a, *b)))
}

fn sorted(mut ids: Vec<ScreenId>) -> Vec<ScreenId> {
    ids.sort_unstable();
    ids.dedup();
    ids
}

/// What a group of these screens is called while it has no name.
pub fn screens_label(screens: &[ScreenId]) -> String {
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
    const BRIGHT: ScreenExposurePreset = ScreenExposurePreset {
        exposure_us: 900,
        gain: 2,
    };

    /// What a screen with high-power markers starts with.
    const HIGH_POWER_START: Option<ScreenExposurePreset> = Some(ScreenExposurePreset {
        exposure_us: 500,
        gain: 1,
    });

    /// The group that Odyssey makes for a screen.
    const fn own(screen: u8) -> ScreenGroupId {
        ScreenGroupId(FIRST_OWN_GROUP + screen as u32)
    }

    fn ids(screens: &[u8]) -> Vec<ScreenId> {
        screens.iter().copied().map(ScreenId::new).collect()
    }

    fn pairs(look_alikes: &[(u8, u8)]) -> Vec<(ScreenId, ScreenId)> {
        let pairs = look_alikes.iter();
        pairs
            .map(|(a, b)| (ScreenId::new(*a), ScreenId::new(*b)))
            .collect()
    }

    /// Screens that a tracker can tell apart, apart from the pairs that `look_alikes` names.
    fn screens(powers: &[(u8, MarkerPower)], look_alikes: &[(u8, u8)]) -> CalibratedScreens {
        let powers = powers
            .iter()
            .map(|(id, power)| (ScreenId::new(*id), *power));
        CalibratedScreens::new(powers.collect(), pairs(look_alikes))
    }

    fn shown(groups: &ScreenGroups, screens: &CalibratedScreens) -> Vec<(String, Vec<ScreenId>)> {
        groups
            .resolved(screens)
            .into_iter()
            .map(|group| (group.label(), group.screens))
            .collect()
    }

    fn list(groups: &[(&str, &[u8])]) -> Vec<(String, Vec<ScreenId>)> {
        groups
            .iter()
            .map(|(name, screens)| ((*name).to_owned(), ids(screens)))
            .collect()
    }

    /// Groups that know about `screens`, as the hub keeps them.
    fn kept(screens: &CalibratedScreens) -> ScreenGroups {
        let mut groups = ScreenGroups::default();
        groups.keep_up(screens);
        groups
    }

    /// The same, with a group that someone made in an earlier version.
    fn with_made(id: u32, name: &str, members: &[u8], screens: &CalibratedScreens) -> ScreenGroups {
        let mut groups = ScreenGroups::default();
        groups.groups.push(ScreenGroup {
            id: ScreenGroupId(id),
            name: name.to_owned(),
            marker_power: LOW,
            screens: ids(members),
            exposure: None,
        });
        groups.keep_up(screens);
        groups
    }

    #[test]
    fn screens_go_together_when_a_tracker_can_use_both() {
        let groups = ScreenGroups::default();
        assert_eq!(groups.resolved(&CalibratedScreens::default()), []);
        let mixed = screens(&[(0, HIGH), (1, LOW), (2, HIGH), (3, LOW), (4, LOW)], &[]);
        assert_eq!(
            shown(&groups, &mixed),
            list(&[
                ("Screens 1 and 3", &[0, 2]),
                ("Screens 2, 4 and 5", &[1, 3, 4])
            ])
        );
        // Saving them changes nothing that anyone sees.
        assert_eq!(kept(&mixed).resolved(&mixed), groups.resolved(&mixed));
        assert_eq!(kept(&mixed).settled(&mixed), kept(&mixed));
    }

    #[test]
    fn high_power_screens_start_with_a_short_exposure() {
        let exposures = |groups: &ScreenGroups, screens: &CalibratedScreens| -> Vec<_> {
            let groups = groups.resolved(screens).into_iter();
            groups.map(|group| group.exposure).collect()
        };
        let two = screens(&[(0, LOW), (1, HIGH)], &[]);
        let mut groups = kept(&two);
        assert_eq!(exposures(&groups, &two), [None, HIGH_POWER_START]);

        // Saved before there was a default.
        for group in &mut groups.groups {
            group.exposure = None;
        }
        assert_eq!(exposures(&groups, &two), [None, HIGH_POWER_START]);

        // What someone set stays, and is what the next such screen starts with.
        groups.set_exposure(own(1), PRESET, &two).unwrap();
        let alike = screens(&[(0, LOW), (1, HIGH), (2, HIGH)], &[(1, 2)]);
        groups.keep_up(&alike);
        assert_eq!(
            exposures(&groups, &alike),
            [None, Some(PRESET), Some(PRESET)]
        );
    }

    #[test]
    fn look_alikes_never_go_together() {
        let powers = [(0, LOW), (1, LOW), (2, LOW)];
        let alike = screens(&powers, &[(0, 1)]);
        let mut groups = kept(&alike);
        assert_eq!(
            shown(&groups, &alike),
            list(&[("Screens 1 and 3", &[0, 2]), ("Screen 2", &[1])])
        );
        groups.move_trackers(&[UUID], own(1), &alike).unwrap();

        // Moving a marker and calibrating again brings them together, and the tracker keeps its
        // screen.
        let different = screens(&powers, &[]);
        groups.keep_up(&different);
        assert_eq!(
            shown(&groups, &different),
            list(&[("Screens 1, 2 and 3", &[0, 1, 2])])
        );
        assert_eq!(groups.group_of(UUID), Some(own(0)));

        // The other way around, trackers stay on the first of the two.
        groups.keep_up(&alike);
        assert_eq!(
            shown(&groups, &alike),
            list(&[("Screens 1 and 3", &[0, 2]), ("Screen 2", &[1])])
        );
        assert_eq!(groups.group_of(UUID), Some(own(0)));
    }

    #[test]
    fn look_alikes_only_matter_where_one_tracker_would_use_both() {
        let alike = screens(&[(0, LOW), (1, LOW)], &[(0, 1)]);
        let mut groups = kept(&alike);
        assert_eq!(groups.kept_apart(&alike), pairs(&[(0, 1)]));
        groups.set_exposure(own(0), PRESET, &alike).unwrap();
        assert_eq!(groups.kept_apart(&alike), pairs(&[(0, 1)]));
        // With another exposure, a tracker couldn't use both anyway.
        groups.set_exposure(own(1), BRIGHT, &alike).unwrap();
        assert_eq!(groups.kept_apart(&alike), pairs(&[]));
        groups.set_exposure(own(1), PRESET, &alike).unwrap();
        assert_eq!(groups.kept_apart(&alike), pairs(&[(0, 1)]));
    }

    #[test]
    fn a_tracker_can_have_its_own_screens() {
        // The third looks like the first, so those two are never together.
        let four = screens(&[(0, LOW), (1, LOW), (2, LOW), (3, HIGH)], &[(0, 2)]);
        let mut groups = kept(&four);
        groups.set_tracker(TrackerGroups::new(UUID));
        groups.set_tracker(TrackerGroups::new(OTHER));
        let cards = shown(&groups, &four);
        let before = groups.arrangement();
        let chosen = |groups: &ScreenGroups| groups.chosen(UUID, &four).map(|on| on.screens);

        groups
            .choose_screens(&[UUID], &ids(&[2, 1]), &four)
            .unwrap();
        assert_eq!(chosen(&groups), Some(ids(&[1, 2])));
        // Nobody else loses a screen.
        assert_eq!(shown(&groups, &four), cards);
        assert_eq!(groups.chosen(OTHER, &four), None);

        for (pick, why) in [
            (&[0, 2][..], ScreenGroupError::LookAlike),
            (&[0, 3], ScreenGroupError::DifferentExposure),
            (&[0, 5], ScreenGroupError::NotFound),
        ] {
            assert_eq!(groups.choose_screens(&[UUID], &ids(pick), &four), Err(why));
        }

        // Its exposure is that of the groups its screens are in.
        let id = groups.chosen(UUID, &four).unwrap().id;
        groups.set_exposure(id, PRESET, &four).unwrap();
        assert_eq!(groups.chosen(UUID, &four).unwrap().exposure, Some(PRESET));
        let shared: Vec<_> = groups
            .resolved(&four)
            .iter()
            .map(|group| group.exposure)
            .collect();
        assert_eq!(shared, [Some(PRESET), Some(PRESET), HIGH_POWER_START]);
        // When they differ later, it keeps the first of its screens.
        groups.set_exposure(own(2), BRIGHT, &four).unwrap();
        assert_eq!(chosen(&groups), Some(ids(&[1])));

        // Without a choice, it uses all of them again. A move does that too.
        groups.choose_screens(&[UUID], &ids(&[]), &four).unwrap();
        assert_eq!(chosen(&groups), None);
        assert_eq!(groups.group_of(UUID), Some(own(0)));
        groups.choose_screens(&[UUID], &ids(&[3]), &four).unwrap();
        groups.move_trackers(&[UUID], own(2), &four).unwrap();
        assert_eq!(chosen(&groups), None);
        groups.choose_screens(&[UUID], &ids(&[3]), &four).unwrap();
        groups.put_back(&before);
        assert_eq!(chosen(&groups), None);
    }

    #[test]
    fn look_alikes_are_fine_when_every_tracker_has_its_own_screens() {
        let alike = screens(&[(0, LOW), (1, LOW)], &[(0, 1)]);
        let mut groups = kept(&alike);
        groups.set_tracker(TrackerGroups::new(OTHER));
        groups.choose_screens(&[UUID], &ids(&[1]), &alike).unwrap();
        assert_eq!(groups.kept_apart(&alike), pairs(&[(0, 1)]));
        groups.choose_screens(&[OTHER], &ids(&[0]), &alike).unwrap();
        assert_eq!(groups.kept_apart(&alike), pairs(&[]));
    }

    #[test]
    fn six_look_alikes_get_six_groups() {
        let powers: Vec<(u8, MarkerPower)> = (0..6).map(|id| (id, LOW)).collect();
        let pairs: Vec<(u8, u8)> = (0..6)
            .flat_map(|a| (a + 1..6).map(move |b| (a, b)))
            .collect();
        assert_eq!(
            shown(&kept(&screens(&powers, &pairs)), &screens(&powers, &pairs)).len(),
            6
        );
        assert_eq!(
            shown(&kept(&screens(&powers, &[])), &screens(&powers, &[])).len(),
            1
        );
    }

    #[test]
    fn a_new_calibration_moves_no_tracker() {
        let mut groups = kept(&screens(&[(1, LOW)], &[]));
        assert_eq!(groups.group_of(UUID), Some(own(1)));
        let both = screens(&[(0, HIGH), (1, LOW)], &[]);
        groups.keep_up(&both);
        assert_eq!(groups.group_of(UUID), Some(own(1)));
        assert_eq!(
            shown(&groups, &both),
            list(&[("Screen 2", &[1]), ("Screen 1", &[0])])
        );
        // One that goes with the first joins it.
        let three = screens(&[(0, HIGH), (1, LOW), (2, LOW)], &[]);
        groups.keep_up(&three);
        assert_eq!(groups.group_of(UUID), Some(own(1)));
        assert_eq!(
            shown(&groups, &three)[0],
            list(&[("Screens 2 and 3", &[1, 2])])[0]
        );
    }

    #[test]
    fn screens_with_different_exposures_stay_apart_until_they_match() {
        let powers = [(0, LOW), (1, LOW), (2, HIGH)];
        let alike = screens(&powers, &[(0, 1)]);
        let mut groups = kept(&alike);
        groups.set_exposure(own(0), PRESET, &alike).unwrap();
        groups.set_exposure(own(1), BRIGHT, &alike).unwrap();
        groups.move_trackers(&[UUID], own(1), &alike).unwrap();
        let different = screens(&powers, &[]);
        groups.keep_up(&different);
        assert_eq!(groups.resolved(&different).len(), 3);

        groups.set_exposure(own(1), PRESET, &different).unwrap();
        assert_eq!(
            shown(&groups, &different),
            list(&[("Screens 1 and 2", &[0, 1]), ("Screen 3", &[2])])
        );
        assert_eq!(groups.group_of(UUID), Some(own(0)));
        let exposures: Vec<_> = groups.groups.iter().map(|group| group.exposure).collect();
        assert_eq!(
            exposures,
            [Some(PRESET), HIGH_POWER_START],
            "other markers need another one"
        );
    }

    #[test]
    fn a_tracker_stays_where_it_was_put_until_it_is_moved() {
        let screens = screens(&[(0, LOW), (1, HIGH), (2, LOW)], &[(0, 2)]);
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
        assert_eq!(groups.move_all(ScreenGroupId(99), &screens), gone);
        assert_eq!(
            groups.move_trackers(&[UUID], ScreenGroupId(99), &screens),
            gone
        );
        assert_eq!(
            groups.set_exposure(ScreenGroupId(99), PRESET, &screens),
            gone
        );
        assert_eq!(groups, before, "a refused change does nothing");
    }

    #[test]
    fn a_group_that_someone_made_stays_until_they_let_odyssey_decide() {
        let four = screens(&[(0, LOW), (1, LOW), (2, LOW), (3, LOW)], &[]);
        let mut groups = with_made(3, "Bay", &[1, 2], &four);
        assert_eq!(
            shown(&groups, &four),
            list(&[("Bay", &[1, 2]), ("Screens 1 and 4", &[0, 3])])
        );
        groups
            .move_trackers(&[UUID], ScreenGroupId(3), &four)
            .unwrap();
        assert_eq!(
            groups.remove_group(own(0), &four),
            Err(ScreenGroupError::NotFound),
            "Odyssey made that one"
        );
        groups.remove_group(ScreenGroupId(3), &four).unwrap();
        assert_eq!(
            shown(&groups, &four),
            list(&[("Screens 1, 2, 3 and 4", &[0, 1, 2, 3])])
        );
        assert_eq!(groups.group_of(UUID), Some(groups.groups[0].id));
        assert_eq!(
            groups.group_of(OTHER),
            groups.group_of(UUID),
            "and new ones"
        );
    }

    #[test]
    fn a_group_that_someone_made_leaves_out_look_alikes() {
        let powers = [(0, LOW), (1, LOW), (2, LOW)];
        let alike = screens(&powers, &[(0, 1)]);
        let mut groups = with_made(3, "Bay", &[0, 1], &alike);
        assert_eq!(
            shown(&groups, &alike),
            list(&[("Bay", &[0]), ("Screens 2 and 3", &[1, 2])])
        );
        // It takes the screen back once they are different.
        let different = screens(&powers, &[]);
        groups.keep_up(&different);
        assert_eq!(
            shown(&groups, &different),
            list(&[("Bay", &[0, 1]), ("Screen 3", &[2])])
        );
    }

    type Edit = fn(&mut ScreenGroups, &CalibratedScreens);

    #[test]
    fn a_change_can_be_put_back() {
        let screens = screens(&[(0, LOW), (1, LOW), (2, HIGH)], &[]);
        let mut groups = with_made(3, "Bay", &[1], &screens);
        groups.set_tracker(TrackerGroups::new(OTHER));
        groups
            .move_trackers(&[UUID], ScreenGroupId(3), &screens)
            .unwrap();
        let start = groups.clone();

        let edits: [Edit; 2] = [
            |groups, screens| groups.move_all(own(2), screens).unwrap(),
            |groups, screens| groups.remove_group(ScreenGroupId(3), screens).unwrap(),
        ];
        for edit in edits {
            let mut groups = start.clone();
            edit(&mut groups, &screens);
            assert_ne!(groups.arrangement(), start.arrangement());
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
        let screens = screens(&[(0, LOW)], &[]);
        groups.keep_up(&screens);
        assert_eq!(
            shown(&groups, &screens),
            list(&[("Bright room", &[0]), ("Dark room", &[0])])
        );
        // The screen is still in the other one, so it needs no group of its own.
        groups.remove_group(ScreenGroupId(4), &screens).unwrap();
        assert_eq!(shown(&groups, &screens), list(&[("Bright room", &[0])]));
        assert_eq!(groups.group_of(UUID), Some(ScreenGroupId(3)));
    }

    #[test]
    fn a_screen_calibrated_with_other_markers_leaves_the_others() {
        let low = screens(&[(0, LOW), (1, LOW)], &[]);
        let rewired = screens(&[(0, LOW), (1, HIGH)], &[]);
        for (mut groups, name, id) in [
            (with_made(3, "Bay", &[0, 1], &low), "Bay", ScreenGroupId(3)),
            (kept(&low), "Screen 1", own(0)),
        ] {
            let together = shown(&groups, &low);
            groups.set_exposure(id, PRESET, &low).unwrap();
            groups.keep_up(&rewired);
            assert_eq!(
                shown(&groups, &rewired),
                list(&[(name, &[0]), ("Screen 2", &[1])])
            );
            assert_eq!(groups.resolved(&rewired)[1].exposure, HIGH_POWER_START);
            groups.move_trackers(&[UUID], own(1), &rewired).unwrap();
            // Putting the earlier calibration back puts the screen back too, and its tracker.
            groups.keep_up(&low);
            assert_eq!(shown(&groups, &low), together);
            assert_eq!(groups.group_of(UUID), Some(id));
        }
    }

    #[test]
    fn a_screen_on_its_own_keeps_its_trackers_when_its_markers_change() {
        let low = screens(&[(1, LOW)], &[]);
        let mut groups = kept(&low);
        groups.set_exposure(own(1), PRESET, &low).unwrap();
        for (power, exposure) in [(HIGH, HIGH_POWER_START), (LOW, Some(PRESET))] {
            let rewired = screens(&[(1, power)], &[]);
            groups.keep_up(&rewired);
            let [group] = &*groups.resolved(&rewired) else {
                panic!("one screen is one group");
            };
            assert_eq!(
                (group.id, group.marker_power, group.exposure),
                (own(1), power, exposure)
            );
            assert_eq!(groups.group_of(UUID), Some(own(1)));
        }
    }

    #[test]
    fn an_unreadable_calibration_keeps_its_place() {
        let both = screens(&[(0, LOW), (1, LOW)], &[]);
        for start in [kept(&both), with_made(3, "Bay", &[0, 1], &both)] {
            let mut groups = start.clone();
            groups.keep_up(&screens(&[(1, LOW)], &[]));
            assert_eq!(shown(&groups, &screens(&[(1, LOW)], &[]))[0].1, ids(&[1]));
            assert_eq!(groups, start);
        }
    }

    #[test]
    fn a_refused_move_says_why() {
        let screens = screens(&[(0, LOW)], &[]);
        let mut groups = with_made(3, "Empty", &[], &screens);
        for (id, want) in [
            (ScreenGroupId(3), ScreenGroupError::NoScreen),
            (ScreenGroupId(99), ScreenGroupError::NotFound),
        ] {
            assert_eq!(groups.move_all(id, &screens), Err(want));
            assert_eq!(groups.move_trackers(&[UUID], id, &screens), Err(want));
        }
    }

    #[test]
    fn screens_that_shared_a_group_stay_together_after_an_update() {
        let screens = screens(&[(0, LOW), (1, LOW), (2, HIGH), (3, LOW)], &[(0, 1)]);
        // Nobody had saved anything about groups.
        let mut groups = ScreenGroups::from_older_file();
        groups.keep_up(&screens);
        assert_eq!(
            shown(&groups, &screens),
            list(&[
                ("Screens 1 and 4", &[0, 3]),
                ("Screen 3", &[2]),
                ("Screen 2", &[1])
            ])
        );

        let mut groups: ScreenGroups = json5::from_str(
            r#"{ next_id: 4, ungrouped: [3], active: 3, groups: [
                { id: 1, name: "Low power", marker_power: "low", screens: [0] },
                { id: 3, name: "Hall", marker_power: "high", screens: [] },
            ] }"#,
        )
        .unwrap();
        // Reading and saving the file before any screen is known loses nothing.
        groups.keep_up(&CalibratedScreens::default());
        let saved = serde_json::to_string(&groups).unwrap();
        let mut groups: ScreenGroups = json5::from_str(&saved).unwrap();
        groups.keep_up(&screens);
        assert_eq!(
            shown(&groups, &screens),
            list(&[
                ("Screens 1 and 4", &[0, 3]),
                ("Hall", &[2]),
                ("Screen 2", &[1])
            ])
        );
        assert_eq!(groups.group_of(UUID), Some(ScreenGroupId(3)));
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
        let screens = screens(&[(0, LOW), (1, HIGH)], &[]);
        groups.keep_up(&screens);
        let resolved = groups.resolved(&screens);
        let used = resolved
            .iter()
            .find(|group| Some(group.id) == groups.group_of(UUID))
            .unwrap();
        assert_eq!(
            (&*used.label(), &*used.screens, used.exposure),
            ("Screen 2", &*ids(&[1]), Some(PRESET))
        );

        // A choice made since then wins.
        let mut newer = TrackerGroups::new(UUID);
        newer.group = Some(ScreenGroupId(1));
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
            [1, 1, 3].map(|id| Some(ScreenGroupId(id)))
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

    #[test]
    fn a_choice_of_screens_makes_an_id_that_says_which() {
        let chosen = ScreenGroupId(CHOSEN_SCREENS).choosing(ScreenId::new(1));
        let chosen = chosen.choosing(ScreenId::new(4));
        assert!(chosen.is_chosen());
        let screens: Vec<_> = ScreenId::all()
            .filter(|id| chosen.has_chosen(*id))
            .collect();
        assert_eq!(screens, ids(&[1, 4]));
        assert!(!own(5).is_chosen() && !own(5).has_chosen(ScreenId::new(0)));
    }
}
