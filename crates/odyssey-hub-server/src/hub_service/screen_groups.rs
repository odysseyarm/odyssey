//! Which screens go together, and which of them each tracker uses.

use std::sync::Arc;

use futures::stream::BoxStream;
use odyssey_common::ScreenId;
use odyssey_hub_common::config::{
    CalibratedScreens, ScreenExposurePreset, ScreenGroupChange, ScreenGroupId,
};
use odyssey_hub_common::screens::{ScreenGroupChanged, ScreenGroupList};
use tokio::sync::mpsc;
use tokio_stream::wrappers::ReceiverStream;

use super::error::HubError;
use super::service::HubService;
use crate::device_tasks::{DeviceTaskMessage, check_exposure};
use crate::look_alikes::calibrated_screens;
use crate::screen_group_store::group_list;

impl HubService {
    fn calibrated(&self) -> CalibratedScreens {
        calibrated_screens(&self.screen_calibrations.load())
    }

    /// Every screen group and calibrated screen, now and after every change.
    pub fn subscribe_screen_group_list(&self) -> BoxStream<'static, ScreenGroupList> {
        let mut groups = self.screen_groups.subscribe();
        let mut calibrations = self.screen_calibrations.subscribe();
        let (tx, rx) = mpsc::channel(1);
        tokio::spawn(async move {
            let mut sent = None;
            loop {
                let (current, screens) = (
                    Arc::clone(&groups.borrow_and_update()),
                    Arc::clone(&calibrations.borrow_and_update()),
                );
                // Finding out which marker to move takes a while.
                let list = tokio::task::spawn_blocking(move || group_list(&current, &screens));
                let Ok(list) = list.await else { break };
                if sent.as_ref() != Some(&list) {
                    if tx.send(list.clone()).await.is_err() {
                        break;
                    }
                    sent = Some(list);
                }
                tokio::select! {
                    () = tx.closed() => break,
                    changed = groups.changed() => if changed.is_err() { break; },
                    changed = calibrations.changed() => if changed.is_err() { break; },
                }
            }
        });
        Box::pin(ReceiverStream::new(rx))
    }

    /// Moves every tracker to a group, connected or not. New trackers start there too.
    ///
    /// # Errors
    ///
    /// The group is gone or has no screen, or the change can't be saved.
    pub async fn move_all_trackers(
        &self,
        group: ScreenGroupId,
    ) -> Result<ScreenGroupChanged, HubError> {
        let screens = self.calibrated();
        let ((), change) = self
            .screen_groups
            .change(|groups| groups.move_all(group, &screens))?;
        self.changed_groups(group, change).await
    }

    /// Moves some trackers to a group, connected or not. The others stay.
    ///
    /// # Errors
    ///
    /// The group is gone or has no screen, or the change can't be saved.
    pub async fn move_trackers(
        &self,
        trackers: &[[u8; 6]],
        group: ScreenGroupId,
    ) -> Result<ScreenGroupChanged, HubError> {
        let screens = self.calibrated();
        let ((), change) = self
            .screen_groups
            .change(|groups| groups.move_trackers(trackers, group, &screens))?;
        self.changed_groups(group, change).await
    }

    /// Has some trackers use only `chosen`, connected or not. With no screens, they use every screen
    /// of their group again. Moving a tracker does that too.
    ///
    /// # Errors
    ///
    /// A tracker can't use these screens together, or the change can't be saved.
    pub async fn choose_screens(
        &self,
        trackers: &[[u8; 6]],
        chosen: &[ScreenId],
    ) -> Result<ScreenGroupChanged, HubError> {
        let Some(first) = trackers.first() else {
            return Err(HubError::OutOfRange("number of trackers"));
        };
        let screens = self.calibrated();
        let (group, change) = self.screen_groups.change(|groups| {
            groups.choose_screens(trackers, chosen, &screens)?;
            Ok(groups.group_of(*first).unwrap_or_default())
        })?;
        self.changed_groups(group, change).await
    }

    /// Lets the hub decide again where the screens of a group go that someone made. Its trackers
    /// stay on its first screen.
    ///
    /// # Errors
    ///
    /// The group is gone, or the change can't be saved.
    pub async fn remove_screen_group(
        &self,
        group: ScreenGroupId,
    ) -> Result<ScreenGroupChanged, HubError> {
        let screens = self.calibrated();
        let ((), change) = self
            .screen_groups
            .change(|groups| groups.remove_group(group, &screens))?;
        self.changed_groups(group, change).await
    }

    /// Undoes the last of these changes, if it is this one and no screen or tracker moved since.
    ///
    /// # Errors
    ///
    /// Something changed since, a connected tracker can't follow, or the change can't be saved.
    pub async fn undo_screen_group_change(
        &self,
        change: ScreenGroupChange,
    ) -> Result<(), HubError> {
        self.screen_groups.undo(change)?;
        self.save_screen_groups().await?;
        self.follow_groups().await
    }

    /// Sets the exposure and gain of every tracker that takes them from this group. Trackers that
    /// aren't connected follow when they connect.
    ///
    /// # Errors
    ///
    /// No tracker takes this exposure, the group is gone, a connected tracker can't follow, or the
    /// change can't be saved.
    pub async fn set_group_exposure(
        &self,
        group: ScreenGroupId,
        preset: ScreenExposurePreset,
    ) -> Result<(), HubError> {
        check_exposure(preset).map_err(HubError::Exposure)?;
        let screens = self.calibrated();
        self.screen_groups
            .edit(|groups| groups.set_exposure(group, preset, &screens))?;
        self.save_screen_groups().await?;
        self.follow_groups().await
    }

    /// Brings every connected tracker in line with its group. A tracker that can't follow right
    /// now doesn't stop the others.
    async fn follow_groups(&self) -> Result<(), HubError> {
        let devices = self.device_list();
        let changes = devices.iter().map(|device| async move {
            let task = self.device(device.uuid).task("follow_groups")?;
            task.request(|reply| DeviceTaskMessage::FollowScreenGroup { reply })
                .await
        });
        let reasons: Vec<String> = futures::future::join_all(changes)
            .await
            .into_iter()
            .zip(&devices)
            .filter_map(|(changed, device)| {
                let error: HubError = changed.err()?;
                Some(format!("{}: {error}", device.name()))
            })
            .collect();
        if reasons.is_empty() {
            return Ok(());
        }
        let reasons = reasons.join(" ");
        Err(HubError::Failed(format!(
            "Not every connected tracker changed. {reasons}"
        )))
    }

    /// Has the connected trackers follow a change to the groups that is already made and saved.
    async fn changed_groups(
        &self,
        group: ScreenGroupId,
        change: ScreenGroupChange,
    ) -> Result<ScreenGroupChanged, HubError> {
        self.save_screen_groups().await?;
        let problem = self.follow_groups().await.err();
        Ok(ScreenGroupChanged {
            group,
            change,
            problem: problem.map(|error| error.to_string()),
        })
    }

    async fn save_screen_groups(&self) -> Result<(), HubError> {
        self.screen_groups.save().await.map_err(|error| {
            tracing::warn!(%error, "Could not save the screen groups");
            HubError::Failed(
                "The change is made, but Odyssey couldn't save it for next time. Make it again to retry.".into(),
            )
        })
    }
}
