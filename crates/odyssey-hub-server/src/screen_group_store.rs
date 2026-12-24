//! The screen groups the hub and every device task share, and the file they are saved in.

use std::sync::Arc;

use arc_swap::ArcSwap;
use odyssey_common::MarkerPower;
use odyssey_hub_common::config::{
    Arrangement, ConfigError, ExposureMode, ScreenGroup, ScreenGroupError, ScreenGroups,
    ScreenPower, TrackerGroups, ui_state_update_async,
};
use odyssey_hub_server_interface as wire;
use tokio::sync::{Mutex, watch};
use tokio_util::sync::CancellationToken;

use crate::screen_watch::{Calibrations, POLL_INTERVAL};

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
    /// The last change that can be undone.
    last: Arc<std::sync::Mutex<LastChange>>,
}

#[derive(Debug, Default)]
struct LastChange {
    /// Counts the changes. Zero is none.
    id: u64,
    before: Arrangement,
    after: Arrangement,
}

impl Default for ScreenGroupStore {
    fn default() -> Self {
        Self {
            groups: watch::Sender::new(Arc::default()),
            saving: Arc::default(),
            persistent: false,
            last: Arc::default(),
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

    /// Applies `edit`, which moves screens or trackers, and remembers how to undo it. Returns what
    /// [`Self::undo`] needs along with the answer.
    pub(crate) fn change<T>(
        &self,
        edit: impl FnOnce(&mut ScreenGroups) -> Result<T, ScreenGroupError>,
    ) -> Result<(T, u64), ScreenGroupError> {
        let mut last = self.last_change();
        let mut arranged = None;
        let answer = self.edit(|groups| {
            let before = groups.arrangement();
            let answer = edit(groups)?;
            arranged = Some((before, groups.arrangement()));
            Ok(answer)
        })?;
        let (before, after) = arranged.unwrap_or_default();
        *last = LastChange {
            id: last.id + 1,
            before,
            after,
        };
        Ok((answer, last.id))
    }

    /// Undoes the last change, if it is this one and nothing moved since.
    pub(crate) fn undo(&self, change: u64) -> Result<(), ScreenGroupError> {
        let last = self.last_change();
        self.edit(|groups| {
            if last.id != change || groups.arrangement() != last.after {
                return Err(ScreenGroupError::ChangedSince);
            }
            groups.put_back(&last.before);
            Ok(())
        })
    }

    fn last_change(&self) -> std::sync::MutexGuard<'_, LastChange> {
        self.last
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Gives newly calibrated screens a place, until `cancel` fires. Calibrations are swapped
    /// without a signal, so this looks as often as the hub looks at their files.
    pub(crate) async fn keep_up_with(
        self,
        calibrations: Arc<ArcSwap<Calibrations>>,
        cancel: CancellationToken,
    ) {
        let mut seen = None;
        loop {
            let screens = screen_powers(&calibrations.load());
            if seen.as_ref() != Some(&screens) {
                self.keep_up(&screens).await;
                seen = Some(screens);
            }
            tokio::select! {
                () = cancel.cancelled() => return,
                () = tokio::time::sleep(POLL_INTERVAL) => {}
            }
        }
    }

    /// Gives newly calibrated screens a place now.
    pub(crate) async fn keep_up(&self, screens: &[ScreenPower]) {
        let before = self.current();
        // Nothing here can be refused.
        let _ = self.edit(|groups| {
            groups.keep_up(screens);
            Ok(())
        });
        if !Arc::ptr_eq(&before, &self.current())
            && let Err(error) = self.save().await
        {
            tracing::warn!(%error, "Could not save where the calibrated screens go");
        }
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

/// The group a tracker is in, or the first with a screen when that one is gone or has no screen.
pub(crate) fn usable_group(groups: &[ScreenGroup], chosen: Option<u32>) -> Option<&ScreenGroup> {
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
        start_group: usable_group(&resolved, groups.start()).map(|group| group.id),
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
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SCREENS: [ScreenPower; 2] = [(0, MarkerPower::Low), (1, MarkerPower::Low)];

    #[tokio::test]
    async fn subscribers_see_an_edit_but_not_a_refused_one() {
        let store = ScreenGroupStore::default();
        let mut changes = store.subscribe();
        store
            .edit(|groups| groups.remove_group(1, &SCREENS))
            .expect_err("there is no such group");
        assert!(!changes.has_changed().unwrap());
        let id = store
            .clone()
            .edit(|groups| groups.save_group(None, "Bay 1", &[0], &SCREENS))
            .unwrap();
        assert_eq!(changes.borrow_and_update().resolved(&SCREENS)[0].id, id);
        store.save().await.expect("memory only");
    }

    #[tokio::test]
    async fn only_the_last_change_is_undone_and_only_while_nothing_moved() {
        let store = ScreenGroupStore::default();
        store.keep_up(&SCREENS).await;
        let start = store.current().arrangement();
        let (both, grouped) = store
            .change(|groups| groups.save_group(None, "", &[0, 1], &SCREENS))
            .unwrap();
        // What a tracker remembers about its exposure isn't a move.
        store.set_tracker(TrackerGroups::new([7; 6]));
        store.undo(grouped).unwrap();
        assert_eq!(store.current().arrangement(), start);
        assert_eq!(store.undo(grouped), Err(ScreenGroupError::ChangedSince));

        let (_, first) = store
            .change(|groups| groups.save_group(None, "", &[0, 1], &SCREENS))
            .unwrap();
        let ((), second) = store
            .change(|groups| groups.remove_group(both + 1, &SCREENS))
            .unwrap();
        assert_eq!(store.undo(first), Err(ScreenGroupError::ChangedSince));
        store.undo(second).unwrap();
    }
}
