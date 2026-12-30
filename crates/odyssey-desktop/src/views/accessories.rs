//! Marker boards and shot sensors on the Devices page: the ones that are paired, and the ones
//! nearby that can be.

pub(crate) mod edits;
pub(crate) mod radios;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::num::NonZeroU64;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use gpui::component::IndexPath;
use gpui::component::searchable_list::SearchableListItem;
use gpui::component::select::{Select, SelectEvent, SelectState};
use gpui::{
    AnyElement, AppContext as _, Context, Div, ElementId, Entity, IntoElement as _,
    ParentElement as _, Rgba, SharedString, Styled as _, Subscription, Task, Window, div, px,
};
use odyssey_common::ScreenId;
use odyssey_hub_common::accessory::{
    AccessoryAssignment, AccessoryConnectionInfo, AccessoryConnectionState, AccessoryInfo,
    AccessoryInfoMap, AccessoryMap, AccessoryProblem, AccessoryRadio, AccessoryRadioInfo,
    AccessoryType, DiscoveredAccessory, MarkerUpdateStep, NewAccessory,
};
use odyssey_hub_common::firmware_version::{FirmwareChannel, FirmwareVersion};
use odyssey_hub_server::firmware;

use super::devices::{Sheet, fact};
use crate::components::firmware_update::percent_complete;
use crate::components::ui::{self, AlertKind, ButtonKind, button};
use crate::components::wizard::Icon;
use crate::hub::{Hub, HubHandle, MarkerUpdate};
use crate::runtime;
use crate::theme::Palette;
use crate::views::calibrate::automatic::screens::screen_label;
use crate::views::device_label::format_address;

const DROPDOWN_WIDTH: f32 = 200.0;

/// Parses a selected UUID. `None` stands for unassigned or invalid.
fn parse_assignment(selected: &str) -> Option<NonZeroU64> {
    let uuid = selected.parse::<u64>().ok()?;
    NonZeroU64::new(uuid)
}

fn parse_screen(selected: &str) -> Option<ScreenId> {
    let id = ScreenId::new(selected.parse().ok()?);
    id.is_tracked().then_some(id)
}

/// A connected device an accessory can be assigned to: the uuid the hub
/// matches on, and its name.
type DeviceChoice = (NonZeroU64, String);

/// One entry of an assignment dropdown. The value is what
/// [`parse_assignment`] reads: empty for "Unassigned", else the uuid.
#[derive(Clone, PartialEq)]
struct Choice {
    value: String,
    label: SharedString,
}

impl SearchableListItem for Choice {
    type Value = String;

    fn title(&self) -> SharedString {
        self.label.clone()
    }

    fn value(&self) -> &String {
        &self.value
    }
}

fn assignment_value(assignment: Option<NonZeroU64>) -> String {
    assignment.map_or_default(|uuid| uuid.to_string())
}

/// An accessory's assignment dropdown, and what it was last set to show.
struct AssignSelect {
    state: Entity<SelectState<Vec<Choice>>>,
    /// `None` forces the next render to set the choices and selection again.
    shown: Option<(Vec<Choice>, String)>,
    _confirm: Subscription,
}

struct NearbyAccessory<'a> {
    accessory: &'a DiscoveredAccessory,
    radios: Vec<&'a AccessoryRadioInfo>,
}

fn nearby_accessories<'a>(
    radios: &'a [AccessoryRadioInfo],
    configured: &AccessoryInfoMap,
) -> Vec<NearbyAccessory<'a>> {
    let mut nearby = BTreeMap::<_, NearbyAccessory<'a>>::new();
    for radio in radios {
        if !radio.available || !radio.accessory_supported {
            continue;
        }
        for accessory in &radio.nearby {
            if configured.contains_key(&accessory.address) {
                continue;
            }
            let entry = nearby
                .entry(accessory.address)
                .or_insert_with(|| NearbyAccessory {
                    accessory,
                    radios: Vec::new(),
                });
            if entry.accessory.name.is_empty() && !accessory.name.is_empty() {
                entry.accessory = accessory;
            }
            if !entry.radios.iter().any(|seen| seen.radio == radio.radio) {
                entry.radios.push(radio);
            }
        }
    }
    nearby.into_values().collect()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PairingWindow {
    Unknown,
    Closed,
    Open,
}

