//! The list of devices the hub reports, plus any being updated that it does not, and the settings
//! of the one that is open.

use gpui::component::Sizable as _;
use gpui::component::checkbox::Checkbox;
use gpui::component::input::Input;
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, Context, Div, FontWeight, InteractiveElement as _, IntoElement as _,
    ParentElement as _, Pixels, SharedString, StatefulInteractiveElement as _, Styled as _,
    TestSupportExt as _, Window, div, px,
};
use odyssey_hub_server_interface::ExposureMode;

use super::changes::Change;
use super::entry::{Entry, Filter, exposure_name, shown};
use super::{DevicesEvent, DevicesView};
use crate::components::firmware_update::{
    dongle_discovery_error, update_note, updating_device_row,
};
use crate::components::scroll::scroll_area;
use crate::components::ui::{self, ButtonKind, button};
use crate::theme::{Palette, RADIUS, RADIUS_SM};

/// Below this window width the settings go above the list instead of beside it.
const NARROW: f32 = 960.;
/// Up to this many devices are easy to see at once, so there is no search.
const FEW: usize = 5;
/// The window height that the rest of the list card and the page above it take.
const LIST_CHROME: f32 = 380.;
const LIST_MIN: f32 = 240.;
const BULK_HEIGHT: f32 = 140.;
const NOTICE_HEIGHT: f32 = 44.;
const GROUP_WIDTH: f32 = 100.;
const EXPOSURE_WIDTH: f32 = 116.;
/// How many group buttons there are in a room with one group.
const SINGLE_GROUP: usize = 2;
const BATTERY_WIDTH: f32 = 60.;
const TRANSPORT_WIDTH: f32 = 76.;

