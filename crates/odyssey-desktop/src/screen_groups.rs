//! The hub's screen groups as the pages see them, and the changes a page can ask for.
//!
//! The groups themselves arrive without a tracker. Which group is in use, its exposure and gain,
//! and which screens the camera has seen belong to the selected tracker.

use futures::StreamExt as _;
use gpui::{Context, Entity, EventEmitter, Subscription, Task};
use odyssey_common::MarkerPower;
use odyssey_hub_client::client::{Client, DeviceClient, RpcError};
use odyssey_hub_server_interface::{
    self as wire, ExposureMode, ScreenGroup, ScreenGroupListReply, ScreenGroupsReply,
    TrackingExposurePreset,
};
use tokio::sync::mpsc;

use crate::hub::Hub;
use crate::runtime;
use crate::workspace::Workspace;

fn from_wire(power: wire::MarkerPower) -> MarkerPower {
    match power {
        wire::MarkerPower::Low => MarkerPower::Low,
        wire::MarkerPower::High => MarkerPower::High,
    }
}

fn to_wire(power: MarkerPower) -> wire::MarkerPower {
    match power {
        MarkerPower::Low => wire::MarkerPower::Low,
        MarkerPower::High => wire::MarkerPower::High,
    }
}

/// The marker power every screen in `group` uses.
pub(crate) fn power_of(group: &ScreenGroup) -> MarkerPower {
    from_wire(group.power())
}

/// The group a calibration of `screen` with `power` markers belongs to: the one in use if it has
/// the screen, then any other that has it, then the first with that marker power, which is where
/// the hub puts a new screen.
pub(crate) fn group_for(
    reply: &ScreenGroupsReply,
    screen: u8,
    power: MarkerPower,
) -> Option<&ScreenGroup> {
    let fits = |group: &&ScreenGroup| power_of(group) == power;
    let has = |group: &&ScreenGroup| group.screen_ids.contains(&u32::from(screen));
    let mut groups = reply.groups.iter().filter(fits);
    groups
        .clone()
        .find(|group| Some(group.id) == reply.active_group && has(group))
        .or_else(|| groups.clone().find(has))
        .or_else(|| groups.next())
}

/// A change the page asked for has been made.
pub(crate) struct Changed;

impl EventEmitter<Changed> for ScreenGroups {}

pub(crate) struct ScreenGroups {
    hub: Entity<Hub>,
    workspace: Entity<Workspace>,
    list: Option<ScreenGroupListReply>,
    list_stream: Option<Task<()>>,
    /// The connected tracker `reply` is about.
    tracker: Option<[u8; 6]>,
    reply: Option<ScreenGroupsReply>,
    reply_failed: bool,
    tracker_stream: Option<Task<()>>,
    error: Option<String>,
    pending: bool,
    _subscriptions: [Subscription; 2],
}

