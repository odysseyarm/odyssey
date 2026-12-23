//! The screen groups the hub and every device task share, and the file they are saved in.

use std::sync::Arc;

use odyssey_common::MarkerPower;
use odyssey_hub_common::config::{
    ConfigError, ExposureMode, RemovedGroup, ScreenGroup, ScreenGroupError, ScreenGroups,
    ScreenPower, TrackerGroups, ui_state_update_async,
};
use odyssey_hub_server_interface as wire;
use tokio::sync::{Mutex, watch};

use crate::screen_watch::Calibrations;

/// The one writer of the saved screen groups. Clones share the same groups.
///
/// A change applies at once and is saved afterwards, so a full disk can't leave two trackers with
/// different ideas of what a group holds.
#[derive(Clone, Debug)]
pub(crate) struct ScreenGroupStore {
    groups: watch::Sender<Arc<ScreenGroups>>,
    /// Orders the writes. Each one saves the newest groups.
    saving: Arc<Mutex<()>>,
    /// False keeps the groups in memory, as tests and the tracking regression need.
    persistent: bool,
    /// The group removed last, until it is put back.
    removed: Arc<std::sync::Mutex<Option<RemovedGroup>>>,
}

impl Default for ScreenGroupStore {
    fn default() -> Self {
        Self {
            groups: watch::Sender::new(Arc::default()),
            saving: Arc::default(),
            persistent: false,
            removed: Arc::default(),
        }
    }
}

impl ScreenGroupStore {
    /// Groups read from the UI state file, saved back to it on every change.
    pub(crate) fn saved(groups: ScreenGroups) -> Self {
        Self {
            groups: watch::Sender::new(Arc::new(groups)),
            persistent: true,
            ..Self::default()
        }
    }

    pub(crate) fn current(&self) -> Arc<ScreenGroups> {
        Arc::clone(&self.groups.borrow())
    }

    pub(crate) fn subscribe(&self) -> watch::Receiver<Arc<ScreenGroups>> {
        self.groups.subscribe()
    }

    /// Applies `edit` to the groups. A refused edit changes nothing.
    pub(crate) fn edit<T>(
        &self,
        edit: impl FnOnce(&mut ScreenGroups) -> Result<T, ScreenGroupError>,
    ) -> Result<T, ScreenGroupError> {
        let mut outcome = Err(ScreenGroupError::NotFound);
        self.groups.send_if_modified(|current| {
            let mut next = (**current).clone();
            outcome = edit(&mut next);
            let changed = outcome.is_ok() && next != **current;
            if changed {
                *current = Arc::new(next);
            }
            changed
        });
        outcome
    }

    /// Removes a group and keeps it for [`Self::undo_remove`].
    pub(crate) fn remove(&self, id: u32, screens: &[ScreenPower]) -> Result<(), ScreenGroupError> {
        let removed = self.edit(|groups| groups.remove_group(id, screens))?;
        *self.last_removed() = Some(removed);
        Ok(())
    }

    /// Puts back the group removed last, if it is this one.
    pub(crate) fn undo_remove(
        &self,
        id: u32,
        screens: &[ScreenPower],
    ) -> Result<(), ScreenGroupError> {
        let mut last = self.last_removed();
        let removed = last
            .as_ref()
            .filter(|removed| removed.id() == id)
            .ok_or(ScreenGroupError::NotFound)?;
        self.edit(|groups| groups.put_back_group(removed, screens))?;
        *last = None;
        Ok(())
    }

    fn last_removed(&self) -> std::sync::MutexGuard<'_, Option<RemovedGroup>> {
        self.removed
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Replaces what one tracker remembers about the groups.
    pub(crate) fn set_tracker(&self, tracker: TrackerGroups) {
        self.groups.send_modify(|current| {
            Arc::make_mut(current).set_tracker(tracker);
        });
    }

