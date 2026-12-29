//! The list of devices the hub reports, plus any being updated that it does not, and the settings
//! of the one that is open.

use gpui::component::Sizable as _;
use gpui::component::checkbox::Checkbox;
use gpui::component::input::Input;
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, Context, DisplayId, Div, FontWeight, InteractiveElement as _, IntoElement as _,
    ParentElement as _, Pixels, SharedString, StatefulInteractiveElement as _, Styled as _,
    TestSupportExt as _, Window, div, px,
};
use odyssey_hub_common::config::{ExposureMode, ScreenGroupId};

use super::changes::Change;
use super::entry::{Entry, Filter, exposure_name, shown};
use super::{DevicesEvent, DevicesView};
use crate::components::firmware_update::{
    dongle_discovery_error, update_note, updating_device_row,
};
use crate::components::scroll::scroll_area;
use crate::components::sensor_settings::override_label;
use crate::components::ui::{self, ButtonKind, button};
use crate::theme::{Palette, RADIUS, RADIUS_SM};
use crate::workspace::WorkspaceHandle;

/// Below this window width the settings go above the list instead of beside it.
const NARROW: f32 = 960.;
/// Up to this many devices are easy to see at once, so there is no search.
const FEW: usize = 5;
/// The window height that the rest of the list card and the page above it take.
const LIST_CHROME: f32 = 380.;
const LIST_MIN: f32 = 240.;
const BULK_HEIGHT: f32 = 140.;
const NOTICE_HEIGHT: f32 = 44.;
const SCREEN_WIDTH: f32 = 124.;
const EXPOSURE_WIDTH: f32 = 116.;
const BATTERY_WIDTH: f32 = 60.;
const TRANSPORT_WIDTH: f32 = 76.;

impl DevicesView {
    /// Why no update can be offered. It comes last, because everything else still works.
    pub(super) fn updates_unavailable(
        &self,
        p: &Palette,
        cx: &Context<'_, Self>,
    ) -> Option<AnyElement> {
        let problems: Vec<String> = self
            .manifest
            .read(cx)
            .error
            .clone()
            .into_iter()
            .chain(dongle_discovery_error(&self.manager))
            .collect();
        if problems.is_empty() {
            return None;
        }
        Some(
            ui::card(p)
                .id("firmware-status")
                .test_support()
                .gap_1()
                .child(ui::card_title(p, "Firmware updates unavailable"))
                .children(
                    problems
                        .into_iter()
                        .map(|problem| div().text_sm().text_color(p.fg_muted).child(problem)),
                )
                .into_any_element(),
        )
    }

    /// The connected devices, one line each, with the open one's settings beside them.
    pub(super) fn connected_devices(
        &self,
        window: &Window,
        p: &Palette,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        let updating = self.manager.get_visible_updates();
        if self.hub.read(cx).devices.is_empty() && updating.is_empty() {
            return self.nothing_connected(p, cx);
        }
        let viewport = window.viewport_size();
        let list = self.list_card(viewport.width, viewport.height, &updating, p, cx);
        let Some(settings) = self.open_settings(p, cx) else {
            return list.into_any_element();
        };
        // A small window has no room beside the list, so the settings go above it.
        if viewport.width < px(NARROW) {
            return div()
                .flex()
                .flex_col()
                .gap_3()
                .child(settings)
                .child(list)
                .into_any_element();
        }
        div()
            .flex()
            .items_start()
            .gap_3()
            .child(list.flex_basis(px(0.)).flex_grow(1.25).min_w_0())
            .child(settings.flex_1().min_w_0())
            .into_any_element()
    }