/// Stops the stream's reader when the page that follows it goes away.
struct AbortOnDrop(tokio::task::JoinHandle<()>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// Reads a hub stream on the runtime until it ends or the receiver goes away.
fn follow<T, S>(
    subscribe: impl Future<Output = Result<S, RpcError>> + Send + 'static,
) -> (AbortOnDrop, mpsc::Receiver<T>)
where
    T: Send + 'static,
    S: futures::Stream<Item = Result<T, RpcError>> + Unpin + Send,
{
    let (send, receive) = mpsc::channel(1);
    let reader = runtime::spawn(async move {
        let mut updates = match subscribe.await {
            Ok(updates) => updates,
            Err(error) => {
                tracing::warn!(%error, "Could not follow the screen groups");
                return;
            }
        };
        while let Some(Ok(update)) = updates.next().await {
            if send.send(update).await.is_err() {
                return;
            }
        }
    });
    (AbortOnDrop(reader), receive)
}

impl ScreenGroups {
    pub(crate) fn new(
        hub: Entity<Hub>,
        workspace: Entity<Workspace>,
        cx: &mut Context<Self>,
    ) -> Self {
        let subscriptions = [
            cx.observe(&hub, |this, _, cx| this.sync(cx)),
            cx.observe(&workspace, |this, _, cx| this.sync(cx)),
        ];
        let mut this = Self {
            hub,
            workspace,
            list: None,
            list_stream: None,
            tracker: None,
            reply: None,
            reply_failed: false,
            tracker_stream: None,
            error: None,
            pending: false,
            _subscriptions: subscriptions,
        };
        this.sync(cx);
        this
    }

    /// Every group, whether or not a tracker is connected.
    pub(crate) fn groups(&self) -> &[ScreenGroup] {
        self.list.as_ref().map_or(&[], |list| &list.groups)
    }

    /// The calibrated screens with their marker power. `None` until the hub has answered.
    pub(crate) fn screens(&self) -> Option<Vec<(u8, MarkerPower)>> {
        Some(
            self.list
                .as_ref()?
                .screens
                .iter()
                .filter_map(|screen| {
                    Some((u8::try_from(screen.id).ok()?, from_wire(screen.power())))
                })
                .collect(),
        )
    }

    /// The selected tracker's view of the groups, while it is connected.
    pub(crate) fn tracker(&self) -> Option<&ScreenGroupsReply> {
        self.reply.as_ref()
    }

    /// Where a tracker takes its exposure from, when that isn't its group. Works for every tracker,
    /// not only the selected one.
    pub(crate) fn exposure_override(&self, uuid: [u8; 6]) -> Option<ExposureMode> {
        self.list
            .as_ref()?
            .exposure_overrides
            .iter()
            .find(|tracker| tracker.uuid == uuid)
            .map(wire::ExposureOverride::mode)
    }

    pub(crate) fn tracker_failed(&self) -> bool {
        self.reply_failed
    }

    pub(crate) fn pending(&self) -> bool {
        self.pending
    }

    /// Why the last change failed, or why the group in use could not be applied.
    pub(crate) fn error(&self) -> Option<&str> {
        self.error.as_deref().or_else(|| {
            self.reply
                .as_ref()
                .and_then(|reply| reply.apply_error.as_deref())
        })
    }

    pub(crate) fn clear_error(&mut self, cx: &mut Context<Self>) {
        self.error = None;
        cx.notify();
    }

    fn device(&self, cx: &Context<Self>) -> Option<([u8; 6], DeviceClient)> {
        let hub = self.hub.read(cx);
        let uuid = self.workspace.read(cx).selected_device?;
        let device = hub
            .devices
            .iter()
            .find(|device| device.uuid == uuid && device.events_connected)?;
        Some((uuid, hub.client.as_ref()?.device(device.clone())))
    }

    fn sync(&mut self, cx: &mut Context<Self>) {
        if self.list_stream.is_none()
            && let Some(client) = self.hub.read(cx).client()
        {
            self.follow_list(client, cx);
        }
        let device = self.device(cx);
        let uuid = device.as_ref().map(|(uuid, _)| *uuid);
        if uuid != self.tracker {
            self.tracker = uuid;
            self.reply = None;
            self.reply_failed = false;
            self.tracker_stream = device.map(|(_, device)| Self::follow_tracker(device, cx));
            self.error = None;
            self.pending = false;
        }
        cx.notify();
    }

    fn follow_list(&mut self, client: Client, cx: &mut Context<Self>) {
        self.list_stream = Some(cx.spawn(async move |this, cx| {
            let (_reader, mut receive) =
                follow(async move { client.subscribe_screen_group_list().await });
            while let Some(list) = receive.recv().await {
                let update = this.update(cx, |this, cx| {
                    this.list = Some(list);
                    cx.notify();
                });
                if update.is_err() {
                    return;
                }
            }
            // The hub's next change of any kind means it is back.
            let _ = this.update(cx, |this, _| this.list_stream = None);
        }));
    }

    fn follow_tracker(device: DeviceClient, cx: &mut Context<Self>) -> Task<()> {
        cx.spawn(async move |this, cx| {
            let (_reader, mut receive) =
                follow(async move { device.subscribe_screen_groups().await });
            while let Some(reply) = receive.recv().await {
                let update = this.update(cx, |this, cx| {
                    this.reply = Some(reply);
                    cx.notify();
                });
                if update.is_err() {
                    return;
                }
            }
            let _ = this.update(cx, |this, cx| {
                this.reply = None;
                this.reply_failed = true;
                cx.notify();
            });
        })
    }

    /// Reads the tracker's groups again after its stream ended.
    pub(crate) fn retry(&mut self, cx: &mut Context<Self>) {
        self.tracker = None;
        self.sync(cx);
    }

    /// Makes one change at a time. The answer is dropped if another tracker was selected since.
    fn change(
        &mut self,
        change: impl Future<Output = Result<(), RpcError>> + Send + 'static,
        cx: &mut Context<Self>,
    ) {
        if self.pending {
            return;
        }
        self.pending = true;
        self.error = None;
        cx.notify();
        let tracker = self.tracker;
        let done = runtime::spawn(change);
        cx.spawn(async move |this, cx| {
            let result = done.await;
            let _ = this.update(cx, |this, cx| {
                if this.tracker != tracker {
                    return;
                }
                this.pending = false;
                match result {
                    Ok(Ok(())) => cx.emit(Changed),
                    Ok(Err(error)) => this.error = Some(error.to_string()),
                    Err(error) => {
                        tracing::error!("Changing the screen groups failed: {error}");
                        this.error = Some("An unknown error occurred. Try again.".into());
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Switches the tracker to `group`. Selecting the group in use again checks its screens again.
    pub(crate) fn activate(
        &mut self,
        group: u32,
        preset: Option<TrackingExposurePreset>,
        cx: &mut Context<Self>,
    ) {
        if let Some((_, device)) = self.device(cx) {
            self.change(
                async move { device.activate_screen_group(group, preset).await },
                cx,
            );
        }
    }

    /// Gives every tracker `preset` for `group` and has each take its exposure from its group.
    pub(crate) fn share_exposure(
        &mut self,
        group: u32,
        preset: TrackingExposurePreset,
        cx: &mut Context<Self>,
    ) {
        if let Some(client) = self.hub.read(cx).client() {
            self.change(
                async move { client.share_group_exposure(group, preset).await },
                cx,
            );
        }
    }

    /// Adds a group when `id` is `None`, and otherwise changes that one.
    pub(crate) fn save(
        &mut self,
        id: Option<u32>,
        name: String,
        power: MarkerPower,
        screens: Vec<u8>,
        cx: &mut Context<Self>,
    ) {
        if let Some(client) = self.hub.read(cx).client() {
            self.change(
                async move {
                    client
                        .save_screen_group(id, name, to_wire(power), &screens)
                        .await
                        .map(|_id| ())
                },
                cx,
            );
        }
    }

    pub(crate) fn remove(&mut self, id: u32, cx: &mut Context<Self>) {
        if let Some(client) = self.hub.read(cx).client() {
            self.change(async move { client.remove_screen_group(id).await }, cx);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_calibration_goes_to_the_group_in_use_before_any_other_that_fits() {
        let group = |id, power: MarkerPower, screen_ids: &[u32]| ScreenGroup {
            id,
            power: to_wire(power).into(),
            screen_ids: screen_ids.to_vec(),
            ..ScreenGroup::default()
        };
        let mut reply = ScreenGroupsReply {
            groups: vec![
                group(1, MarkerPower::Low, &[0]),
                group(3, MarkerPower::Low, &[1, 2]),
                group(4, MarkerPower::Low, &[1]),
                group(5, MarkerPower::High, &[3]),
            ],
            active_group: Some(4),
            ..ScreenGroupsReply::default()
        };
        let id = |reply: &ScreenGroupsReply, screen, power| {
            group_for(reply, screen, power).map(|group| group.id)
        };
        assert_eq!(id(&reply, 1, MarkerPower::Low), Some(4));
        assert_eq!(id(&reply, 2, MarkerPower::Low), Some(3));
        assert_eq!(id(&reply, 5, MarkerPower::Low), Some(1), "a new screen");
        assert_eq!(id(&reply, 1, MarkerPower::High), Some(5), "other markers");
        reply.groups.pop();
        assert_eq!(id(&reply, 3, MarkerPower::High), None);
    }
}