/// What a tracker's choice of group does when everyone switches. The two choices can lead to the same
/// group now, and only differ then.
fn group_meaning(own: Option<&str>, shared: Option<&str>) -> Option<String> {
    let shared = shared?;
    Some(match own {
        None => format!("Uses {shared} now, and switches when you switch everyone."),
        Some(own) if own == shared => format!(
            "Always uses {own}. Everyone uses it now too, but this tracker stays when you switch everyone."
        ),
        Some(own) => {
            format!("Always uses {own}, even when you switch everyone. Everyone uses {shared} now.")
        }
    })
}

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
                    .child(self.pair_tracker_button(ButtonKind::Primary, p, cx))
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
        let filters = self.filters(&entries, p, cx);
        let shown = shown(entries, self.filter, &search);
        let ids: Vec<[u8; 6]> = shown.iter().map(|entry| entry.uuid).collect();
        // In a small window, or beside the settings, there is room for the name and what sets a
        // tracker apart.
        let open = self.open.is_some_and(|uuid| self.rows.contains_key(&uuid));
        let compact = open || width < px(NARROW);
        let empty = shown.is_empty();
        let mut around = LIST_CHROME;
        if !self.ticked.is_empty() {
            around += BULK_HEIGHT;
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
                    .child(self.pair_tracker_button(ButtonKind::Secondary, p, cx)),
            )
            .when(total > FEW, |card| {
                card.child(Input::new(&self.search).small().cleanable(true))
                    .children(filters)
            })
            .child(self.list_header(&ids, compact, total > 1, p, cx))
            .when(empty, |card| {
                card.child(
                    div()
                        .text_sm()
                        .text_color(p.fg_muted)
                        .child(match self.filter {
                            Filter::Group(_) if search.is_empty() => {
                                "No connected tracker uses this group."
                            }
                            _ => "No device matches. Clear the search or select All.",
                        }),
                )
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

    /// Buttons for the devices of one group and for the ones with a problem.
    fn filters(&self, entries: &[Entry], p: &Palette, cx: &mut Context<'_, Self>) -> Option<Div> {
        let count = |filter: Filter| entries.iter().filter(|entry| filter.keeps(entry)).count();
        let mut choices = vec![(Filter::All, "All".to_owned())];
        if count(Filter::Problems) > 0 || self.filter == Filter::Problems {
            choices.push((Filter::Problems, "Problems".to_owned()));
        }
        let groups = self.groups.read(cx).groups();
        choices.extend(
            groups
                .iter()
                .map(|group| (Filter::Group(group.id), group.name.clone())),
        );
        (choices.len() > 2).then(|| {
            div()
                .flex()
                .flex_wrap()
                .gap_1()
                .children(choices.into_iter().map(|(filter, name)| {
                    let id = match filter {
                        Filter::All => 0,
                        Filter::Problems => 1,
                        Filter::Group(id) => id as usize + 2,
                    };
                    button(
                        ("device-filter", id),
                        format!("{name} · {}", count(filter)),
                        if self.filter == filter {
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
            .child(column("Group", GROUP_WIDTH))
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
            let exposure = own_exposure.filter(|_| compact);
            // One short mark leaves room for the name.
            let mark = match (entry.own_group, exposure) {
                (true, Some(_)) => "Own settings",
                (true, None) => "Own group",
                (false, exposure) => exposure_name(exposure?),
            };
            Some(mark.to_owned())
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
            .child(
                column(GROUP_WIDTH)
                    .text_color(if entry.own_group {
                        p.info_ink
                    } else {
                        p.fg_muted
                    })
                    .child(entry.group_name),
            )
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
        let groups = self.group_buttons("ticked", None, p, cx);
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
                .when(groups.len() > SINGLE_GROUP, |bar| {
                    bar.child(line("Group").children(groups))
                })
                .child(line("Exposure").children(exposures)),
        )
    }

    /// **Same as everyone**, and then a button for each group that has a screen. `one` is the
    /// tracker to change with its own group, or `None` for the ticked ones.
    fn group_buttons(
        &self,
        id: &'static str,
        one: Option<([u8; 6], Option<u32>)>,
        p: &Palette,
        cx: &mut Context<'_, Self>,
    ) -> Vec<ui::Button> {
        let groups: Vec<(Option<u32>, String)> = self
            .groups
            .read(cx)
            .groups()
            .iter()
            .filter(|group| !group.screen_ids.is_empty())
            .map(|group| (Some(group.id), group.name.clone()))
            .collect();
        std::iter::once((None, "Same as everyone".to_owned()))
            .chain(groups)
            .map(|(group, name)| {
                button(
                    (id, group.map_or(usize::MAX, |group| group as usize)),
                    name,
                    if one.is_some_and(|(_, own)| own == group) {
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
                    this.change(Change::Group(group), uuids, one, cx);
                }))
            })
            .collect()
    }

    /// The open device: its name, firmware and battery, the group it follows, and its settings.
    fn open_settings(&self, p: &Palette, cx: &mut Context<'_, Self>) -> Option<Div> {
        let uuid = self.open?;
        let row = self.rows.get(&uuid)?.clone();
        let (summary, settings) =
            row.update(cx, |row, cx| (row.summary(p, cx), row.settings(p, cx)));
        let reply = self.groups.read(cx).view(uuid);
        let error = reply.and_then(|reply| reply.apply_error.clone());
        let known = reply.is_some();
        let own = reply.and_then(|reply| reply.own_group);
        let name = |id: Option<u32>| {
            let groups = self.groups.read(cx).groups();
            let group = groups.iter().find(|group| Some(group.id) == id)?;
            Some(group.name.as_str())
        };
        let shared = name(self.groups.read(cx).active());
        let meaning = group_meaning(name(own), shared);
        let groups = self.group_buttons("follow-group", Some((uuid, own)), p, cx);
        // With one group, there is nothing to choose.
        let offers_groups =
            known && (groups.len() > SINGLE_GROUP || own.is_some() || error.is_some());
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
                .when(offers_groups, |card| {
                    card.child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_2()
                            .child(div().text_sm().child("Screen group"))
                            .child(div().flex().flex_wrap().gap_1().children(groups))
                            .children(meaning.map(|meaning| {
                                div().text_xs().text_color(p.fg_muted).child(meaning)
                            }))
                            .children(
                                error.map(|error| ui::alert(ui::AlertKind::Warning, p, error)),
                            )
                            .children(self.change_notice(Some(uuid), p, cx)),
                    )
                })
                .children(settings),
        )
    }

    fn pair_tracker_button(
        &self,
        kind: ButtonKind,
        p: &Palette,
        cx: &mut Context<'_, Self>,
    ) -> ui::Button {
        button("pair-tracker", "Pair tracker", kind, p)
            .small()
            .disabled(self.pairing)
            .on_click(cx.listener(|this, _, _, cx| this.open_pairing(cx)))
    }
}

#[cfg(test)]
mod tests {
    use super::group_meaning;

    #[test]
    fn choosing_the_group_everyone_uses_says_that_the_tracker_stays() {
        assert_eq!(
            group_meaning(None, Some("Bay 1")).as_deref(),
            Some("Uses Bay 1 now, and switches when you switch everyone.")
        );
        assert_eq!(
            group_meaning(Some("Bay 1"), Some("Bay 1")).as_deref(),
            Some(
                "Always uses Bay 1. Everyone uses it now too, but this tracker stays when you switch everyone."
            )
        );
        assert_eq!(
            group_meaning(Some("Bay 2"), Some("Bay 1")).as_deref(),
            Some("Always uses Bay 2, even when you switch everyone. Everyone uses Bay 1 now.")
        );
        assert_eq!(group_meaning(None, None), None, "nothing to use yet");
    }
}