    /// Writes the newest groups to disk.
    pub(crate) async fn save(&self) -> Result<(), ConfigError> {
        if !self.persistent {
            return Ok(());
        }
        let _order = self.saving.lock().await;
        #[cfg_attr(not(feature = "sim"), expect(unused_mut, reason = "sim edits it"))]
        let mut groups = (*self.current()).clone();
        #[cfg(feature = "sim")]
        groups.retain_trackers(crate::sim::persists);
        ui_state_update_async(move |state| state.screen_groups = groups).await?;
        Ok(())
    }
}

/// The id and marker power of every calibrated screen.
pub(crate) fn screen_powers(screens: &Calibrations) -> Vec<ScreenPower> {
    screens
        .iter()
        .map(|(id, screen)| (*id, screen.marker_power))
        .collect()
}

/// The chosen group, or the first with a screen when that one is gone, has no screen, or nobody
/// chose one.
pub(crate) fn group_in_use(groups: &[ScreenGroup], chosen: Option<u32>) -> Option<&ScreenGroup> {
    let mut usable = groups.iter().filter(|group| !group.screens.is_empty());
    usable
        .clone()
        .find(|group| Some(group.id) == chosen)
        .or_else(|| usable.next())
}

pub(crate) fn wire_group(group: &ScreenGroup) -> wire::ScreenGroup {
    wire::ScreenGroup {
        id: group.id,
        name: group.name.clone(),
        power: wire_power(group.marker_power).into(),
        screen_ids: group.screens.iter().copied().map(u32::from).collect(),
        preset: group.exposure.map(|preset| wire::TrackingExposurePreset {
            exposure_us: u32::from(preset.exposure_us),
            gain: u32::from(preset.gain),
        }),
    }
}

pub(crate) fn wire_mode(mode: ExposureMode) -> wire::ExposureMode {
    match mode {
        ExposureMode::Group => wire::ExposureMode::Group,
        ExposureMode::Auto => wire::ExposureMode::Auto,
        ExposureMode::Fixed => wire::ExposureMode::Fixed,
    }
}

pub(crate) fn wire_power(power: MarkerPower) -> wire::MarkerPower {
    match power {
        MarkerPower::Low => wire::MarkerPower::Low,
        MarkerPower::High => wire::MarkerPower::High,
    }
}

/// Every group and calibrated screen, for clients that show them without a tracker.
pub(crate) fn wire_list(
    groups: &ScreenGroups,
    screens: &Calibrations,
) -> wire::ScreenGroupListReply {
    let screens = screen_powers(screens);
    let resolved = groups.resolved(&screens);
    wire::ScreenGroupListReply {
        active_group: group_in_use(&resolved, groups.active()).map(|group| group.id),
        groups: resolved.iter().map(wire_group).collect(),
        screens: screens
            .iter()
            .map(|(id, power)| wire::CalibratedScreen {
                id: u32::from(*id),
                power: wire_power(*power).into(),
            })
            .collect(),
        exposure_overrides: groups
            .exposure_overrides()
            .map(|(uuid, mode)| wire::ExposureOverride {
                uuid: uuid.to_vec(),
                mode: wire_mode(mode).into(),
            })
            .collect(),
        own_groups: groups
            .assigned()
            .map(|(uuid, group)| wire::TrackerGroup {
                uuid: uuid.to_vec(),
                group,
            })
            .collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn subscribers_see_an_edit_but_not_a_refused_one() {
        let store = ScreenGroupStore::default();
        let mut changes = store.subscribe();
        store
            .edit(|groups| groups.remove_group(1, &[]))
            .expect_err("there is no group");
        assert!(!changes.has_changed().unwrap());
        let id = store
            .clone()
            .edit(|groups| groups.save_group(None, "Bay 1", MarkerPower::Low, &[], &[]))
            .unwrap();
        assert_eq!(changes.borrow_and_update().resolved(&[])[0].id, id);
        store.save().await.expect("memory only");
    }
}