fn unix_time_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(u64::MAX, |elapsed| {
            u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX)
        })
}

fn pairing_window(expires_at_ms: Option<u64>, now_ms: u64) -> PairingWindow {
    match expires_at_ms {
        None => PairingWindow::Unknown,
        Some(deadline) if deadline > now_ms => PairingWindow::Open,
        Some(_) => PairingWindow::Closed,
    }
}

fn pairing_expiry(
    radios: &[AccessoryRadioInfo],
    route: &AccessoryRadio,
    id: [u8; 6],
) -> Option<u64> {
    radios::find_radio(radios, route)?
        .nearby
        .iter()
        .find(|accessory| accessory.address == id)?
        .pairing_window_expires_at_ms
}

/// What to do to pair a marker board, and the color of the text.
fn pairing_hint(expires_at_ms: Option<u64>, p: &Palette) -> (String, Rgba) {
    let now = unix_time_ms();
    match pairing_window(expires_at_ms, now) {
        PairingWindow::Open => (
            format!(
                "Ready to pair · {} seconds left",
                expires_at_ms
                    .unwrap_or(now)
                    .saturating_sub(now)
                    .div_ceil(1000)
            ),
            p.success,
        ),
        PairingWindow::Closed => (
            "Press and hold the power button on the marker board for 3 seconds, until its light turns blue.".into(),
            p.fg_muted,
        ),
        PairingWindow::Unknown => (
            "Odyssey can't tell if the marker board is ready to pair. Make sure it's turned on and within range. If this keeps happening, check for firmware updates.".into(),
            p.warning_ink,
        ),
    }
}

/// A paired accessory among the other devices.
pub(super) struct Listed {
    pub(super) id: [u8; 6],
    pub(super) name: String,
    /// A marker board. Everything else is a shot sensor.
    pub(super) is_board: bool,
    pub(super) reachable: bool,
    pub(super) status: Div,
    pub(super) note: Option<String>,
}

/// The connection of a paired accessory.
struct Link<'a> {
    state: AccessoryConnectionState,
    connection: Option<&'a AccessoryConnectionInfo>,
    /// Its firmware is being updated over Bluetooth. The hub then has no other connection to it.
    updating: bool,
    radio: Option<&'a AccessoryRadioInfo>,
}

impl Link<'_> {
    fn is_away(&self) -> bool {
        self.state == AccessoryConnectionState::OutOfRange
    }

    fn problem(&self) -> Option<&AccessoryProblem> {
        self.connection?.problem.as_ref()
    }

    fn words(&self) -> (&'static str, Icon) {
        if self.updating {
            return ("Updating…", Icon::Info);
        }
        link_words(self.state, self.problem())
    }
}

const fn link_words(
    state: AccessoryConnectionState,
    problem: Option<&AccessoryProblem>,
) -> (&'static str, Icon) {
    match state {
        AccessoryConnectionState::Idle => ("Connects when needed", Icon::Check),
        AccessoryConnectionState::Connecting => ("Connecting…", Icon::Info),
        AccessoryConnectionState::Connected => ("Connected", Icon::Check),
        AccessoryConnectionState::Failed => ("Couldn't connect", Icon::Warning),
        AccessoryConnectionState::RadioUnavailable => {
            let words = match problem {
                Some(AccessoryProblem::DongleUnplugged) => "Dongle not plugged in",
                Some(AccessoryProblem::RadioOff) => "Bluetooth is turned off",
                _ => "Bluetooth unavailable",
            };
            (words, Icon::Warning)
        }
        AccessoryConnectionState::OutOfRange => ("Off or not within range", Icon::Info),
    }
}

