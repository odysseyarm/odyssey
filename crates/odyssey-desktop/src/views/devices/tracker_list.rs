//! The trackers as a table, in which several can be changed at once.

use gpui::component::input::Input;
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, Context, Div, FontWeight, InteractiveElement as _, IntoElement as _,
    ParentElement as _, SharedString, StatefulInteractiveElement as _, Styled as _,
    TestSupportExt as _, Window, div, px,
};
use odyssey_hub_common::config::{ExposureMode, ScreenGroupId};

use super::changes::Change;
use super::entry::{Entry, Filter, exposure_name, shown};
use super::grid::FEW;
use super::{DevicesView, Open};
use crate::components::checkbox::checkbox;
use crate::components::firmware_update::{dongle_discovery_error, update_note};
use crate::components::scroll::{KeyStop, scroll_area};
use crate::components::sensor_settings::override_label;
use crate::components::ui::{self, ButtonKind, button};
use crate::theme::{Palette, RADIUS, RADIUS_SM};
use crate::views::device_label::transport_name;

/// Below this window width the table leaves out the exposure, battery and connection.
const NARROW: f32 = 960.;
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

    /// Every connected device, as the list shows it.
    pub(super) fn entries(&self, cx: &Context<'_, Self>) -> Vec<Entry> {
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

    pub(super) fn list_card(
        &self,
        window: &Window,
        p: &Palette,
        cx: &mut Context<'_, Self>,
    ) -> Div {
        let (width, height) = {
            let size = window.viewport_size();
            (size.width, size.height)
        };
        let entries = self.entries(cx);
        let total = entries.len();
        let search = self.search.read(cx).value().to_string();
        let filter = self.shown_filter(cx);
        // What hides devices has to show, also when only a few are left.
        let findable = total > FEW || filter != Filter::All || !search.is_empty();
        let filters = self.filters(&entries, filter, p, cx);
        let shown = shown(entries, filter, &search);
        let ids: Vec<[u8; 6]> = shown.iter().map(|entry| entry.uuid).collect();
        // A small window has room for the name and what sets a tracker apart.
        let compact = width < px(NARROW);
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
        ui::card(p)
            .gap_3()
            .child(ui::card_title(p, format!("Trackers · {total}")))
            .when(findable, |card| {
                card.child(Input::new(&self.search).cleanable(true))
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
                div().m(px(-ui::RING)),
                div()
                    .id("device-rows")
                    .p(px(ui::RING))
                    .max_h((height - px(around)).max(px(LIST_MIN)))
                    .flex()
                    .flex_col()
                    .children(rows),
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
            ui::choices(
                p,
                choices.into_iter().map(|(filter, name)| {
                    let id = match filter {
                        Filter::All => 0,
                        Filter::Problems => 1,
                        Filter::Group(id) => id.get() as usize + 2,
                    };
                    button(
                        ("device-filter", id),
                        format!("{name} · {}", count(filter)),
                        ButtonKind::choice(chosen == filter),
                        p,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.filter = filter;
                        cx.notify();
                    }))
                }),
            )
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
                row.child(
                    checkbox("tick-all", "Select all trackers", all, p)
                        .box_only()
                        .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                            for uuid in &ids {
                                if *checked {
                                    this.ticked.insert(*uuid);
                                } else {
                                    this.ticked.remove(uuid);
                                }
                            }
                            cx.notify();
                        })),
                )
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
        let row_id = gpui::ElementId::from(SharedString::from(format!("device-{id}")));
        let row =
            div()
                .id(row_id.clone())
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
                .focus_visible(|row| ui::focus_ring(row.bg(p.surface_hover), p.surface, p))
                .cursor_pointer()
                .hover(|row| row.bg(p.surface_hover))
                .on_click(cx.listener(move |this, _, _, cx| this.show(Open::Tracker(uuid), cx)))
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
                                checkbox(
                                    SharedString::from(format!("tick-{id}")),
                                    format!("Select {label}"),
                                    ticked,
                                    p,
                                )
                                .box_only()
                                .on_click(cx.listener(
                                    move |this, checked: &bool, _, cx| {
                                        this.set_ticked(uuid, *checked, cx);
                                    },
                                )),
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
                    .child(column(BATTERY_WIDTH).text_color(p.fg_muted).child(
                        match entry.battery {
                            Some((percent, true)) => format!("{percent}% ⚡"),
                            Some((percent, false)) => format!("{percent}%"),
                            None => String::new(),
                        },
                    ))
                    .child(
                        column(TRANSPORT_WIDTH)
                            .text_color(p.fg_muted)
                            .child(transport_name(entry.transport)),
                    )
                });
        KeyStop {
            id: row_id,
            element: row,
        }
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
    pub(super) fn several_places(&self, cx: &Context<'_, Self>) -> bool {
        self.groups.read(cx).groups().len() > 1
    }

    /// A button for each screen or group a tracker can be on. `one` is the tracker to move, with
    /// the one it is on now, or `None` for the ticked trackers.
    pub(super) fn screen_buttons(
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
                    ButtonKind::choice(one.is_some_and(|(_, now)| now == Some(group))),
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
}
