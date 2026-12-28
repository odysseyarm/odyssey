//! The screen groups the hub and every device task share, and the file they are saved in.

use std::sync::Arc;

use odyssey_common::{ScreenCalibration, ScreenId};
use odyssey_hub_common::config::{
    Arrangement, CalibratedScreens, ConfigError, ScreenGroup, ScreenGroupChange, ScreenGroupError,
    ScreenGroupId, ScreenGroups, TrackerGroups, ui_state_update_async,
};
use odyssey_hub_server_interface as wire;
use tokio::sync::{Mutex, watch};
use tokio_util::sync::CancellationToken;

use crate::look_alikes::{LookAlike, calibrated_screens, look_alikes};
use crate::screen_watch::{Calibrations, ScreenCalibrations};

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
    /// Counts the changes. The default is none.
    id: ScreenGroupChange,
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
    ) -> Result<(T, ScreenGroupChange), ScreenGroupError> {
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
            id: last.id.next(),
            before,
            after,
        };
        Ok((answer, last.id))
    }

    /// Undoes the last change, if it is this one and nothing moved since.
    pub(crate) fn undo(&self, change: ScreenGroupChange) -> Result<(), ScreenGroupError> {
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

    /// Keeps the groups in line with the calibrated screens, until `cancel` fires.
    pub(crate) async fn keep_up_with(
        self,
        calibrations: ScreenCalibrations,
        cancel: CancellationToken,
    ) {
        let mut calibrations = calibrations.subscribe();
        let mut seen = None;
        loop {
            let current = Arc::clone(&calibrations.borrow_and_update());
            let screens = calibrated_screens(&current);
            if seen.as_ref() != Some(&screens) {
                self.keep_up(&screens).await;
                seen = Some(screens);
            }
            tokio::select! {
                () = cancel.cancelled() => return,
                changed = calibrations.changed() => if changed.is_err() { return; },
            }
        }
    }

    /// Brings the groups in line with the calibrated screens now.
    pub(crate) async fn keep_up(&self, screens: &CalibratedScreens) {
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

    /// Changes what is remembered about one tracker and returns whether that changed anything.
    ///
    /// `edit` gets what is there now. Someone may have moved the tracker since the caller looked.
    pub(crate) fn edit_tracker(
        &self,
        uuid: [u8; 6],
        edit: impl FnOnce(&mut TrackerGroups),
    ) -> bool {
        self.edit(|groups| {
            let before = groups.tracker(uuid).cloned();
            groups.edit_tracker(uuid, edit);
            Ok(groups.tracker(uuid) != before.as_ref())
        })
        .unwrap_or(false)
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

/// The group a tracker is in, or the first with a screen when that one is gone or has no screen.
pub(crate) fn usable_group(
    groups: &[ScreenGroup],
    chosen: Option<ScreenGroupId>,
) -> Option<&ScreenGroup> {
    let mut usable = groups.iter().filter(|group| !group.screens.is_empty());
    usable
        .clone()
        .find(|group| Some(group.id) == chosen)
        .or_else(|| usable.next())
}

pub(crate) fn wire_group(group: &ScreenGroup) -> wire::ScreenGroup {
    wire::ScreenGroup {
        id: group.id.into(),
        name: group.label(),
        power: wire::MarkerPower::from(group.marker_power).into(),
        screen_ids: group.screens.iter().copied().map(u32::from).collect(),
        automatic: group.is_automatic(),
        preset: group.exposure.map(Into::into),
    }
}

/// Every group and calibrated screen, for clients that show them without a tracker. Can take a while
/// after a calibration.
pub(crate) fn wire_list(
    groups: &ScreenGroups,
    calibrations: &Calibrations,
) -> wire::ScreenGroupListReply {
    let screens = calibrated_screens(calibrations);
    let groups = groups.settled(&screens);
    let resolved = groups.resolved(&screens);
    wire::ScreenGroupListReply {
        start_group: usable_group(&resolved, groups.start()).map(|group| group.id.into()),
        groups: resolved.iter().map(wire_group).collect(),
        screens: calibrations
            .iter()
            .map(|(id, calibration)| wire::CalibratedScreen {
                looks_like: screens.like(id).map(u32::from).collect(),
                ..wire_screen(id, calibration)
            })
            .collect(),
        exposure_overrides: groups
            .exposure_overrides()
            .map(|(uuid, mode)| wire::ExposureOverride {
                uuid: uuid.to_vec(),
                mode: wire::ExposureMode::from(mode).into(),
            })
            .collect(),
        look_alikes: look_alikes(&groups, calibrations)
            .iter()
            .filter_map(|found| wire_look_alike(found, calibrations))
            .collect(),
    }
}

fn wire_screen(id: ScreenId, calibration: &ScreenCalibration<f32>) -> wire::CalibratedScreen {
    let (width_m, height_m) = calibration.picture_size().unwrap_or_default();
    let markers = calibration
        .object_points
        .map(|p| on_picture(calibration, p.xy()));
    wire::CalibratedScreen {
        id: u32::from(id),
        power: wire::MarkerPower::from(calibration.marker_power).into(),
        markers: if width_m > 0.0 {
            markers.to_vec()
        } else {
            Vec::new()
        },
        width_m,
        height_m,
        looks_like: Vec::new(),
    }
}

fn wire_look_alike(found: &LookAlike, calibrations: &Calibrations) -> Option<wire::LookAlike> {
    let calibration = calibrations.get(found.screen)?;
    Some(wire::LookAlike {
        screen: u32::from(found.screen),
        like: u32::from(found.like),
        r#move: found.fix.map(|fix| wire::MarkerMove {
            marker: fix.marker as u32,
            to: Some(on_picture(calibration, fix.to.cast())),
            distance_m: fix.distance_m as f32,
        }),
    })
}

/// A place in the screen's plane, in 0..1 of the picture's width and height.
fn on_picture(calibration: &ScreenCalibration<f32>, place: nalgebra::Point2<f32>) -> wire::Vector2 {
    let place = calibration.homography.transform_point(&place);
    wire::Vector2 {
        x: place.x,
        y: place.y,
    }
}

#[cfg(test)]
mod tests {
    use odyssey_common::MarkerPower;

    use super::*;

    /// Screens that need different marker power, so each is in its own group.
    fn screens() -> CalibratedScreens {
        CalibratedScreens::new(
            vec![
                (ScreenId::new(0), MarkerPower::Low),
                (ScreenId::new(1), MarkerPower::High),
            ],
            Vec::new(),
        )
    }

    const FIRST: ScreenGroupId = ScreenGroupId::new(0x1_0000);
    const SECOND: ScreenGroupId = ScreenGroupId::new(0x1_0001);

    #[test]
    fn a_group_says_who_made_it() {
        let group = |id, name: &str| {
            let group = ScreenGroup {
                id,
                name: name.to_owned(),
                marker_power: MarkerPower::Low,
                screens: vec![ScreenId::new(0), ScreenId::new(2)],
                exposure: None,
            };
            let wire::ScreenGroup {
                name, automatic, ..
            } = wire_group(&group);
            (name, automatic)
        };
        assert_eq!(
            group(ScreenGroupId::new(1), ""),
            ("Screens 1 and 3".to_owned(), true)
        );
        assert_eq!(group(SECOND, ""), ("Screens 1 and 3".to_owned(), true));
        assert_eq!(
            group(ScreenGroupId::new(1), "Bay"),
            ("Bay".to_owned(), false)
        );
        assert_eq!(
            group(ScreenGroupId::new(3), ""),
            ("Screens 1 and 3".to_owned(), false)
        );
    }

    #[tokio::test]
    async fn subscribers_see_an_edit_but_not_a_refused_one() {
        let store = ScreenGroupStore::default();
        store.keep_up(&screens()).await;
        let mut changes = store.subscribe();
        store
            .edit(|groups| groups.move_all(ScreenGroupId::new(99), &screens()))
            .expect_err("there is no such group");
        assert!(!changes.has_changed().unwrap());
        store
            .clone()
            .edit(|groups| groups.move_all(SECOND, &screens()))
            .unwrap();
        assert_eq!(changes.borrow_and_update().start(), Some(SECOND));
        store.save().await.expect("memory only");
    }

    #[tokio::test]
    async fn a_new_calibration_gets_a_group_without_a_wait() {
        let (store, calibrations) = (ScreenGroupStore::default(), ScreenCalibrations::default());
        let mut changes = store.subscribe();
        let cancel = CancellationToken::new();
        let task = tokio::spawn(
            store
                .clone()
                .keep_up_with(calibrations.clone(), cancel.clone()),
        );
        let screen = ScreenCalibration {
            marker_power: MarkerPower::Low,
            surface: None,
            rotation: nalgebra::UnitQuaternion::identity(),
            homography: nalgebra::Matrix3::identity(),
            object_points: [nalgebra::Point3::origin(); 6],
        };
        calibrations.store(Arc::new([(ScreenId::new(2), screen)].into_iter().collect()));
        let grouped = changes.wait_for(|groups| groups.arrangement() != Arrangement::default());
        tokio::time::timeout(std::time::Duration::from_secs(5), grouped)
            .await
            .expect("the groups follow the calibration")
            .unwrap();
        cancel.cancel();
        task.await.unwrap();
    }

    #[tokio::test]
    async fn only_the_last_change_is_undone_and_only_while_nothing_moved() {
        let store = ScreenGroupStore::default();
        store.keep_up(&screens()).await;
        let start = store.current().arrangement();
        let everyone = |id| store.change(move |groups| groups.move_all(id, &screens()));
        let ((), moved) = everyone(SECOND).unwrap();
        // What a tracker remembers about its exposure isn't a move.
        store.edit_tracker([7; 6], |_| {});
        store.undo(moved).unwrap();
        assert_eq!(store.current().arrangement(), start);
        assert_eq!(store.undo(moved), Err(ScreenGroupError::ChangedSince));

        let ((), first) = everyone(SECOND).unwrap();
        let ((), second) = everyone(FIRST).unwrap();
        assert_eq!(store.undo(first), Err(ScreenGroupError::ChangedSince));
        store.undo(second).unwrap();
    }
}