fn link_status((words, glyph): (&'static str, Icon), p: &Palette) -> Div {
    let ink = match glyph {
        Icon::Check => p.success_ink,
        Icon::Warning => p.warning_ink,
        _ => p.fg_muted,
    };
    ui::status(glyph, ink, words, p)
}

pub(super) struct AccessoriesView {
    hub: Entity<Hub>,
    /// What the hub has, as shown.
    known: AccessoryMap,
    infos: AccessoryInfoMap,
    radio_selects: HashMap<[u8; 6], AssignSelect>,
    radio_drafts: HashMap<[u8; 6], AccessoryRadio>,
    edit_error: Option<String>,
    /// Accessories with a change that the hub hasn't answered yet.
    saving: HashSet<[u8; 6]>,
    enrolling: Option<[u8; 6]>,
    resetting: Option<[u8; 6]>,
    marker_bundled: Option<FirmwareVersion>,
    selects: HashMap<[u8; 6], AssignSelect>,
    _pairing_clock: Task<()>,
}

impl AccessoriesView {
    pub(super) fn new(cx: &mut Context<'_, Self>) -> Self {
        let hub = cx.global::<HubHandle>().0.clone();
        cx.observe(&hub, |this, _, cx| this.sync(cx)).detach();
        let pairing_clock = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                let now = unix_time_ms();
                if this
                    .update(cx, |this, cx| {
                        let ticking = this
                            .hub
                            .read(cx)
                            .accessory_radios
                            .iter()
                            .flat_map(|radio| &radio.nearby)
                            .any(|accessory| {
                                accessory
                                    .pairing_window_expires_at_ms
                                    .is_some_and(|deadline| {
                                        deadline != 0 && deadline.saturating_add(1000) > now
                                    })
                            });
                        if ticking {
                            cx.notify();
                        }
                    })
                    .is_err()
                {
                    break;
                }
            }
        });
        let bundled =
            runtime::spawn(async { tokio::task::spawn_blocking(marker_bundled_version).await });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(version))) = bundled.await {
                let _ = this.update(cx, |this, cx| {
                    this.marker_bundled = Some(version);
                    cx.notify();
                });
            }
        })
        .detach();
        let mut this = Self {
            hub,
            known: AccessoryMap::new(),
            infos: AccessoryInfoMap::new(),
            radio_selects: HashMap::new(),
            radio_drafts: HashMap::new(),
            edit_error: None,
            saving: HashSet::new(),
            enrolling: None,
            resetting: None,
            marker_bundled: None,
            selects: HashMap::new(),
            _pairing_clock: pairing_clock,
        };
        this.sync(cx);
        this
    }

    /// Takes over the hub's list if it changed.
    fn sync(&mut self, cx: &mut Context<'_, Self>) {
        cx.notify();
        let map = &self.hub.read(cx).accessories;
        if self.known == *map {
            return;
        }
        let map = map.clone();
        let infos: AccessoryInfoMap = map
            .iter()
            .map(|(id, (info, _))| (*id, info.clone()))
            .collect();
        // A change that went through means the failure the message described is over. An accessory
        // that connects or leaves says nothing about it.
        if self.infos != infos {
            self.infos = infos;
            self.edit_error = None;
        }
        self.known = map;
    }

    /// A tracker that an accessory is assigned to, while it isn't connected.
    fn absent_tracker(&self, uuid: NonZeroU64, cx: &Context<'_, Self>) -> String {
        let [address @ .., _, _] = uuid.get().to_le_bytes();
        format!("{} (not connected)", self.hub.read(cx).name_of(address))
    }

    fn is_connected(&self, id: [u8; 6]) -> bool {
        self.known.get(&id).is_some_and(|(_, connected)| *connected)
    }

    /// After a rejected edit, so each dropdown goes back to what the hub has.
    fn forget_shown_assignments(&mut self) {
        for select in self.selects.values_mut() {
            select.shown = None;
        }
        for select in self.radio_selects.values_mut() {
            select.shown = None;
        }
    }

    /// Keeps one dropdown per accessory: screens for boards, trackers for impacts.
    fn sync_selects(
        &mut self,
        device_choices: &[DeviceChoice],
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        self.selects.retain(|id, _| self.infos.contains_key(id));

        let mut choices = vec![Choice {
            value: String::new(),
            label: "No tracker".into(),
        }];
        choices.extend(device_choices.iter().map(|(uuid, label)| Choice {
            value: uuid.to_string(),
            label: label.into(),
        }));

        for (id, info) in &self.infos {
            let marker = info.ty == AccessoryType::MarkerControlBoard;
            let mut choices = if marker {
                std::iter::once(Choice {
                    value: String::new(),
                    label: "No screen".into(),
                })
                .chain(ScreenId::all().map(|id| Choice {
                    value: id.get().to_string(),
                    label: screen_label(id).into(),
                }))
                .collect::<Vec<_>>()
            } else {
                choices.clone()
            };
            let wanted = if marker {
                info.screen_id.map_or_default(|id| id.get().to_string())
            } else {
                assignment_value(info.assignment)
            };
            if !marker
                && let Some(uuid) = info.assignment
                && !choices.iter().any(|choice| choice.value == wanted)
            {
                choices.push(Choice {
                    value: wanted.clone(),
                    label: self.absent_tracker(uuid, cx).into(),
                });
            }
            let selected = choices
                .iter()
                .position(|choice| choice.value == wanted)
                .map(IndexPath::new);
            let select = self.selects.entry(*id).or_insert_with(|| {
                let state = cx.new(|cx| SelectState::new(choices.clone(), selected, window, cx));
                let id = *id;
                let confirm = cx.subscribe(
                    &state,
                    move |this, _, event: &SelectEvent<Vec<Choice>>, cx| {
                        let SelectEvent::Confirm(Some(value)) = event else {
                            return;
                        };
                        if marker {
                            let screen = parse_screen(value);
                            if !value.is_empty() && screen.is_none() {
                                return;
                            }
                            if this
                                .infos
                                .get(&id)
                                .is_some_and(|info| info.screen_id != screen)
                            {
                                this.assign(id, screen.map(AccessoryAssignment::Screen), cx);
                            }
                            return;
                        }
                        let assignment = parse_assignment(value);
                        if !value.is_empty() && assignment.is_none() {
                            return;
                        }
                        if this
                            .infos
                            .get(&id)
                            .is_some_and(|info| info.assignment == assignment)
                        {
                            return;
                        }
                        this.assign(id, assignment.map(AccessoryAssignment::device), cx);
                    },
                );
                AssignSelect {
                    state,
                    shown: Some((choices.clone(), wanted.clone())),
                    _confirm: confirm,
                }
            });
            let current = (choices.clone(), wanted);
            if select.shown.as_ref() != Some(&current) {
                select.state.update(cx, |state, cx| {
                    state.set_items(current.0.clone(), window, cx);
                    state.set_selected_index(selected, window, cx);
                });
                select.shown = Some(current);
            }
        }
    }

    fn dropdown(&self, id: [u8; 6], select: &AssignSelect, label: String) -> Div {
        div().flex_none().w(px(DROPDOWN_WIDTH)).child(
            Select::new(&select.state)
                .menu_width(px(320.0))
                .disabled(self.is_changing(id))
                .accessibility_label(label),
        )
    }

    /// How this computer reaches a paired accessory right now. `updating` is the board whose
    /// update runs.
    fn link<'a>(
        &self,
        id: [u8; 6],
        radios: &'a [AccessoryRadioInfo],
        updating: Option<[u8; 6]>,
    ) -> Link<'a> {
        let radio = radios::find_radio(radios, &self.infos[&id].radio);
        let connection = radio.and_then(|radio| {
            radio
                .connections
                .iter()
                .find(|connection| connection.address == id)
        });
        Link {
            // The hub lists the connection of one that was only just added a moment later.
            state: connection.map_or(AccessoryConnectionState::Connecting, |connection| {
                connection.state
            }),
            connection,
            updating: updating == Some(id),
            radio,
        }
    }

    /// The version a paired board runs, and whether this app has a newer one.
    fn firmware(&self, link: &Link<'_>) -> (Option<FirmwareVersion>, bool) {
        let installed = link
            .connection
            .and_then(|connection| connection.firmware_version.as_deref())
            .and_then(|version| version.parse::<FirmwareVersion>().ok());
        let newer = installed
            .zip(self.marker_bundled)
            .is_some_and(|(installed, bundled)| {
                installed.channel == FirmwareChannel::Dev || installed < bundled
            });
        (installed, newer)
    }

    fn list_one(&self, id: [u8; 6], hub: &Hub, p: &Palette) -> Listed {
        let radios = &hub.accessory_radios;
        let updating = hub.marker_update.as_ref().and_then(MarkerUpdate::running);
        let info = &self.infos[&id];
        let is_board = info.ty == AccessoryType::MarkerControlBoard;
        let link = self.link(id, radios, updating);
        let reachable = !link.is_away() && link.state != AccessoryConnectionState::RadioUnavailable;
        Listed {
            id,
            name: info.name.clone(),
            is_board,
            reachable,
            status: link_status(link.words(), p),
            note: if is_board && self.firmware(&link).1 {
                Some("Firmware update".into())
            } else if is_board {
                info.screen_id.map(screen_label)
            } else {
                Some("Shot sensor".into())
            },
        }
    }

    /// The paired accessories, connected ones first.
    pub(super) fn listed(&self, p: &Palette, cx: &Context<'_, Self>) -> Vec<Listed> {
        let hub = self.hub.read(cx);
        let mut ids: Vec<_> = self.infos.keys().copied().collect();
        ids.sort_by_key(|id| {
            let is_board = self.infos[id].ty == AccessoryType::MarkerControlBoard;
            (!is_board, !self.is_connected(*id), *id)
        });
        ids.into_iter()
            .map(|id| self.list_one(id, hub, p))
            .collect()
    }

    /// What the page of a paired accessory shows. `None` once it is forgotten.
    pub(super) fn sheet(
        &self,
        id: [u8; 6],
        p: &Palette,
        cx: &mut Context<'_, Self>,
    ) -> Option<(Listed, Sheet)> {
        let info = self.infos.get(&id)?;
        let hub = self.hub.read(cx);
        let radios = hub.accessory_radios.clone();
        let update = hub.marker_update.clone();
        let listed = self.list_one(id, hub, p);
        let is_board = listed.is_board;
        let updating = update.as_ref().and_then(MarkerUpdate::running);
        let link = self.link(id, &radios, updating);
        let (installed, newer) = self.firmware(&link);
        let usable = link
            .radio
            .is_some_and(|radio| radio.available && radio.accessory_supported);

        let mut sheet = Sheet {
            facts: vec![("Status", fact(link.words().0))],
            ..Sheet::default()
        };
        if let Some(installed) = installed {
            sheet.facts.push(("Firmware", fact(installed.to_string())));
        }
        sheet.facts.push(("Address", fact(format_address(id))));

        if let Some(problem) = link.problem() {
            let text = radios::accessory_problem_text(&info.radio, link.state, problem);
            sheet
                .notices
                .push(ui::alert(AlertKind::Danger, p, text).into_any_element());
        }
        if let Some(update) = update.filter(|update| update.board == id) {
            sheet.notices.push(BoardUpdate::of(&update).render(p));
        }
        if is_board && !link.is_away() && newer && !link.updating {
            sheet.action = Some(
                button("marker-ota", "Update firmware", ButtonKind::Primary, p)
                    .disabled(!usable || updating.is_some())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.hub.update(cx, |hub, cx| hub.update_marker(id, cx));
                    })),
            );
        }

        let (label, note) = if is_board {
            ("Screen", "The markers turn on while you use this screen.")
        } else {
            ("Tracker", "Tells Odyssey when you fire this tracker.")
        };
        if let Some(select) = self.selects.get(&id) {
            let select = self.dropdown(id, select, format!("{label} for {}", info.name));
            sheet
                .rows
                .push(ui::row(p, label, Some(note.into()), select).into_any_element());
        }
        // Another connection may hear one that its own doesn't, and then it can move there.
        if !link.is_away() || is_heard(&radios, id) {
            sheet.rows.push(self.radio_row(id, info, &radios, p, cx));
        }
        if is_board && !link.is_away() {
            let label = if self.resetting == Some(id) {
                "Resetting…"
            } else {
                "Reset"
            };
            let reset = button("reset-auto", label, ButtonKind::Secondary, p)
                .small()
                .disabled(self.is_radio_busy() || self.is_changing(id) || link.updating || !usable)
                .on_click(cx.listener(move |this, _, _, cx| this.reset_marker_mode(id, cx)));
            let note = "If the markers stay on after you're done, reset it.";
            sheet
                .rows
                .push(ui::row(p, "Automatic mode", Some(note.into()), reset).into_any_element());
        }
        let forget = button("forget-accessory", "Forget", ButtonKind::Secondary, p)
            .small()
            .disabled(self.is_changing(id) || link.updating)
            .on_click(cx.listener(move |this, _, _, cx| this.forget(id, cx)));
        let note = "To use it again, you'll have to pair it again.";
        sheet
            .rows
            .push(ui::row(p, "Pairing", Some(note.into()), forget).into_any_element());
        Some((listed, sheet))
    }

    fn nearby_row(
        &self,
        nearby: &NearbyAccessory<'_>,
        several: bool,
        p: &Palette,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        let accessory = nearby.accessory;
        let id = accessory.address;
        let ty = accessory.ty;
        let name = if accessory.name.is_empty() {
            ty.name().to_string()
        } else {
            accessory.name.clone()
        };
        let name = if several {
            format!("{name} · {:02X}{:02X}", id[4], id[5])
        } else {
            name
        };
        let route = self
            .radio_drafts
            .get(&id)
            .unwrap_or(&nearby.radios[0].radio)
            .clone();
        let route_info = nearby.radios.iter().find(|radio| radio.radio == route);
        let expires = route_info
            .and_then(|radio| radio.nearby.iter().find(|seen| seen.address == id))
            .and_then(|seen| seen.pairing_window_expires_at_ms);
        let is_board = ty == AccessoryType::MarkerControlBoard;
        let ready = !is_board || pairing_window(expires, unix_time_ms()) == PairingWindow::Open;
        // With one connection that sees it, there is nothing to choose.
        let select = self
            .radio_selects
            .get(&id)
            .filter(|_| nearby.radios.len() > 1)
            .map(|select| self.dropdown(id, select, format!("Bluetooth connection for {name}")));
        let label = if self.enrolling == Some(id) {
            "Pairing…"
        } else {
            "Pair"
        };
        let pair = button(
            (ElementId::from(format_address(id)), "add"),
            label,
            ButtonKind::Secondary,
            p,
        )
        .disabled(self.is_radio_busy() || route_info.is_none() || !ready)
        .on_click(cx.listener({
            let accessory = NewAccessory {
                name: name.clone(),
                ty,
                radio: route,
            };
            move |this, _, _, cx| this.enroll(id, accessory.clone(), cx)
        }));
        let hint = if is_board {
            pairing_hint(expires, p).0
        } else {
            "Shot sensor".into()
        };
        let controls = div()
            .flex()
            .items_center()
            .gap_2()
            .children(select)
            .child(pair);
        ui::row(p, name, Some(hint.into()), controls).into_any_element()
    }

    /// The accessories that can be paired.
    pub(super) fn nearby(&self, p: &Palette, cx: &mut Context<'_, Self>) -> Div {
        let radios = self.hub.read(cx).accessory_radios.clone();
        let nearby = nearby_accessories(&radios, &self.infos);
        let mut rows = vec![
            ui::row(
                p,
                "Marker boards and shot sensors nearby",
                Some(
                    "Turn the accessory on and keep it within range. DryFireMag and MantisX work with Odyssey."
                        .into(),
                ),
                div(),
            )
            .into_any_element(),
        ];
        if nearby.is_empty() {
            rows.push(
                div()
                    .px_5()
                    .py_4()
                    .child(ui::status(Icon::Info, p.fg_muted, "Searching…", p))
                    .into_any_element(),
            );
        }
        rows.extend(nearby.iter().map(|entry| {
            let same = |other: &&NearbyAccessory<'_>| {
                (other.accessory.ty, &other.accessory.name)
                    == (entry.accessory.ty, &entry.accessory.name)
            };
            let several = nearby.iter().filter(same).count() > 1;
            self.nearby_row(entry, several, p, cx)
        }));
        ui::rows(p, rows)
    }

    /// Why accessories don't work, and what went wrong with the last change.
    pub(super) fn problems(&self, p: &Palette, cx: &Context<'_, Self>) -> Vec<AnyElement> {
        let radios = self.hub.read(cx).accessory_radio_error.clone();
        let radios = radios.map(|error| (AlertKind::Warning, error));
        let edit = self
            .edit_error
            .clone()
            .map(|error| (AlertKind::Danger, error));
        radios
            .into_iter()
            .chain(edit)
            .map(|(kind, error)| ui::alert(kind, p, error).into_any_element())
            .collect()
    }

    /// Brings the dropdowns up to date. Every frame needs it before it draws an accessory.
    pub(super) fn prepare(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        let hub = self.hub.read(cx);
        let trackers: Vec<DeviceChoice> = hub
            .devices
            .iter()
            .filter_map(|device| {
                let mut bytes = [0u8; 8];
                bytes[..6].copy_from_slice(&device.uuid);
                Some((
                    NonZeroU64::new(u64::from_le_bytes(bytes))?,
                    crate::views::device_label_in(device, &hub.devices),
                ))
            })
            .collect();
        let radios = hub.accessory_radios.clone();
        self.sync_selects(&trackers, window, cx);
        let nearby = nearby_accessories(&radios, &self.infos);
        self.sync_radio_selects(&radios, &nearby, window, cx);
    }
}

