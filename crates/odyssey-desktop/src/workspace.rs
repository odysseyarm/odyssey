//! App-wide selection and calibration state that the pages share.
//!
//! [`Workspace`] holds the selected tracker, the display list, each tracker's alignment state, and
//! which saved screen calibration belongs to which display, as read from the hub's config files.
//! The shell makes it a GPUI global through [`WorkspaceHandle`].

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::Arc;

use gpui::{App, AppContext as _, Context, DisplayId, Entity, Global, Subscription, Task};
use odyssey_autocalib::session::{Correction, Restored, corrections, restore, undo_restore};
use odyssey_common::{MarkerPower, ScreenCalibration, ScreenId};
use odyssey_hub_common::config::{self, MonitorKey, MonitorScreen};
use odyssey_hub_common::screens::ScreenGroupList;
use odyssey_hub_server::lock_calibrations_blocking;

use crate::components::screen_picker::{MonitorInfo, MonitorSelection};
use crate::hub::HubHandle;
use crate::runtime;
use crate::ui_state::UiStateWriter;
use crate::views::calibrate::automatic::screens::screen_label;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Alignment {
    #[default]
    NotVerified,
    Applied,
    Saved,
}

/// What the hub's config files say about the calibrated screens.
#[derive(Default)]
struct SavedCalibrations {
    links: Vec<MonitorScreen>,
    ids: Vec<ScreenId>,
    existing: [bool; ScreenId::COUNT],
    high_power: HashSet<ScreenId>,
    picture_aspects: HashMap<ScreenId, f64>,
    corrections: HashMap<ScreenId, Vec<Correction>>,
    error: Option<String>,
}

impl SavedCalibrations {
    /// Everything but the corrections, which are in files of their own.
    fn new(links: Vec<MonitorScreen>, read: &config::ScreenCalibrationsResult) -> Self {
        let mut saved = Self {
            links,
            ..Self::default()
        };
        for (id, calibration) in &read.calibrations {
            saved.ids.push(*id);
            saved.existing[id.index()] = true;
            if calibration.marker_power == MarkerPower::High {
                saved.high_power.insert(*id);
            }
            if let Some(aspect) = picture_aspect(calibration) {
                saved.picture_aspects.insert(*id, aspect);
            }
        }
        for file in &read.unreadable {
            if let config::ConfigFile::ScreenCalibration(id) = file.file {
                saved.existing[id.index()] = true;
            }
            saved.error = Some(
                "Couldn't read one of the saved screen calibrations. Calibrate the screen again."
                    .to_owned(),
            );
        }
        saved
    }
}

/// The last link the user made on Home, kept while it can be undone.
pub(crate) struct Linked {
    pub(crate) monitor: DisplayId,
    pub(crate) screen: ScreenId,
    /// The number of the display that had the screen before.
    pub(crate) taken_from: Option<usize>,
    before: Vec<MonitorScreen>,
}

pub(crate) struct Workspace {
    pub(crate) monitors: Entity<MonitorSelection>,
    pub(crate) selected_device: Option<[u8; 6]>,
    /// The screen each attached display is linked to.
    pub(crate) calibrations: HashMap<DisplayId, ScreenId>,
    pub(crate) saved_calibration_ids: Vec<ScreenId>,
    /// For each screen id, whether a new calibration would replace one. That includes a damaged
    /// file, which `saved_calibration_ids` leaves out.
    pub(crate) existing_screens: [bool; ScreenId::COUNT],
    /// The hub's automatic corrections per calibrated screen id, newest first.
    pub(crate) corrections: HashMap<ScreenId, Vec<Correction>>,
    pub(crate) calibration_loading: bool,
    pub(crate) calibration_error: Option<String>,
    /// The screen whose history the Screens page opens with, when another page links to it.
    pub(crate) show_history: Option<ScreenId>,
    /// The calibration that was just restored, while Screens can undo it.
    pub(crate) restored: Option<Restored>,
    pub(crate) linked: Option<Linked>,
    /// The saved links between displays and screens.
    links: Vec<MonitorScreen>,
    /// The screens that were calibrated with high-power markers.
    high_power: HashSet<ScreenId>,
    /// Width over height of the picture each screen was calibrated on.
    picture_aspects: HashMap<ScreenId, f64>,
    calibration_task: Option<Task<()>>,
    alignments: HashMap<[u8; 6], Alignment>,
    /// What the hub last said about the calibrated screens.
    hub_screens: Option<Arc<ScreenGroupList>>,
    /// The hub changed its calibrations while they were being read or changed here.
    calibrations_outdated: bool,
    _hub: Subscription,
    _monitors: Subscription,
}