    fn nothing_connected(&self, p: &Palette, cx: &mut Context<'_, Self>) -> AnyElement {
        ui::card(p)
            .gap_3()
            .child(ui::card_title(p, "No devices connected"))
            .child(div().text_sm().text_color(p.fg_muted).child(
                "Connect a tracker to this computer using its USB cable, or pair it with a dongle. If a device plugged in by USB doesn't show up here, check it with USB diagnostics.",
            ))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .children(self.pair_tracker_button(ButtonKind::Primary, p, cx))
                    .child(
                        button("open-usb-diagnostics", "USB diagnostics", ButtonKind::Ghost, p)
                            .small()
                            .on_click(cx.listener(|_, _, _, cx| {
                                cx.emit(DevicesEvent::UsbDiagnostics);
                            })),
                    ),
            )
            .into_any_element()
    }

    /// Every connected device, as the list shows it.
    fn entries(&self, cx: &Context<'_, Self>) -> Vec<Entry> {
        let hub = self.hub.read(cx);
        let manifest = self.manifest.read(cx).manifest.as_ref();
        hub.devices
            .iter()
            .map(|device| {
                Entry::new(
                    device,
                    &hub.devices,
                    self.groups.read(cx),
                    &hub.battery_states,
                    update_note(device, manifest, &self.manager),
                )
            })
            .collect()
    }

    fn list_card(
        &self,
        width: Pixels,
        height: Pixels,
        updating: &[[u8; 6]],
        p: &Palette,
        cx: &mut Context<'_, Self>,
    ) -> Div {
        let entries = self.entries(cx);
        let total = entries.len();
        let search = self.search.read(cx).value().to_string();
        let filter = self.shown_filter(cx);
        // What hides devices has to show, also when only a few are left.
        let findable = total > FEW || filter != Filter::All || !search.is_empty();
        let filters = self.filters(&entries, filter, p, cx);
        let shown = shown(entries, filter, &search);
        let ids: Vec<[u8; 6]> = shown.iter().map(|entry| entry.uuid).collect();
        // In a small window, or beside the settings, there is room for the name and what sets a
        // tracker apart.
        let open = self.open.is_some_and(|uuid| self.rows.contains_key(&uuid));
        let compact = open || width < px(NARROW);
        let empty = shown.is_empty();
        let mut around = LIST_CHROME;
        if !self.ticked.is_empty() {
            around += BULK_HEIGHT + self.bulk_ticks_height(cx);
        }
        if self
            .notice
            .as_ref()
            .is_some_and(|notice| notice.from.is_none())
        {
            around += NOTICE_HEIGHT;
        }
        let rows: Vec<AnyElement> = shown
            .into_iter()
            .map(|entry| self.row(entry, compact, p, cx))
            .collect();
        let gone: Vec<AnyElement> = updating
            .iter()
            .filter(|uuid| !self.rows.contains_key(*uuid))
            .map(|uuid| updating_device_row(*uuid, &self.manager, p))
            .collect();
        ui::card(p)
            .gap_3()
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(ui::card_title(p, format!("Connected devices · {total}")))
                    .children(self.pair_tracker_button(ButtonKind::Secondary, p, cx)),
            )
            .when(findable, |card| {
                card.child(Input::new(&self.search).small().cleanable(true))
                    .children(filters)
            })
            .child(self.list_header(&ids, compact, total > 1, p, cx))
            .when(empty && total > 0, |card| {
                card.child(div().text_sm().text_color(p.fg_muted).child(match filter {
                    Filter::Group(_) if search.is_empty() => {
                        "No connected tracker is on this screen."
                    }
                    _ => "No device matches. Clear the search or select All.",
                }))
            })
            .child(scroll_area(
                "device-rows-scroll",
                div(),
                div()
                    .id("device-rows")
                    .max_h((height - px(around)).max(px(LIST_MIN)))
                    .flex()
                    .flex_col()
                    .children(rows)
                    .children(gone),
            ))
            // Under the rows, so ticking one doesn't move the others.
            .children(self.change_notice(None, p, cx))
            .children(self.bulk_actions(&ids, p, cx))
    }

    /// The chosen filter, or all devices when the screen it is for is gone.
    fn shown_filter(&self, cx: &Context<'_, Self>) -> Filter {
        match self.filter {
            Filter::Group(id)
                if !self
                    .groups
                    .read(cx)
                    .groups()
                    .iter()
                    .any(|group| group.id == id) =>
            {
                Filter::All
            }
            filter => filter,
        }
    }

    /// Buttons for the devices on one screen and for the ones with a problem.
    fn filters(
        &self,
        entries: &[Entry],
        chosen: Filter,
        p: &Palette,
        cx: &mut Context<'_, Self>,
    ) -> Option<Div> {
        let count = |filter: Filter| entries.iter().filter(|entry| filter.keeps(entry)).count();
        let mut choices = vec![(Filter::All, "All".to_owned())];
        if count(Filter::Problems) > 0 || chosen == Filter::Problems {
            choices.push((Filter::Problems, "Problems".to_owned()));
        }
        let groups = self.groups.read(cx).groups();
        choices.extend(
            groups
                .iter()
                .map(|group| (Filter::Group(group.id), group.name.clone())),
        );
        (choices.len() > 2 || chosen != Filter::All).then(|| {
            div()
                .flex()
                .flex_wrap()
                .gap_1()
                .children(choices.into_iter().map(|(filter, name)| {
                    let id = match filter {
                        Filter::All => 0,
                        Filter::Problems => 1,
                        Filter::Group(id) => id.get() as usize + 2,
                    };
                    button(
                        ("device-filter", id),
                        format!("{name} · {}", count(filter)),
                        if chosen == filter {
                            ButtonKind::Selected
                        } else {
                            ButtonKind::Ghost
                        },
                        p,
                    )
                    .small()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.filter = filter;
                        cx.notify();
                    }))
                }))
        })
    }

    fn list_header(
        &self,
        ids: &[[u8; 6]],
        compact: bool,
        several: bool,
        p: &Palette,
        cx: &mut Context<'_, Self>,
    ) -> Div {
        let all = !ids.is_empty() && ids.iter().all(|uuid| self.ticked.contains(uuid));
        let ids = ids.to_vec();
        let column = |text: &'static str, width: f32| div().w(px(width)).flex_none().child(text);
        div()
            .flex()
            .items_center()
            .gap_3()
            .px_2()
            .text_xs()
            .text_color(p.fg_muted)
            .when(several, |row| {
                row.child(Checkbox::new("tick-all").checked(all).on_click(cx.listener(
                    move |this, checked: &bool, _, cx| {
                        for uuid in &ids {
                            if *checked {
                                this.ticked.insert(*uuid);
                            } else {
                                this.ticked.remove(uuid);
                            }
                        }
                        cx.notify();
                    },
                )))
            })
            .child(div().size_2())
            .child(div().flex_1().child("Name"))
            .when(self.several_places(cx), |row| {
                row.child(column("Screen", SCREEN_WIDTH))
            })
            .when(!compact, |row| {
                row.child(column("Exposure", EXPOSURE_WIDTH))
                    .child(column("Battery", BATTERY_WIDTH))
                    .child(column("Connection", TRANSPORT_WIDTH))
            })
    }

    fn row(
        &self,
        entry: Entry,
        compact: bool,
        p: &Palette,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        let uuid = entry.uuid;
        let id = hex::encode(uuid);
        let open = self.open == Some(uuid);
        let ticked = self.ticked.contains(&uuid);
        let several = self.hub.read(cx).devices.len() > 1;
        let own_exposure = entry.exposure.filter(|mode| *mode != ExposureMode::Group);
        let warned = entry.problem.is_some();
        let mark = entry.problem.or(entry.note).or_else(|| {
            // The narrow list has no exposure column.
            let exposure = own_exposure.filter(|_| compact)?;
            Some(override_label(exposure)?.to_owned())
        });
        let column = |width: f32| div().w(px(width)).flex_none().truncate();
        let label = SharedString::from(entry.name);
        div()
            .id(SharedString::from(format!("device-{id}")))
            .test_support()
            .role(gpui::Role::Button)
            .aria_label(label.clone())
            .flex()
            .items_center()
            .gap_3()
            .px_2()
            .py_1p5()
            .rounded(px(RADIUS_SM))
            .text_sm()
            .cursor_pointer()
            .when(open, |row| row.bg(p.accent_soft))
            .when(!open, |row| row.hover(|row| row.bg(p.surface_hover)))
            .on_click(cx.listener(move |this, _, _, cx| this.toggle_open(uuid, cx)))
            .when(several, |row| {
                row.child(
                    // Reaches past the box, so a near miss still ticks it.
                    div()
                        .id(SharedString::from(format!("tick-area-{id}")))
                        .p_2()
                        .m(px(-8.))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.set_ticked(uuid, !ticked, cx);
                        }))
                        .child(
                            Checkbox::new(SharedString::from(format!("tick-{id}")))
                                .checked(ticked)
                                .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                                    this.set_ticked(uuid, *checked, cx);
                                })),
                        ),
                )
            })
            .child(div().size_2().flex_none().rounded_full().bg(if warned {
                p.warning
            } else {
                p.success
            }))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().min_w_0().truncate().child(label))
                    .children(mark.map(|mark| {
                        div()
                            .flex_none()
                            .text_xs()
                            .text_color(if warned { p.warning_ink } else { p.info_ink })
                            .child(mark)
                    })),
            )
            .when(self.several_places(cx), |row| {
                row.child(
                    column(SCREEN_WIDTH)
                        .text_color(p.fg_muted)
                        .child(entry.place),
                )
            })
            .when(!compact, |row| {
                row.child(
                    column(EXPOSURE_WIDTH)
                        .text_color(if own_exposure.is_some() {
                            p.info_ink
                        } else {
                            p.fg_muted
                        })
                        .child(entry.exposure.map_or("", exposure_name)),
                )
                .child(
                    column(BATTERY_WIDTH)
                        .text_color(p.fg_muted)
                        .child(match entry.battery {
                            Some((percent, true)) => format!("{percent}% ⚡"),
                            Some((percent, false)) => format!("{percent}%"),
                            None => String::new(),
                        }),
                )
                .child(
                    column(TRANSPORT_WIDTH)
                        .text_color(p.fg_muted)
                        .child(entry.transport),
                )
            })
            .into_any_element()
    }

    /// Sets instead of toggling, because a click on the box also reaches the space around it.
    fn set_ticked(&mut self, uuid: [u8; 6], ticked: bool, cx: &mut Context<'_, Self>) {
        if ticked {
            self.ticked.insert(uuid);
        } else {
            self.ticked.remove(&uuid);
        }
        cx.notify();
    }

    /// What can be done with the ticked devices together.
    fn bulk_actions(
        &self,
        shown: &[[u8; 6]],
        p: &Palette,
        cx: &mut Context<'_, Self>,
    ) -> Option<Div> {
        if self.ticked.is_empty() {
            return None;
        }
        let hidden = self
            .ticked
            .iter()
            .filter(|uuid| !shown.contains(uuid))
            .count();
        let count = self.ticked.len();
        let label = if hidden == 0 {
            format!("{count} selected")
        } else {
            format!("{count} selected, {hidden} of them not shown")
        };
        let line = |name: &'static str| {
            div().flex().flex_wrap().items_center().gap_1().child(
                div()
                    .w(px(76.))
                    .text_xs()
                    .text_color(p.fg_muted)
                    .child(name),
            )
        };
        let places = if self.several_places(cx) {
            self.screen_buttons("ticked", None, p, cx)
        } else {
            Vec::new()
        };
        let choice = self.screen_choice(None, places, p, cx);
        let exposures =
            [ExposureMode::Group, ExposureMode::Fixed, ExposureMode::Auto].map(|mode| {
                button(
                    ("ticked-exposure", mode as usize),
                    exposure_name(mode),
                    ButtonKind::Secondary,
                    p,
                )
                .small()
                .disabled(self.changing)
                .on_click(cx.listener(move |this, _, _, cx| {
                    let ticked = this.ticked.clone();
                    this.change(Change::Exposure(mode), ticked, None, cx);
                }))
            });
        Some(
            div()
                .flex()
                .flex_col()
                .gap_2()
                .p_3()
                .rounded(px(RADIUS))
                .bg(p.surface_alt)
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .text_sm()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(label),
                        )
                        .child(
                            button("untick-all", "Clear selection", ButtonKind::Secondary, p)
                                .small()
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.ticked.clear();
                                    cx.notify();
                                })),
                        ),
                )
                .children(choice.map(|choice| {
                    line("Screens")
                        .items_start()
                        .child(choice.flex_1().min_w_0())
                }))
                .child(line("Exposure").children(exposures)),
        )
    }

    /// Whether there is more than one screen or group to be on.
    fn several_places(&self, cx: &Context<'_, Self>) -> bool {
        self.groups.read(cx).groups().len() > 1
    }

    /// A button for each screen or group a tracker can be on. `one` is the tracker to move, with
    /// the one it is on now, or `None` for the ticked trackers.
    fn screen_buttons(
        &self,
        id: &'static str,
        one: Option<([u8; 6], Option<ScreenGroupId>)>,
        p: &Palette,
        cx: &mut Context<'_, Self>,
    ) -> Vec<ui::Button> {
        let places: Vec<(ScreenGroupId, String)> = self
            .groups
            .read(cx)
            .groups()
            .iter()
            .filter(|group| !group.screens.is_empty())
            .map(|group| (group.id, group.name.clone()))
            .collect();
        places
            .into_iter()
            .map(|(group, name)| {
                button(
                    (id, group.get() as usize),
                    name,
                    if one.is_some_and(|(_, now)| now == Some(group)) {
                        ButtonKind::Selected
                    } else {
                        ButtonKind::Secondary
                    },
                    p,
                )
                .small()
                .disabled(self.changing)
                .on_click(cx.listener(move |this, _, _, cx| {
                    let one = one.map(|(uuid, _)| uuid);
                    let uuids = one.map_or_else(|| this.ticked.clone(), |uuid| [uuid].into());
                    this.change(Change::Move(group), uuids, one, cx);
                }))
            })
            .collect()
    }

    /// The open device: its name, firmware and battery, the screen it is on, and its settings.
    fn open_settings(&self, p: &Palette, cx: &mut Context<'_, Self>) -> Option<Div> {
        let uuid = self.open?;
        let row = self.rows.get(&uuid)?.clone();
        let zero = self.zero_button(uuid, p, cx);
        // The result of a change shows with the buttons that made it.
        let chose = self.notice.as_ref().is_some_and(|notice| notice.chose);
        let notice = self.change_notice(Some(uuid), p, cx);
        let (chosen_notice, notice) = if chose {
            (notice, None)
        } else {
            (None, notice)
        };
        let choice = self
            .screen_choice(Some(uuid), Vec::new(), p, cx)
            .map(|choice| {
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(div().text_sm().child("Screens this tracker uses"))
                    .child(choice)
                    .children(chosen_notice)
            });
        let (summary, settings) = row.update(cx, |row, cx| {
            (row.summary(p, cx), row.settings(zero, choice, p, cx))
        });
        let now = self.groups.read(cx).place(uuid).map(|group| group.id);
        let places = self.screen_buttons("tracker-screen", Some((uuid, now)), p, cx);
        let groups = self.groups.read(cx);
        let reply = groups.view(uuid);
        let error = reply.and_then(|reply| reply.apply_error.clone());
        let known = reply.is_some();
        // With one screen, there is nothing to choose.
        let offers_screens = known && (places.len() > 1 || error.is_some());
        let only = groups
            .place(uuid)
            .filter(|_| !groups.chosen(uuid).is_empty())
            .map(|place| format!("Uses only {}, chosen in Advanced settings.", place.name));
        Some(
            ui::card(p)
                .gap_3()
                .child(
                    div()
                        .flex()
                        .items_start()
                        .justify_between()
                        .gap_2()
                        .child(summary.flex_1().min_w_0())
                        .child(
                            button("close-device", "Close", ButtonKind::Ghost, p)
                                .small()
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.open = None;
                                    cx.notify();
                                })),
                        ),
                )
                .when(offers_screens, |card| {
                    card.child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_2()
                            .child(div().text_sm().child("Screen"))
                            .child(div().flex().flex_wrap().gap_1().children(places))
                            .children(
                                error.map(|error| ui::alert(ui::AlertKind::Warning, p, error)),
                            )
                            .children(
                                only.map(|only| div().text_xs().text_color(p.fg_muted).child(only)),
                            )
                            .children(notice),
                    )
                })
                .children(settings),
        )
    }

    /// Opens Zero tracker for one tracker, on a display that it can aim at: the chosen one if
    /// possible.
    fn zero_button(&self, uuid: [u8; 6], p: &Palette, cx: &mut Context<'_, Self>) -> ui::Button {
        let workspace = cx.global::<WorkspaceHandle>().0.clone();
        let places = workspace.read(cx);
        let groups = self.groups.read(cx);
        let aims_at: Vec<DisplayId> = groups
            .place(uuid)
            .into_iter()
            .flat_map(|group| &group.screens)
            .filter_map(|id| places.display_of_screen(*id, cx))
            .map(|(_, display)| display.id)
            .collect();
        let chosen = places.monitors.read(cx).selected_display();
        let display = chosen
            .filter(|chosen| aims_at.contains(chosen))
            .or_else(|| aims_at.first().copied())
            .or(chosen);
        button(
            "tracker-zero",
            "Change in Zero tracker",
            ButtonKind::Secondary,
            p,
        )
        .small()
        .disabled(display.is_none())
        .on_click(move |_, _, cx| {
            if let Some(display) = display {
                workspace.update(cx, |workspace, cx| workspace.select_device(uuid, cx));
                crate::views::zero::open(display, cx);
            }
        })
    }

    /// `None` while the card that it opens shows.
    fn pair_tracker_button(
        &self,
        kind: ButtonKind,
        p: &Palette,
        cx: &mut Context<'_, Self>,
    ) -> Option<ui::Button> {
        self.pairing_card(cx).is_none().then(|| {
            button("pair-tracker", "Pair tracker", kind, p)
                .small()
                .on_click(cx.listener(|this, _, _, cx| this.open_pairing(None, cx)))
        })
    }
}