/// The marker firmware this Desktop installs over Bluetooth, if its pack carries one.
fn marker_bundled_version() -> Option<FirmwareVersion> {
    let manifest = firmware::load_manifest().ok()?;
    let desktop = semver::Version::parse(env!("ODYSSEY_BUILD_VERSION")).ok()?;
    let entry = firmware::select_firmware(
        &manifest,
        "marker-control-board",
        &desktop,
        &semver::Version::new(0, 0, 0),
    )
    .offered?;
    firmware::read_marker_ota(&entry.version, entry.files.get("app")?).ok()?;
    entry.version.parse().ok()
}

/// What the page of a board says about its update over Bluetooth.
#[derive(Debug, PartialEq, Eq)]
enum BoardUpdate {
    Running { text: String, percent: usize },
    Done(String),
    Failed(String),
}

impl BoardUpdate {
    fn of(update: &MarkerUpdate) -> Self {
        let (text, percent) = match &update.step {
            None => ("Connecting to the marker board…".into(), 0),
            Some(Ok(MarkerUpdateStep::Sending { sent, total })) if sent < total => {
                let percent = percent_complete(*sent as usize, *total as usize);
                let text = format!("Updating the firmware… {percent}%. Keep the board turned on.");
                (text, percent)
            }
            Some(Ok(MarkerUpdateStep::Sending { .. })) => {
                ("Restarting the marker board…".into(), 100)
            }
            Some(Ok(MarkerUpdateStep::Installed(version))) => {
                return Self::Done(format!("The marker board now has firmware {version}."));
            }
            Some(Ok(MarkerUpdateStep::AlreadyCurrent(version))) => {
                return Self::Done(format!(
                    "The marker board already has the newest firmware, {version}."
                ));
            }
            Some(Err(failed)) => return Self::Failed(failed.clone()),
        };
        Self::Running { text, percent }
    }