#[derive(Clone)]
pub(crate) struct WorkspaceHandle(pub(crate) Entity<Workspace>);

impl Global for WorkspaceHandle {}

impl Workspace {
    pub(crate) fn new(cx: &mut Context<Self>) -> Self {
        let hub = cx.global::<HubHandle>().0.clone();
        let subscription = cx.observe(&hub, |this, hub, cx| {
            let only_device = match hub.read(cx).devices.as_slice() {
                [device] => Some(device.uuid),
                _ => None,
            };
            if this.selected_device.is_none() && only_device.is_some() {
                this.selected_device = only_device;
                cx.notify();
            }
            this.follow_screens(cx);
        });
        let selected_device = match hub.read(cx).devices.as_slice() {
            [device] => Some(device.uuid),
            _ => None,
        };
        let monitors = cx.new(MonitorSelection::new);
        let monitors_changed = cx.observe(&monitors, |this, _, cx| this.relink(cx));
        let mut workspace = Self {
            monitors,
            selected_device,
            calibrations: HashMap::new(),
            saved_calibration_ids: Vec::new(),
            existing_screens: [false; ScreenId::COUNT],
            corrections: HashMap::new(),
            calibration_loading: true,
            calibration_error: None,
            show_history: None,
            restored: None,
            linked: None,
            links: Vec::new(),
            high_power: HashSet::new(),
            picture_aspects: HashMap::new(),
            calibration_task: None,
            alignments: HashMap::new(),
            hub_screens: None,
            calibrations_outdated: false,
            _hub: subscription,
            _monitors: monitors_changed,
        };
        workspace.refresh_calibrations(cx);
        workspace
    }

    pub(crate) fn select_device(&mut self, uuid: [u8; 6], cx: &mut Context<Self>) {
        self.selected_device = Some(uuid);
        cx.notify();
    }

    pub(crate) fn alignment(&self, uuid: [u8; 6]) -> Alignment {
        self.alignments.get(&uuid).copied().unwrap_or_default()
    }

    pub(crate) fn set_alignment(
        &mut self,
        uuid: [u8; 6],
        state: Alignment,
        cx: &mut Context<Self>,
    ) {
        self.alignments.insert(uuid, state);
        cx.notify();
    }

    /// The marker power a new calibration of screen `id` starts with. Recalibrating a screen keeps
    /// its high power. Its low power isn't kept for a projector, because calibrations from before
    /// the question was asked all say low.
    pub(crate) fn suggested_power(&self, id: ScreenId, projector: bool) -> MarkerPower {
        MarkerPower::suggested(projector || self.high_power.contains(&id))
    }

