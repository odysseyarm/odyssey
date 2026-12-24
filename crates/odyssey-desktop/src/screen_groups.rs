//! The hub's screen groups as the pages see them, and the changes a page can ask for.
//!
//! A group is one screen, or several that are played on together. The groups and their exposure
//! arrive without a tracker. Which group a tracker is in, and which screens its camera has seen,
//! come from that tracker.

use std::collections::BTreeMap;
use std::time::Duration;

use futures::StreamExt as _;
use gpui::{Context, Entity, EventEmitter, Subscription, Task};
use odyssey_common::MarkerPower;
use odyssey_hub_client::client::{Client, DeviceClient, RpcError};
use odyssey_hub_common::config::screens_label;
use odyssey_hub_server_interface::{
    self as wire, ExposureMode, ScreenGroup, ScreenGroupChangeReply, ScreenGroupListReply,
    ScreenGroupsReply, TrackingExposurePreset,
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

/// The marker power every screen in `group` uses.
pub(crate) fn power_of(group: &ScreenGroup) -> MarkerPower {
    from_wire(group.power())
}

pub(crate) fn has_screen(group: &ScreenGroup, screen: u8) -> bool {
    group.screen_ids.contains(&u32::from(screen))
}

/// The ids of a group's screens.
pub(crate) fn screens_of(group: &ScreenGroup) -> Vec<u8> {
    group
        .screen_ids
        .iter()
        .filter_map(|id| u8::try_from(*id).ok())
        .collect()
}

/// How long the hub may take to notice a calibration that was just saved.
const PLACE_TIMEOUT: Duration = Duration::from_secs(5);

/// The group of a screen that was just calibrated, once the hub has it.
pub(crate) async fn new_place(client: &Client, screen: u8) -> Option<u32> {
    let mut lists = client.subscribe_screen_group_list().await.ok()?;
    let found = async {
        while let Some(Ok(list)) = lists.next().await {
            if let Some(group) = list.groups.iter().find(|group| has_screen(group, screen)) {
                return Some(group.id);
            }
        }
        None
    };
    tokio::time::timeout(PLACE_TIMEOUT, found)
        .await
        .ok()
        .flatten()
}

/// The name someone gave the group. Until then it is called by the numbers of its screens.
pub(crate) fn given_name(group: &ScreenGroup) -> Option<&str> {
    (group.name != screens_label(&screens_of(group))).then_some(&group.name)
}

/// A change the page asked for has been made.
pub(crate) struct Changed;

impl EventEmitter<Changed> for ScreenGroups {}

pub(crate) struct ScreenGroups {
    hub: Entity<Hub>,
    workspace: Entity<Workspace>,
    list: Option<ScreenGroupListReply>,
    list_stream: Option<Task<()>>,
    /// The selected tracker, while it is connected.
    tracker: Option<[u8; 6]>,
    /// Every connected tracker's view of the groups.
    views: BTreeMap<[u8; 6], TrackerView>,
    error: Option<String>,
    pending: bool,
    done: Option<Done>,
    _subscriptions: [Subscription; 2],
}

/// What one connected tracker says about the groups.
struct TrackerView {
    reply: Option<ScreenGroupsReply>,
    failed: bool,
    _stream: Task<()>,
}

/// The last change made here, until the next one. It says what happened and can be undone.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Done {
    pub(crate) what: Did,
    /// The group it shows with. It can be gone.
    pub(crate) group: u32,
    /// Why a connected tracker couldn't follow the change.
    pub(crate) problem: Option<String>,
    /// The hub's number for the change, to undo it.
    change: u64,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Did {
    /// These connected trackers came to the group.
    Moved(Vec<[u8; 6]>),
    /// The group has screens it didn't have, and there are several now.
    Grouped,
    /// The group has another name or fewer screens.
    Saved,
    /// The group with this name and these screens is gone.
    Removed {
        name: String,
        screens: Vec<u8>,
        had_trackers: bool,
    },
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
            views: BTreeMap::new(),
            error: None,
            pending: false,
            done: None,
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
        self.view(self.tracker?)
    }

    /// The tracker chosen in Setup, while it is connected.
    pub(crate) fn selected(&self) -> Option<[u8; 6]> {
        self.tracker
    }

    /// A connected tracker's view of the groups, once the hub has sent it.
    pub(crate) fn view(&self, uuid: [u8; 6]) -> Option<&ScreenGroupsReply> {
        self.views.get(&uuid)?.reply.as_ref()
    }

    /// The connected trackers whose view of the groups is known.
    pub(crate) fn views(&self) -> impl Iterator<Item = ([u8; 6], &ScreenGroupsReply)> {
        self.views
            .iter()
            .filter_map(|(uuid, view)| Some((*uuid, view.reply.as_ref()?)))
    }

    /// The hub stopped sending a connected tracker's view of the groups.
    pub(crate) fn view_failed(&self, uuid: [u8; 6]) -> bool {
        self.views.get(&uuid).is_some_and(|view| view.failed)
    }

    /// The group that new trackers start in.
    fn start(&self) -> Option<u32> {
        self.list.as_ref()?.start_group
    }

    pub(crate) fn group(&self, id: u32) -> Option<&ScreenGroup> {
        self.groups().iter().find(|group| group.id == id)
    }

    /// The first group that has this screen.
    pub(crate) fn group_with(&self, screen: u8) -> Option<&ScreenGroup> {
        self.groups().iter().find(|group| has_screen(group, screen))
    }

    /// The connected trackers in `group`.
    pub(crate) fn trackers_in(&self, group: u32) -> impl Iterator<Item = [u8; 6]> {
        self.views()
            .filter(move |(_, reply)| reply.active_group == Some(group))
            .map(|(uuid, _)| uuid)
    }

    /// Whether moving every tracker to `group` would move none. Without a connected tracker, that is
    /// the group where they start.
    pub(crate) fn everyone_in(&self, group: u32) -> bool {
        let mut views = self.views().peekable();
        if views.peek().is_none() {
            return self.start() == Some(group);
        }
        views.all(|(_, reply)| reply.active_group == Some(group))
    }

    /// The name of the group a tracker is in, when there is more than one to be in.
    pub(crate) fn place_of(&self, uuid: [u8; 6]) -> Option<&str> {
        let group = self.group(self.view(uuid)?.active_group?)?;
        (self.groups().len() > 1).then_some(&group.name)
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

    pub(crate) fn pending(&self) -> bool {
        self.pending
    }

    /// Why the last change failed, or why the selected tracker can't use its group.
    pub(crate) fn error(&self) -> Option<&str> {
        self.error.as_deref().or_else(|| {
            self.tracker()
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
        let hub = self.hub.read(cx);
        let connected: Vec<([u8; 6], DeviceClient)> =
            hub.client.as_ref().map_or_else(Vec::new, |client| {
                hub.devices
                    .iter()
                    .filter(|device| device.events_connected)
                    .map(|device| (device.uuid, client.device(device.clone())))
                    .collect()
            });
        self.views
            .retain(|uuid, _| connected.iter().any(|(other, _)| other == uuid));
        for (uuid, device) in connected {
            self.views.entry(uuid).or_insert_with(|| TrackerView {
                reply: None,
                failed: false,
                _stream: Self::follow_tracker(uuid, device, cx),
            });
        }
        let selected = self.workspace.read(cx).selected_device;
        let tracker = selected.filter(|uuid| self.views.contains_key(uuid));
        if tracker != self.tracker {
            self.tracker = tracker;
            self.error = None;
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

    fn follow_tracker(uuid: [u8; 6], device: DeviceClient, cx: &mut Context<Self>) -> Task<()> {
        cx.spawn(async move |this, cx| {
            let (_reader, mut receive) =
                follow(async move { device.subscribe_screen_groups().await });
            while let Some(reply) = receive.recv().await {
                let update = this.update(cx, |this, cx| {
                    if let Some(view) = this.views.get_mut(&uuid) {
                        view.reply = Some(reply);
                        cx.notify();
                    }
                });
                if update.is_err() {
                    return;
                }
            }
            let _ = this.update(cx, |this, cx| {
                if let Some(view) = this.views.get_mut(&uuid) {
                    view.reply = None;
                    view.failed = true;
                    cx.notify();
                }
            });
        })
    }

    /// Asks again about the trackers whose stream ended.
    pub(crate) fn retry(&mut self, cx: &mut Context<Self>) {
        self.views.retain(|_, view| !view.failed);
        self.sync(cx);
    }

    /// Puts the screens of two groups together. A group that has several already takes the others in.
    pub(crate) fn join(&mut self, first: u32, second: u32, cx: &mut Context<Self>) {
        let Some((first, second)) = self.group(first).zip(self.group(second)) else {
            return;
        };
        let (id, name) = [first, second]
            .into_iter()
            .find(|group| group.screen_ids.len() > 1)
            .map_or((None, String::new()), |group| {
                (Some(group.id), given_name(group).unwrap_or_default().into())
            });
        let mut screens = screens_of(first);
        screens.extend(screens_of(second));
        self.save(id, name, screens, cx);
    }

    /// Makes one change at a time. The last one can be undone, so what an earlier one did is
    /// forgotten.
    fn change(
        &mut self,
        change: impl Future<Output = Result<Option<Done>, RpcError>> + Send + 'static,
        cx: &mut Context<Self>,
    ) {
        if self.pending {
            return;
        }
        self.pending = true;
        self.error = None;
        cx.notify();
        let done = runtime::spawn(change);
        cx.spawn(async move |this, cx| {
            let result = done.await;
            let _ = this.update(cx, |this, cx| {
                this.pending = false;
                match result {
                    Ok(Ok(done)) => {
                        this.done = done;
                        cx.emit(Changed);
                    }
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

    /// What the last change did, while it can be undone from here.
    pub(crate) fn done(&self) -> Option<&Done> {
        self.done.as_ref()
    }

    /// The group that the last change shows with, if it is still there. A group that is gone shows
    /// with its first screen.
    pub(crate) fn done_at(&self) -> Option<u32> {
        let done = self.done.as_ref()?;
        let group = match &done.what {
            Did::Removed { screens, .. } => self.group_with(*screens.first()?),
            _ => self.group(done.group),
        };
        group.map(|group| group.id)
    }

    pub(crate) fn undo(&mut self, cx: &mut Context<Self>) {
        if let Some((client, done)) = self.hub.read(cx).client().zip(self.done.as_ref()) {
            let change = done.change;
            self.change(
                async move { client.undo_screen_group_change(change).await.map(|()| None) },
                cx,
            );
        }
    }

    /// Moves every tracker to `group`, connected or not.
    pub(crate) fn move_all(&mut self, group: u32, cx: &mut Context<Self>) {
        let moved = self
            .views()
            .filter(|(_, reply)| reply.active_group != Some(group))
            .map(|(uuid, _)| uuid)
            .collect();
        if let Some(client) = self.hub.read(cx).client() {
            self.change(
                async move {
                    let reply = client.move_all_trackers(group).await?;
                    Ok(Some(Done::new(Did::Moved(moved), reply)))
                },
                cx,
            );
        }
    }

    /// Moves the selected tracker to `group`. The others stay.
    pub(crate) fn move_selected(&mut self, group: u32, cx: &mut Context<Self>) {
        if let Some((client, tracker)) = self.hub.read(cx).client().zip(self.tracker) {
            self.change(
                async move {
                    let reply = client.move_trackers(&[tracker], group).await?;
                    Ok(Some(Done::new(Did::Moved(vec![tracker]), reply)))
                },
                cx,
            );
        }
    }

    /// Has these trackers take their exposure from their group again.
    pub(crate) fn share_exposure(&mut self, trackers: &[[u8; 6]], cx: &mut Context<Self>) {
        let hub = self.hub.read(cx);
        let Some(client) = hub.client() else {
            return;
        };
        let devices: Vec<DeviceClient> = hub
            .devices
            .iter()
            .filter(|device| trackers.contains(&device.uuid))
            .map(|device| client.device(device.clone()))
            .collect();
        let done = self.done.clone();
        self.change(
            async move {
                for device in devices {
                    device.set_exposure_mode(ExposureMode::Group).await?;
                }
                // The move can still be undone.
                Ok(done)
            },
            cx,
        );
    }

    /// Checks the screens of the selected tracker again.
    pub(crate) fn check_screens(&mut self, cx: &mut Context<Self>) {
        if let Some((_, device)) = self.device(cx) {
            let done = self.done.clone();
            self.change(
                async move { device.check_screens().await.map(|()| done) },
                cx,
            );
        }
    }

    /// Sets the exposure of every tracker that takes it from `group`.
    pub(crate) fn set_exposure(
        &mut self,
        group: u32,
        preset: TrackingExposurePreset,
        cx: &mut Context<Self>,
    ) {
        if let Some(client) = self.hub.read(cx).client() {
            self.change(
                async move {
                    client
                        .set_group_exposure(group, preset)
                        .await
                        .map(|()| None)
                },
                cx,
            );
        }
    }

    /// Puts `screens` together in a new group when `id` is `None`, and otherwise changes that one.
    pub(crate) fn save(
        &mut self,
        id: Option<u32>,
        name: String,
        screens: Vec<u8>,
        cx: &mut Context<Self>,
    ) {
        let before = id.and_then(|id| self.group(id)).map(screens_of);
        let joined = screens.iter().any(|screen| {
            before
                .as_ref()
                .is_none_or(|before| !before.contains(screen))
        });
        let what = if joined && screens.len() > 1 {
            Did::Grouped
        } else {
            Did::Saved
        };
        if let Some(client) = self.hub.read(cx).client() {
            self.change(
                async move {
                    let reply = client.save_screen_group(id, name, &screens).await?;
                    Ok(Some(Done::new(what, reply)))
                },
                cx,
            );
        }
    }

    /// Takes a group apart. Its screens are on their own again.
    pub(crate) fn remove(&mut self, id: u32, cx: &mut Context<Self>) {
        let Some(group) = self.group(id) else {
            return;
        };
        let what = Did::Removed {
            name: group.name.clone(),
            screens: screens_of(group),
            had_trackers: self.trackers_in(id).next().is_some(),
        };
        if let Some(client) = self.hub.read(cx).client() {
            self.change(
                async move {
                    let reply = client.remove_screen_group(id).await?;
                    Ok(Some(Done::new(what, reply)))
                },
                cx,
            );
        }
    }
}

impl Done {
    fn new(what: Did, reply: ScreenGroupChangeReply) -> Self {
        Self {
            what,
            group: reply.group,
            problem: reply.problem,
            change: reply.change,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_group_is_called_by_its_screens_until_someone_names_it() {
        let group = |name: &str, screen_ids: &[u32]| ScreenGroup {
            name: name.into(),
            screen_ids: screen_ids.to_vec(),
            ..ScreenGroup::default()
        };
        assert_eq!(given_name(&group("Screen 2", &[1])), None);
        assert_eq!(given_name(&group("Screens 1 and 3", &[0, 2])), None);
        assert_eq!(given_name(&group("TV", &[0])), Some("TV"));
    }
}
