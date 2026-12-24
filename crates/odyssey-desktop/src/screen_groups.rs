//! The hub's screen groups as the pages see them, and the changes a page can ask for.
//!
//! The groups, their exposure, and which one is in use arrive without a tracker. Which screens the
//! camera has seen belongs to a tracker.

use std::collections::BTreeMap;

use futures::StreamExt as _;
use gpui::{Context, Entity, EventEmitter, Subscription, Task};
use odyssey_common::MarkerPower;
use odyssey_hub_client::client::{Client, DeviceClient, RpcError};
use odyssey_hub_server_interface::place_screen_request::To;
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

/// The groups with this marker power.
pub(crate) fn fitting(
    groups: &[ScreenGroup],
    power: MarkerPower,
) -> impl Iterator<Item = &ScreenGroup> + Clone {
    groups.iter().filter(move |group| power_of(group) == power)
}

pub(crate) fn has_screen(group: &ScreenGroup, screen: u8) -> bool {
    group.screen_ids.contains(&u32::from(screen))
}

/// The group a calibration of `screen` with `power` markers starts on. One that has the screen
/// comes first, then the one the tracker follows (`active`), then the first with that marker power.
pub(crate) fn group_for(
    groups: &[ScreenGroup],
    active: Option<u32>,
    screen: u8,
    power: MarkerPower,
) -> Option<&ScreenGroup> {
    let mut fits = fitting(groups, power);
    let in_use = fits.clone().find(|group| Some(group.id) == active);
    in_use
        .filter(|group| has_screen(group, screen))
        .or_else(|| fits.clone().find(|group| has_screen(group, screen)))
        .or(in_use)
        .or_else(|| fits.next())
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
    removed: Option<Removed>,
    placed: Option<Placed>,
    /// The same while the hub makes the change.
    placing: Option<Placed>,
    _subscriptions: [Subscription; 2],
}

/// What one connected tracker says about the groups.
struct TrackerView {
    reply: Option<ScreenGroupsReply>,
    failed: bool,
    _stream: Task<()>,
}

/// A group that was just removed, until the next change.
#[derive(Clone)]
pub(crate) struct Removed {
    id: u32,
    /// Where it was in the list.
    pub(crate) index: usize,
    pub(crate) name: String,
    /// The screens that are in no other group.
    pub(crate) left_out: Vec<u8>,
    /// Whether a connected tracker used it.
    pub(crate) followed: bool,
}

/// A screen that was just put in another group, until the next change.
#[derive(Clone, Copy)]
pub(crate) struct Placed {
    pub(crate) screen: u8,
    /// `None` when it was in no group.
    pub(crate) from: Option<u32>,
    pub(crate) to: u32,
}

/// A calibrated screen's way to a group. Its places in other groups stay.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Placement {
    pub(crate) screen: u8,
    pub(crate) power: MarkerPower,
    pub(crate) from: Option<u32>,
    pub(crate) to: Option<To>,
}

impl Placement {
    /// Returns the group the screen is in now.
    pub(crate) async fn send(self, client: &Client) -> Result<Option<u32>, RpcError> {
        client
            .place_screen(self.screen, to_wire(self.power), self.from, self.to)
            .await
    }
}

/// A screen that a calibration put in another group, to undo it.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Regrouped {
    /// The groups that had it before, whatever their marker power.
    pub(crate) before: Vec<u32>,
    pub(crate) to: u32,
    /// The calibration added `to`.
    pub(crate) added: bool,
}

impl Regrouped {
    /// Puts the screen back in its groups. `power` is the marker power it has again.
    pub(crate) async fn undo(
        self,
        screen: u8,
        power: MarkerPower,
        client: &Client,
    ) -> Result<(), RpcError> {
        for placement in self.placements(screen, power) {
            placement.send(client).await?;
        }
        if self.added {
            client.remove_screen_group(self.to).await?;
        }
        Ok(())
    }

    fn placements(&self, screen: u8, power: MarkerPower) -> Vec<Placement> {
        let place = |from, to: Option<u32>| Placement {
            screen,
            power,
            from,
            to: to.map(To::Group),
        };
        let mut before = self.before.iter().copied();
        let mut placements = vec![place(Some(self.to), before.next())];
        placements.extend(before.map(|group| place(None, Some(group))));
        placements
    }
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
            removed: None,
            placed: None,
            placing: None,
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