    /// The attached display linked to screen `id`, with its index in the display list.
    pub(crate) fn display_of_screen<'a>(
        &self,
        id: ScreenId,
        cx: &'a App,
    ) -> Option<(usize, &'a MonitorInfo)> {
        linked_display(self.monitors.read(cx).monitors(), &self.calibrations, id)
    }

    /// `Screen 1 · Display 2`, or only the screen when no attached display is linked to it.
    pub(crate) fn screen_name(&self, id: ScreenId, cx: &App) -> String {
        match self.display_of_screen(id, cx) {
            Some((index, _)) => format!("{} · Display {}", screen_label(id), index + 1),
            None => screen_label(id),
        }
    }

    /// Reads the calibrations again when the hub has others, because it saves automatic corrections
    /// by itself.
    fn follow_screens(&mut self, cx: &mut Context<Self>) {
        let hub = cx.global::<HubHandle>().0.clone();
        let Some(now) = hub.read(cx).screens.clone() else {
            return;
        };
        let changed = self
            .hub_screens
            .as_ref()
            .is_some_and(|before| before.screens != now.screens);
        self.hub_screens = Some(now);
        if !changed {
            return;
        }
        if self.calibration_loading {
            self.calibrations_outdated = true;
        } else {
            self.read_calibrations(cx);
        }
    }

    pub(crate) fn refresh_calibrations(&mut self, cx: &mut Context<Self>) {
        // A calibration or restore since then would be lost if the earlier links came back.
        self.linked = None;
        self.read_calibrations(cx);
    }

    /// Has the workspace as if its files said that `screen` is calibrated on `monitor`. They are
    /// read on another thread, so whatever they say comes at any moment of a test.
    #[cfg(test)]
    pub(crate) fn have_calibrated(
        &mut self,
        monitor: DisplayId,
        screen: ScreenId,
        cx: &mut Context<Self>,
    ) {
        self.calibration_task = None;
        self.calibration_loading = false;
        self.saved_calibration_ids = vec![screen];
        let attached = self.monitors.read(cx).monitors().iter();
        let calibrated = attached.filter(|info| info.id == monitor);
        self.links = calibrated.map(|info| info.link(screen)).collect();
        self.relink(cx);
    }

    fn read_calibrations(&mut self, cx: &mut Context<Self>) {
        self.calibration_loading = true;
        self.calibrations_outdated = false;
        self.calibration_error = None;
        let load = runtime::spawn(async {
            let state = config::ui_state_async().await;
            let error = state.unreadable(config::ConfigFile::UiState).map(|file| {
                format!(
                    "Couldn't read which display each calibration belongs to. Calibrate the screen again. ({}: {})",
                    file.path.display(),
                    file.reason
                )
            });
            let links = state.into_value().calibration_screens;
            let read = config::screen_calibrations_async().await;
            let mut saved = SavedCalibrations::new(links, &read);
            saved.error = error.or(saved.error);
            tokio::task::spawn_blocking(move || {
                if let Ok(dir) = config::screens_dir() {
                    saved.corrections = ScreenId::all()
                        .zip(saved.existing)
                        .filter(|(_, exists)| *exists)
                        .filter_map(|(id, _)| Some((id, corrections(&dir, id).ok()?)))
                        .filter(|(_, list)| !list.is_empty())
                        .collect();
                }
                saved
            })
            .await
        });
        self.calibration_task = Some(cx.spawn(async move |this, cx| {
            let result = load.await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(Ok(saved)) => {
                        this.links = saved.links;
                        this.saved_calibration_ids = saved.ids;
                        this.existing_screens = saved.existing;
                        this.high_power = saved.high_power;
                        this.picture_aspects = saved.picture_aspects;
                        this.corrections = saved.corrections;
                        this.calibration_error = saved.error;
                        this.relink(cx);
                    }
                    Err(error) | Ok(Err(error)) => {
                        this.calibration_error = Some(format!(
                            "Couldn't read the saved calibrations. To try again, select Check again. ({error})"
                        ));
                    }
                }
                this.calibration_loading = false;
                if this.calibrations_outdated {
                    this.read_calibrations(cx);
                }
                cx.notify();
            });
        }));
    }

    /// Works out which screen each attached display shows, and saves the links that changed.
    fn relink(&mut self, cx: &mut Context<Self>) {
        let (calibrations, relinks) = calibration_assignments(
            &self.links,
            self.monitors.read(cx).monitors(),
            &self.saved_calibration_ids,
        );
        self.calibrations = calibrations;
        if !relinks.is_empty() {
            rewrite(&mut self.links, &relinks);
            let save = cx
                .global::<UiStateWriter>()
                .update(move |state| rewrite(&mut state.calibration_screens, &relinks));
            cx.spawn(async move |_, _| {
                if let Err(error) = save.await {
                    tracing::warn!("Failed to save UI state: {error:?}");
                }
            })
            .detach();
        }
        cx.notify();
    }

    /// Links the display `monitor` to the calibrated screen `screen`, as the user asked.
    pub(crate) fn link_screen(
        &mut self,
        monitor: DisplayId,
        screen: ScreenId,
        cx: &mut Context<Self>,
    ) {
        let monitors = self.monitors.read(cx).monitors();
        let Some(link) = monitors
            .iter()
            .find(|info| info.id == monitor)
            .map(|info| info.link(screen))
        else {
            return;
        };
        let linked = Linked {
            monitor,
            screen,
            taken_from: self
                .display_of_screen(screen, cx)
                .map(|(index, _)| index + 1),
            before: self.links.clone(),
        };
        Self::change_links(
            move |state| state.remember_calibration_screen(link),
            Some(linked),
            cx,
        );
    }

    /// Puts the links back as they were before the last [`Self::link_screen`].
    pub(crate) fn undo_link(&mut self, cx: &mut Context<Self>) {
        let Some(linked) = self.linked.take() else {
            return;
        };
        Self::change_links(
            move |state| state.calibration_screens = linked.before,
            None,
            cx,
        );
    }

    /// Saves `change` to the links, then keeps `linked` to undo it.
    fn change_links(
        change: impl FnOnce(&mut config::UiState) + Send + 'static,
        linked: Option<Linked>,
        cx: &mut Context<Self>,
    ) {
        let save = cx.global::<UiStateWriter>().update(change);
        cx.spawn(async move |this, cx| {
            let saved = save.await;
            let _ = this.update(cx, |this, cx| match saved {
                Ok(state) => {
                    this.links = state.calibration_screens;
                    this.linked = linked;
                    this.relink(cx);
                }
                Err(error) => {
                    this.calibration_error = Some(format!(
                        "Couldn't save which display the calibration belongs to. Select Check again, then try again. ({error})"
                    ));
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Checks whether `monitor` has a different shape from the picture `screen` was calibrated on.
    pub(crate) fn shape_differs(&self, screen: ScreenId, monitor: &MonitorKey) -> bool {
        self.picture_aspects.get(&screen).is_some_and(|picture| {
            (aspect(monitor) / picture - 1.0).abs() > MEASURED_ASPECT_TOLERANCE
        })
    }

    /// What Home asks about `display`, which no screen is linked to.
    pub(crate) fn unlinked(&self, display: &MonitorInfo, cx: &App) -> Unlinked {
        let attached = self.monitors.read(cx).monitors();
        Unlinked::new(&self.saved_calibration_ids, &self.calibrations, |lost| {
            reshaped_screen(&self.links, attached, lost, display)
        })
    }

    /// Puts an earlier calibration back, then rereads the calibrations. The hub reloads the
    /// file on its own.
    pub(crate) fn restore_correction(
        &mut self,
        id: ScreenId,
        at_unix_ms: u64,
        cx: &mut Context<Self>,
    ) {
        let Some(correction) = self
            .corrections
            .get(&id)
            .and_then(|history| history.iter().find(|c| c.at_unix_ms == at_unix_ms))
            .cloned()
        else {
            return;
        };
        self.change_calibration(
            move |dir| restore(dir, &correction).map(Some),
            "Couldn't finish restoring the calibration.",
            cx,
        );
    }

    /// Brings back the calibration and the history that the last restore replaced.
    pub(crate) fn undo_restore(&mut self, cx: &mut Context<Self>) {
        let Some(restored) = self.restored.clone() else {
            return;
        };
        self.change_calibration(
            move |dir| undo_restore(dir, &restored).map(|()| None),
            "Couldn't undo the restore.",
            cx,
        );
    }

    /// Runs `change` on the saved calibrations, then rereads them. It returns what can be undone.
    fn change_calibration(
        &mut self,
        change: impl FnOnce(&Path) -> std::io::Result<Option<Restored>> + Send + 'static,
        failure: &'static str,
        cx: &mut Context<Self>,
    ) {
        self.calibration_loading = true;
        cx.notify();
        let done = runtime::spawn(async move {
            tokio::task::spawn_blocking(move || {
                let _guard = lock_calibrations_blocking();
                change(&config::screens_dir().map_err(std::io::Error::other)?)
            })
            .await
            .map_err(std::io::Error::other)?
        });
        cx.spawn(async move |this, cx| {
            let result = done
                .await
                .map_err(std::io::Error::other)
                .and_then(|result| result);
            let _ = this.update(cx, |this, cx| match result {
                Ok(restored) => {
                    this.restored = restored;
                    this.refresh_calibrations(cx);
                }
                Err(error) => {
                    this.calibration_loading = false;
                    this.calibration_error = Some(format!(
                        "{failure} Select Check again to see the saved calibration. ({error})"
                    ));
                    cx.notify();
                }
            });
        })
        .detach();
    }
}

/// The largest relative difference between two resolutions' aspect ratios that rounding
/// explains, such as 1366 × 768 against 1920 × 1080.
const ROUNDED_ASPECT_TOLERANCE: f64 = 0.005;
/// The same for the shape of a calibrated picture, which is measured and carries that error.
const MEASURED_ASPECT_TOLERANCE: f64 = 0.05;

/// A saved link to rewrite: what was read, and what replaces it.
struct Relink {
    from: MonitorScreen,
    to: MonitorScreen,
}

fn aspect(monitor: &MonitorKey) -> f64 {
    f64::from(monitor.width) / f64::from(monitor.height)
}

fn same_shape(a: &MonitorKey, b: &MonitorKey) -> bool {
    (aspect(a) / aspect(b) - 1.0).abs() < ROUNDED_ASPECT_TOLERANCE
}

/// Width over height of the picture a screen was calibrated on.
fn picture_aspect(calibration: &ScreenCalibration<f32>) -> Option<f64> {
    let (width, height) = calibration.picture_size()?;
    Some(f64::from(width / height))
}

fn same_place(a: &MonitorKey, b: &MonitorKey) -> bool {
    (a.x, a.y, a.width, a.height) == (b.x, b.y, b.width, b.height)
}

/// The display name a link was saved under. Older settings files keep it in the key.
fn saved_name(link: &MonitorScreen) -> Option<&str> {
    link.display
        .as_deref()
        .or(link.monitor.name.as_deref())
        .filter(|name| !name.is_empty())
}

/// Checks whether `link` was saved on the port that `display` is on.
fn same_port(link: &MonitorScreen, display: &MonitorInfo) -> bool {
    match &display.device_path {
        Some(path) => link.device_path.as_ref() == Some(path),
        None => display.os_name.is_some() && link.display == display.os_name,
    }
}

/// The one item of `items`, or `None` when there are none or several.
fn only<T>(mut items: impl Iterator<Item = T>) -> Option<T> {
    let first = items.next()?;
    items.next().is_none().then_some(first)
}

/// The one candidate of the highest rank.
fn only_best<R: Ord>(
    candidates: impl Iterator<Item = usize> + Clone,
    rank: impl Fn(usize) -> R,
) -> Option<usize> {
    let top = candidates.clone().map(&rank).max()?;
    only(candidates.filter(|&index| rank(index) == top))
}

/// Gives each display the link that names its monitor, if the picture keeps its shape. Monitors
/// that share an identity are told apart by their port, then their name, then their place.
///
/// After `OutputConfigurationStore::findOutputIndex` in `KWin`.
fn claim_by_identity(
    links: &[MonitorScreen],
    attached: &[MonitorInfo],
    claims: &mut [Option<usize>],
) {
    #[derive(Clone, Copy)]
    enum By {
        Identity,
        DevicePath,
        Name,
        Place,
    }
    for by in [By::Identity, By::DevicePath, By::Name, By::Place] {
        for (number, display) in attached.iter().enumerate() {
            if claims[number].is_some() || display.identity.is_none() {
                continue;
            }
            let twins = || {
                attached
                    .iter()
                    .enumerate()
                    .filter(|(_, other)| other.identity == display.identity)
            };
            let candidates = (0..links.len()).filter(|&index| {
                links[index].identity == display.identity
                    && same_shape(&links[index].monitor, &display.key)
                    && !claims.contains(&Some(index))
            });
            let claim = match by {
                By::Identity => only(candidates).filter(|_| twins().count() == 1),
                By::DevicePath => only(candidates.filter(|&index| {
                    display.device_path.is_some() && links[index].device_path == display.device_path
                })),
                By::Name => only(candidates.filter(|&index| {
                    display.os_name.is_some() && links[index].display == display.os_name
                })),
                By::Place => only(
                    candidates.filter(|&index| same_place(&links[index].monitor, &display.key)),
                )
                .filter(|_| {
                    let here = twins().filter(|(other, info)| {
                        claims[*other].is_none() && same_place(&info.key, &display.key)
                    });
                    here.count() == 1
                }),
            };
            claims[number] = claim;
        }
    }
}

/// Gives the displays that are still without a link the one saved for their place without an
/// identity: under their name first, then under none or that of a display that is not attached,
/// if no other display is in that place. A platform that tells nothing about a display takes
/// whatever was saved for its place.
fn claim_by_place(links: &[MonitorScreen], attached: &[MonitorInfo], claims: &mut [Option<usize>]) {
    for by_name in [true, false] {
        for (number, display) in attached.iter().enumerate() {
            if claims[number].is_some() {
                continue;
            }
            let here =
                (0..links.len()).filter(|&index| same_place(&links[index].monitor, &display.key));
            let claim = if display.os_name.is_none() && display.identity.is_none() {
                only_best(here, |index| {
                    let link = &links[index];
                    (
                        link.display.is_none() && link.identity.is_none(),
                        link.monitor.name.is_none(),
                    )
                })
            } else {
                let old = here.filter(|&index| {
                    links[index].identity.is_none() && !claims.contains(&Some(index))
                });
                if by_name {
                    only(old.filter(|&index| {
                        display.os_name.is_some()
                            && saved_name(&links[index]) == display.os_name.as_deref()
                    }))
                } else {
                    let alone = attached
                        .iter()
                        .filter(|other| same_place(&other.key, &display.key))
                        .count()
                        == 1;
                    let unclaimed_name = old.filter(|&index| {
                        saved_name(&links[index]).is_none_or(|name| {
                            attached
                                .iter()
                                .all(|other| other.os_name.as_deref() != Some(name))
                        })
                    });
                    only_best(unclaimed_name, |index| links[index].monitor.name.is_none())
                        .filter(|_| alone)
                }
            };
            claims[number] = claim;
        }
    }
}

/// Links the attached displays to calibrated screens. The second value lists the saved links to
/// rewrite, so that each records its display's monitor, place, and name.
fn calibration_assignments(
    links: &[MonitorScreen],
    attached: &[MonitorInfo],
    saved_calibration_ids: &[ScreenId],
) -> (HashMap<DisplayId, ScreenId>, Vec<Relink>) {
    let mut claims = vec![None; attached.len()];
    claim_by_identity(links, attached, &mut claims);
    claim_by_place(links, attached, &mut claims);

    let mut assignments = HashMap::new();
    let mut relinks = Vec::new();
    for (display, claim) in attached.iter().zip(claims) {
        let Some(index) = claim else {
            continue;
        };
        let link = &links[index];
        if !saved_calibration_ids.contains(&link.screen_id) {
            continue;
        }
        assignments.insert(display.id, link.screen_id);
        let new = display.link(link.screen_id);
        // A name alone never replaces what was saved with a link.
        let learned = display.identity.is_some()
            || (display.os_name.is_some() && link.display.is_none() && link.identity.is_none());
        if learned && new != *link {
            relinks.push(Relink {
                from: link.clone(),
                to: new,
            });
        }
    }
    (assignments, relinks)
}

/// Applies `relinks` to the links that are still as they were read.
fn rewrite(links: &mut [MonitorScreen], relinks: &[Relink]) {
    for relink in relinks {
        if let Some(link) = links.iter_mut().find(|link| **link == relink.from) {
            *link = relink.to.clone();
        }
    }
}

/// The screen among `lost` that was calibrated on `display`'s monitor, when its shape has changed
/// since. `None` when the monitor can't be told from another.
fn reshaped_screen(
    links: &[MonitorScreen],
    attached: &[MonitorInfo],
    lost: &[ScreenId],
    display: &MonitorInfo,
) -> Option<ScreenId> {
    display.identity.as_ref()?;
    let twins = attached
        .iter()
        .filter(|other| other.identity == display.identity)
        .count();
    let changed = links.iter().filter(|link| {
        link.identity == display.identity
            && lost.contains(&link.screen_id)
            && !same_shape(&link.monitor, &display.key)
    });
    only(changed.filter(|link| twins == 1 || same_port(link, display))).map(|link| link.screen_id)
}

/// The attached display linked to screen `id`, with its index in the display list.
pub(crate) fn linked_display<'a>(
    monitors: &'a [MonitorInfo],
    calibrations: &HashMap<DisplayId, ScreenId>,
    id: ScreenId,
) -> Option<(usize, &'a MonitorInfo)> {
    monitors
        .iter()
        .enumerate()
        .find(|(_, monitor)| calibrations.get(&monitor.id) == Some(&id))
}

/// What Home asks about a display that no screen is linked to.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Unlinked {
    /// Every calibrated screen has its display, so this one is new.
    New,
    /// This display's monitor was calibrated as this screen, at another shape.
    Reshaped(ScreenId),
    /// These calibrated screens have no display, and any of them could be this one.
    Lost(Vec<ScreenId>),
}

impl Unlinked {
    pub(crate) fn new(
        saved: &[ScreenId],
        calibrations: &HashMap<DisplayId, ScreenId>,
        reshaped: impl FnOnce(&[ScreenId]) -> Option<ScreenId>,
    ) -> Self {
        let lost: Vec<ScreenId> = saved
            .iter()
            .copied()
            .filter(|id| !calibrations.values().any(|linked| linked == id))
            .collect();
        if lost.is_empty() {
            Self::New
        } else {
            reshaped(&lost).map_or(Self::Lost(lost), Self::Reshaped)
        }
    }
}

#[cfg(test)]
mod tests;