    fn render(self, p: &Palette) -> AnyElement {
        match self {
            Self::Running { text, percent } => div()
                .flex()
                .flex_col()
                .gap_2()
                .child(div().text_sm().child(text))
                .child(ui::progress_bar(p, percent))
                .into_any_element(),
            Self::Done(text) => ui::alert(AlertKind::Success, p, text).into_any_element(),
            Self::Failed(text) => ui::alert(AlertKind::Danger, p, text).into_any_element(),
        }
    }
}

/// Whether an accessory can be paired over any of `radios` right now.
fn is_heard(radios: &[AccessoryRadioInfo], id: [u8; 6]) -> bool {
    let mut usable = radios
        .iter()
        .filter(|radio| radio.available && radio.accessory_supported);
    usable.any(|radio| radio.nearby.iter().any(|seen| seen.address == id))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn discovered_radio(id: &str, name: &str) -> AccessoryRadioInfo {
        AccessoryRadioInfo {
            radio: AccessoryRadio::Dongle { id: id.into() },
            name: id.into(),
            is_default: false,
            available: true,
            accessory_supported: true,
            connected_accessories: 0,
            connecting_accessories: 0,
            connected_trackers: 0,
            capacity: Some(6),
            accessory_capacity: Some(3),
            connections: Vec::new(),
            nearby: vec![DiscoveredAccessory {
                address: [1; 6],
                name: name.into(),
                ty: AccessoryType::MarkerControlBoard,
                pairing_window_expires_at_ms: Some(0),
            }],
            problem: None,
        }
    }

    #[test]
    fn an_update_shows_a_bar_until_the_board_runs_the_new_firmware() {
        let version = "0.1.4".parse().unwrap();
        let sending = |sent| Some(Ok(MarkerUpdateStep::Sending { sent, total: 200 }));
        for (step, percent) in [
            (None, Some(0)),
            (sending(99), Some(49)),
            (sending(200), Some(100)),
            (Some(Ok(MarkerUpdateStep::Installed(version))), None),
            (Some(Ok(MarkerUpdateStep::AlreadyCurrent(version))), None),
            (Some(Err("It's off.".into())), None),
        ] {
            let update = MarkerUpdate {
                board: [1; 6],
                step,
            };
            let bar = match BoardUpdate::of(&update) {
                BoardUpdate::Running { percent, .. } => Some(percent),
                BoardUpdate::Done(_) | BoardUpdate::Failed(_) => None,
            };
            assert_eq!(bar, percent, "{:?}", update.step);
            assert_eq!(update.running(), percent.map(|_| [1; 6]));
        }
    }

    #[test]
    fn only_a_radio_that_can_be_used_hears_an_accessory() {
        let mut radio = discovered_radio("usb", "Odyssey Markers");
        assert!(is_heard(std::slice::from_ref(&radio), [1; 6]));
        assert!(!is_heard(std::slice::from_ref(&radio), [2; 6]));
        radio.available = false;
        assert!(!is_heard(&[radio], [1; 6]));
    }

    #[test]
    fn nearby_groups_one_board_and_preserves_eligible_radio_choices() {
        let first = discovered_radio("first", "");
        let second = discovered_radio("second", "Odyssey Markers");
        let mut unavailable = discovered_radio("unavailable", "Wrong name");
        unavailable.available = false;
        let mut unsupported = discovered_radio("unsupported", "Wrong name");
        unsupported.accessory_supported = false;
        let radios = vec![first, second, unavailable, unsupported];
        let groups = nearby_accessories(&radios, &AccessoryInfoMap::new());
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].accessory.address, [1; 6]);
        assert_eq!(groups[0].accessory.name, "Odyssey Markers");
        assert_eq!(
            groups[0]
                .radios
                .iter()
                .map(|radio| &radio.radio)
                .collect::<Vec<_>>(),
            vec![&radios[0].radio, &radios[1].radio],
        );
        let configured = AccessoryInfoMap::from([(
            [1; 6],
            AccessoryInfo::with_defaults("Saved markers", AccessoryType::MarkerControlBoard),
        )]);
        assert!(nearby_accessories(&radios, &configured).is_empty());
    }

    #[test]
    fn pairing_permission_uses_selected_radio_and_expires_at_deadline() {
        let locked = discovered_radio("locked", "Odyssey Markers");
        let mut open = discovered_radio("open", "Odyssey Markers");
        open.nearby[0].pairing_window_expires_at_ms = Some(30_000);
        let radios = [locked, open];
        assert_eq!(pairing_window(None, 0), PairingWindow::Unknown);
        assert_eq!(pairing_window(Some(0), 0), PairingWindow::Closed);
        assert_eq!(
            pairing_window(pairing_expiry(&radios, &radios[0].radio, [1; 6]), 1),
            PairingWindow::Closed,
        );
        let expires = pairing_expiry(&radios, &radios[1].radio, [1; 6]);
        assert_eq!(pairing_window(expires, 29_999), PairingWindow::Open);
        assert_eq!(pairing_window(expires, 30_000), PairingWindow::Closed);
        assert_eq!(pairing_window(expires, u64::MAX), PairingWindow::Closed);
    }

    #[test]
    fn the_dropdown_value_maps_to_an_assignment() {
        assert_eq!(parse_assignment(""), None);
        assert_eq!(parse_assignment("42"), NonZeroU64::new(42));
        // Zero is not a device and text is not a choice: the edit is ignored.
        assert_eq!(parse_assignment("0"), None);
        assert_eq!(parse_assignment("abc"), None);
    }

    #[test]
    fn screen_assignment_accepts_all_six_screens_without_tracker_rules() {
        assert_eq!(parse_screen(""), None);
        for id in 0..6 {
            assert_eq!(parse_screen(&id.to_string()), Some(ScreenId::new(id)));
        }
        assert_eq!(parse_screen("6"), None);
        assert_eq!(parse_screen("255"), None);
        assert_eq!(parse_screen("abc"), None);
    }
}