    /// The group of every tracker without its own.
    pub(crate) fn active(&self) -> Option<u32> {
        self.list.as_ref()?.active_group
    }

    /// The connected trackers that use `group` now.
    pub(crate) fn followers(&self, group: u32) -> impl Iterator<Item = [u8; 6]> {
        self.views()
            .filter(move |(_, reply)| reply.active_group == Some(group))
            .map(|(uuid, _)| uuid)
    }

    /// The group a tracker always uses, when it has one of its own. Connected or not.
    pub(crate) fn own_group(&self, uuid: [u8; 6]) -> Option<u32> {
        self.list
            .as_ref()?
            .own_groups
            .iter()
            .find(|own| own.uuid == uuid)
            .map(|own| own.group)
    }

    /// The trackers that always use `group`, connected or not.
    pub(crate) fn own_followers(&self, group: u32) -> Vec<[u8; 6]> {
        self.list
            .iter()
            .flat_map(|list| &list.own_groups)
            .filter(|own| own.group == group)
            .filter_map(|own| own.uuid.as_slice().try_into().ok())
            .collect()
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

    /// Why the last change failed, or why the group in use could not be applied.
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

    /// Makes one change at a time. The answer is dropped if another tracker was selected since.
    fn change(
        &mut self,
        change: impl Future<Output = Result<(), RpcError>> + Send + 'static,
        cx: &mut Context<Self>,
    ) {
        self.change_with(change, |_, ()| {}, cx);
    }

    /// Like [`Self::change`], and hands `done_with` what the hub answered. Undo is for the last change,
    /// so what an earlier one could undo is gone by then.
    fn change_with<T: Send + 'static>(
        &mut self,
        change: impl Future<Output = Result<T, RpcError>> + Send + 'static,
        done_with: impl FnOnce(&mut Self, T) + 'static,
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
                this.placing = None;
                if this.tracker != tracker {
                    return;
                }
                this.pending = false;
                match result {
                    Ok(Ok(answer)) => {
                        this.removed = None;
                        this.placed = None;
                        done_with(this, answer);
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

    /// Makes `group` the one every tracker uses, except the ones with their own.
    pub(crate) fn use_group(&mut self, group: u32, cx: &mut Context<Self>) {
        if let Some(client) = self.hub.read(cx).client() {
            self.change(async move { client.use_screen_group(group).await }, cx);
        }
    }

    /// Has every tracker that always uses `group` use the same one as everyone again.
    pub(crate) fn release(&mut self, group: u32, cx: &mut Context<Self>) {
        let trackers = self.own_followers(group);
        if let Some(client) = self.hub.read(cx).client() {
            self.change(
                async move {
                    for tracker in trackers {
                        client.set_tracker_group(tracker, None).await?;
                    }
                    Ok(())
                },
                cx,
            );
        }
    }

    /// Checks the screens of the selected tracker again.
    pub(crate) fn check_screens(&mut self, cx: &mut Context<Self>) {
        if let Some((_, device)) = self.device(cx) {
            self.change(async move { device.check_screens().await }, cx);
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
                async move { client.set_group_exposure(group, preset).await },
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

    /// Moves a calibrated screen from one group to another, or from none.
    pub(crate) fn place(&mut self, placed: Placed, cx: &mut Context<Self>) {
        if self.pending {
            return;
        }
        self.placing = Some(placed);
        self.send_placement(
            placed.screen,
            placed.from,
            Some(placed.to),
            move |this| this.placed = Some(placed),
            cx,
        );
    }

    /// The screen that is on its way to another group.
    pub(crate) fn placing(&self) -> Option<Placed> {
        self.placing
    }

    /// The screen that was just put in another group, while it can be undone from here.
    pub(crate) fn placed(&self) -> Option<Placed> {
        self.placed
    }

    /// Puts the screen that was just moved back where it was.
    pub(crate) fn undo_place(&mut self, cx: &mut Context<Self>) {
        if let Some(Placed { screen, from, to }) = self.placed {
            self.send_placement(screen, Some(to), from, |_| {}, cx);
        }
    }

    fn send_placement(
        &mut self,
        screen: u8,
        from: Option<u32>,
        to: Option<u32>,
        done: impl FnOnce(&mut Self) + 'static,
        cx: &mut Context<Self>,
    ) {
        let power = self
            .screens()
            .and_then(|screens| screens.into_iter().find(|(id, _)| *id == screen));
        if let Some((client, (_, power))) = self.hub.read(cx).client().zip(power) {
            let placement = Placement {
                screen,
                power,
                from,
                to: to.map(To::Group),
            };
            self.change_with(
                async move { placement.send(&client).await },
                |this, _group| done(this),
                cx,
            );
        } else {
            self.placing = None;
        }
    }

    pub(crate) fn remove(&mut self, id: u32, cx: &mut Context<Self>) {
        let groups = self.groups();
        let Some((index, group)) = groups.iter().enumerate().find(|(_, group)| group.id == id)
        else {
            return;
        };
        let elsewhere = |screen: &u32| {
            groups
                .iter()
                .any(|other| other.id != id && other.screen_ids.contains(screen))
        };
        let removed = Removed {
            id,
            index,
            name: group.name.clone(),
            left_out: group
                .screen_ids
                .iter()
                .filter(|screen| !elsewhere(screen))
                .filter_map(|screen| u8::try_from(*screen).ok())
                .collect(),
            followed: self.active() == Some(id)
                || self
                    .views()
                    .any(|(_, reply)| reply.active_group == Some(id)),
        };
        if let Some(client) = self.hub.read(cx).client() {
            self.change_with(
                async move { client.remove_screen_group(id).await },
                |this, ()| this.removed = Some(removed),
                cx,
            );
        }
    }

    /// The group that was just removed, while it can be put back from here.
    pub(crate) fn removed(&self) -> Option<&Removed> {
        self.removed.as_ref()
    }

    /// Puts the removed group back, with the trackers that used it.
    pub(crate) fn undo_remove(&mut self, cx: &mut Context<Self>) {
        if let Some((client, id)) = self
            .hub
            .read(cx)
            .client()
            .zip(self.removed.as_ref().map(|removed| removed.id))
        {
            self.change(async move { client.undo_remove_screen_group(id).await }, cx);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn undoing_a_calibration_puts_the_screen_in_all_its_groups_again() {
        let moves = |before: &[u32]| {
            Regrouped {
                before: before.to_vec(),
                to: 9,
                added: false,
            }
            .placements(1, MarkerPower::Low)
            .into_iter()
            .map(|placement| (placement.from, placement.to))
            .collect::<Vec<_>>()
        };
        let to = |id| Some(To::Group(id));
        assert_eq!(moves(&[]), [(Some(9), None)], "it was unused");
        assert_eq!(moves(&[3, 4]), [(Some(9), to(3)), (None, to(4))]);
    }

    #[test]
    fn a_calibration_starts_on_the_group_that_has_the_screen_then_the_one_in_use() {
        let group = |id, power: MarkerPower, screen_ids: &[u32]| ScreenGroup {
            id,
            power: to_wire(power).into(),
            screen_ids: screen_ids.to_vec(),
            ..ScreenGroup::default()
        };
        let mut groups = vec![
            group(1, MarkerPower::Low, &[0]),
            group(3, MarkerPower::Low, &[1, 2]),
            group(4, MarkerPower::Low, &[1]),
            group(5, MarkerPower::High, &[3]),
        ];
        let id = |groups: &[ScreenGroup], active, screen, power| {
            group_for(groups, active, screen, power).map(|group| group.id)
        };
        let (low, high) = (MarkerPower::Low, MarkerPower::High);
        assert_eq!(id(&groups, Some(4), 1, low), Some(4));
        assert_eq!(id(&groups, Some(4), 2, low), Some(3));
        assert_eq!(id(&groups, Some(4), 7, low), Some(4), "a new screen");
        assert_eq!(id(&groups, None, 7, low), Some(1), "no tracker");
        assert_eq!(id(&groups, Some(4), 1, high), Some(5), "other markers");
        groups.pop();
        assert_eq!(id(&groups, Some(4), 3, high), None);
    }
}
