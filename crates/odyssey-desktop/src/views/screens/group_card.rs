//! One card of the page: pictures of the screens that a tracker can use at once, the trackers that
//! aim at them, and a menu with what you can change.

use gpui::component::button::{Button, ButtonVariants as _};
use gpui::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    Anchor, Context, Div, FontWeight, InteractiveElement as _, IntoElement, ParentElement as _,
    StatefulInteractiveElement as _, Styled as _, Window, div, px,
};
use odyssey_hub_server_interface::{ExposureMode, ScreenGroup, ScreenGroupsReply};

use super::exposure::describe;
use super::trackers::{HEIGHT, Tracker, tracker_row};
use super::{Part, ScreensView};
use crate::components::marker_power;
use crate::components::screen_picture::{Markers, screen_picture};
use crate::components::ui::{self, ButtonKind, button};
use crate::components::wizard::{Icon, icon};
use crate::screen_groups::{ScreenGroups, given_name, power_of, screens_of};
use crate::theme::Palette;
use crate::views::calibrate::automatic::screens::screen_label;
use crate::views::moves::done_notice;

const GAP: f32 = 24.0;
/// Pictures side by side before they wrap.
const ACROSS: usize = 3;
/// A form needs this much room.
const FORM_WIDTH: f32 = 520.0;

/// How wide each of a card's `screens` pictures is. Two cards with two screens each fit side by side.
fn picture_width(screens: usize, cards: usize) -> f32 {
    match (screens, cards) {
        (0 | 1, _) => 360.0,
        (2, 0 | 1) => 300.0,
        (2, _) => 190.0,
        _ => 240.0,
    }
}

/// The trackers whose last screen is `screen`.
fn under(trackers: &[Tracker], screen: u8) -> Vec<Tracker> {
    let there = |tracker: &&Tracker| tracker.screen == Some(u32::from(screen));
    trackers.iter().filter(there).cloned().collect()
}

/// What the menu of a card does.
#[derive(Clone, Copy)]
enum Action {
    /// Starts from the exposure and gain the group has.
    EditExposure(Option<(u32, u32)>),
    Check,
    History(u8),
    Automatic,
}

impl ScreensView {
    /// `reply` adds what the selected tracker has seen of the group.
    pub(super) fn group_card(
        &self,
        group: &ScreenGroup,
        reply: Option<&ScreenGroupsReply>,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> Div {
        let id = group.id;
        // The screens that the selected tracker uses here. Someone can have chosen only some.
        let used: Vec<u32> = {
            let groups = self.groups.read(cx);
            let place = groups.selected().and_then(|uuid| groups.place(uuid));
            let mut used = place.map_or_else(Vec::new, |place| place.screen_ids.clone());
            used.retain(|screen| group.screen_ids.contains(screen));
            used
        };
        let here = reply.filter(|_| !used.is_empty());
        let preset = group
            .preset
            .as_ref()
            .map(|preset| (preset.exposure_us, preset.gain));
        // The camera only confirms screens while the group's exposure is applied.
        let confirms = preset.is_some()
            && here.is_some_and(|reply| {
                reply.presets_supported && reply.exposure_mode == ExposureMode::Group as i32
            });
        let checking = confirms && self.checking == Some(id);
        let detected =
            |screen: &u32| reply.is_some_and(|reply| reply.detected_screens.contains(screen));

        let screens = screens_of(group);
        let trackers = self.trackers_on(group, cx);
        let across = screens.len().clamp(1, ACROSS);
        let width = picture_width(screens.len(), self.groups.read(cx).groups().len());
        let pictures = width.mul_add(across as f32, GAP * (across - 1) as f32);
        let room = if self.editing_exposure == Some(id) {
            pictures.max(FORM_WIDTH)
        } else {
            pictures
        };
        // The pictures in the drawing name the screens. A name that someone gave says more.
        let title = given_name(group)
            .or(screens.is_empty().then_some(&*group.name))
            .map(|name| {
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(p.fg_strong)
                    .child(name.to_owned())
            });
        // Trackers that aimed at none of these screens yet belong to all of them.
        let waiting: Vec<Tracker> = trackers
            .iter()
            .filter(|tracker| tracker.screen.is_none())
            .cloned()
            .collect();
        // Kept free under each screen, so the card stays as high as it is when a tracker turns to
        // another one. Until they all have a screen, the ones without have a row of their own.
        let free = if trackers.is_empty() || !waiting.is_empty() {
            0.0
        } else {
            HEIGHT
        };
        let drawn: Vec<Div> = screens
            .iter()
            .map(|screen| {
                let status = (checking && used.contains(&u32::from(*screen))).then(|| {
                    if detected(&u32::from(*screen)) {
                        div().text_color(p.success_ink).child("Markers detected")
                    } else {
                        div().child("Not checked")
                    }
                });
                self.screen(group, *screen, &trackers, status, p, cx)
                    .w(px(width))
                    .child(tracker_row(id, &under(&trackers, *screen), p, cx).min_h(px(free)))
            })
            .collect();
        let mut card = ui::card(p)
            .gap_4()
            // The padding and border of a card.
            .flex_basis(px(room + 42.0))
            .flex_grow(1.)
            .min_w_0()
            .when(screens.len() < 2, |card| card.max_w(px(620.)))
            .children(title);
        if checking {
            let all_detected = !used.is_empty() && used.iter().all(detected);
            card = card.child(div().text_sm().text_color(p.fg_muted).child(if all_detected {
                "The tracker saw all six markers on every screen. Check again if you change where you play or the room lighting."
            } else {
                "From where you play, aim at the center of each screen. Keep all six markers in view until it says Markers detected. If a screen stays unchecked, check the wiring, keep sunlight away from the markers, or adjust exposure."
            }));
        }
        card = if screens.is_empty() {
            card.child(
                div()
                    .text_sm()
                    .text_color(p.fg_muted)
                    .child("No screens. Trackers can't aim here."),
            )
        } else {
            card.child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_start()
                    .justify_center()
                    .gap(px(GAP))
                    .children(drawn),
            )
        };
        card = card
            .children((!waiting.is_empty()).then(|| tracker_row(id, &waiting, p, cx)))
            .children(self.apart_from(group, p, cx));
        for screen in &screens {
            if self.home_group(*screen, cx) == Some(id) {
                card = card.children(self.past(*screen, p, cx));
            }
        }
        if self.editing_exposure == Some(id) {
            return card.child(
                div()
                    .id(("exposure-form", id as usize))
                    .anchor_scroll(self.anchor(Part::Exposure(id)))
                    .child(self.exposure_form(id, p, cx)),
            );
        }
        let groups = self.groups.read(cx);
        let done = (groups.done_at() == Some(id))
            .then(|| done_notice(&self.groups, p, cx))
            .flatten()
            .map(|done| div().border_t_1().border_color(p.line).pt_3().child(done));
        let menu = self.menu(group, confirms, preset, p, cx);
        card.children(self.move_here(group, p, cx))
            .children(done)
            .relative()
            .child(div().absolute().top_2().right_2().child(menu))
    }

    /// A picture of a screen, and which display and marker board it has.
    fn screen(
        &self,
        group: &ScreenGroup,
        screen: u8,
        trackers: &[Tracker],
        status: Option<Div>,
        p: &Palette,
        cx: &Context<Self>,
    ) -> Div {
        let groups = self.groups.read(cx);
        let id = u32::from(screen);
        let seen = under(trackers, screen).iter().any(|tracker| tracker.aiming);
        let name = div()
            .flex()
            .items_center()
            .gap_2()
            .child(screen_label(screen))
            .children(self.look_alike_mark(screen, p, cx));
        let picture = groups
            .screen(id)
            .map(|screen| screen_picture(screen, name, &Markers::Seen(seen), p));
        let display = self.workspace.read(cx).display_of_screen(screen, cx);
        let display = display.map(|(index, _)| format!("Display {}", index + 1));
        let home = self.home_group(screen, cx).filter(|home| *home != group.id);
        let also = home
            .and_then(|home| groups.group(home))
            .map(|home| format!("Also in {}", home.name));
        div()
            .max_w_full()
            .flex()
            .flex_col()
            .gap_2()
            .children(picture)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .text_center()
                    .text_xs()
                    .text_color(p.fg_muted)
                    .children(display)
                    .children(self.marker_boards(screen, cx))
                    .children(also)
                    .children(status),
            )
    }

    fn act(&mut self, group: u32, action: Action, window: &mut Window, cx: &mut Context<Self>) {
        match action {
            Action::EditExposure(preset) => {
                self.edit_exposure(group, preset, window, cx);
                self.opened = Some(Part::Exposure(group));
            }
            Action::Check => {
                self.checking = Some(group);
                self.groups.update(cx, ScreenGroups::check_screens);
            }
            Action::History(screen) => {
                self.open_histories.insert(screen);
                self.opened = Some(Part::History(screen));
            }
            Action::Automatic => {
                self.groups
                    .update(cx, |groups, cx| groups.make_automatic(group, cx));
            }
        }
        cx.notify();
    }

    fn move_here(&self, group: &ScreenGroup, p: &Palette, cx: &Context<Self>) -> Option<Div> {
        let id = group.id;
        let groups = self.groups.read(cx);
        if group.screen_ids.is_empty() || groups.everyone_in(id) {
            return None;
        }
        let move_all = button(
            ("screens-move-all", id as usize),
            "Move all trackers here",
            ButtonKind::Secondary,
            p,
        )
        .small()
        .disabled(groups.pending() || self.form_open())
        .on_click(cx.listener(move |this, _, _, cx| {
            this.groups.update(cx, |groups, cx| groups.move_all(id, cx));
        }));
        Some(div().flex().child(move_all))
    }

    /// What people rarely change, with the markers' power and the exposure at the top.
    fn menu(
        &self,
        group: &ScreenGroup,
        confirms: bool,
        preset: Option<(u32, u32)>,
        p: &Palette,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let id = group.id;
        let busy = self.groups.read(cx).pending() || self.form_open();
        let has_screens = !group.screen_ids.is_empty();
        let screens = screens_of(group);
        let mut items: Vec<(String, Action)> = Vec::new();
        if has_screens {
            items.push(("Edit exposure".to_owned(), Action::EditExposure(preset)));
        }
        if confirms {
            items.push(("Check the markers".to_owned(), Action::Check));
        }
        for screen in &screens {
            let corrections = self.workspace.read(cx).corrections.get(screen);
            if corrections.is_some_and(|corrections| !corrections.is_empty())
                && self.home_group(*screen, cx) == Some(id)
            {
                let label = if screens.len() == 1 {
                    "History".to_owned()
                } else {
                    format!("History of {}", screen_label(*screen))
                };
                items.push((label, Action::History(*screen)));
            }
        }
        if !group.automatic {
            let label = if has_screens {
                "Switch to automatic"
            } else {
                "Remove"
            };
            items.push((label.to_owned(), Action::Automatic));
        }
        let power = marker_power::name(power_of(group));
        let summary = match preset {
            Some((exposure_us, gain)) => format!("{power} · {}", describe(exposure_us, gain)),
            None => format!("{power} · No shared exposure yet"),
        };
        let view = cx.entity();
        Button::new(("screen-menu", id as usize))
            .ghost()
            .accessibility_label(format!("More for {}", group.name))
            .child(icon(Icon::More, 20.0, p.fg_muted))
            .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, window, _| {
                let menu = menu.label(summary.clone()).separator();
                items.iter().fold(menu, |menu, (label, action)| {
                    let action = *action;
                    menu.item(PopupMenuItem::new(label.clone()).disabled(busy).on_click(
                        window.listener_for(&view, move |this, _, window, cx| {
                            this.act(id, action, window, cx);
                        }),
                    ))
                })
            })
    }

    /// Why a tracker can't use this card's screens and an earlier card's at once, when only their
    /// exposure or their markers' power keeps them apart.
    fn apart_from(&self, group: &ScreenGroup, p: &Palette, cx: &mut Context<Self>) -> Option<Div> {
        let groups = self.groups.read(cx);
        let (other, reason) = keeps_apart(group, groups.groups())?;
        let preset = other.preset.clone().filter(|_| reason == Apart::Exposure);
        let (id, busy) = (group.id, groups.pending() || self.form_open());
        let text = match reason {
            Apart::Exposure => format!(
                "The exposure differs from {}, so a tracker can't use both at once.",
                other.name
            ),
            Apart::Power => format!(
                "The markers need another exposure than those of {}, so a tracker can't use both at once.",
                other.name
            ),
        };
        let same = preset.map(|preset| {
            button(
                ("same-exposure", id as usize),
                "Use the same exposure",
                ButtonKind::Secondary,
                p,
            )
            .small()
            .disabled(busy)
            .on_click(cx.listener(move |this, _, _, cx| {
                this.groups
                    .update(cx, |groups, cx| groups.set_exposure(id, preset.clone(), cx));
            }))
        });
        Some(
            div()
                .flex()
                .flex_col()
                .items_start()
                .gap_2()
                .text_sm()
                .text_color(p.fg_muted)
                .child(text)
                .children(same),
        )
    }
}

/// What keeps two cards apart, apart from looking alike.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Apart {
    Exposure,
    Power,
}

/// The first earlier group that `group` would be together with, if that were the same for both.
fn keeps_apart<'a>(
    group: &ScreenGroup,
    groups: &'a [ScreenGroup],
) -> Option<(&'a ScreenGroup, Apart)> {
    let mut earlier = groups
        .iter()
        .take_while(|other| other.id != group.id)
        .filter(|other| other.automatic && group.automatic && !other.screen_ids.is_empty());
    let exposure = |other: &&ScreenGroup| {
        other.power == group.power
            && other
                .preset
                .as_ref()
                .zip(group.preset.as_ref())
                .is_some_and(|(theirs, ours)| theirs != ours)
    };
    if let Some(other) = earlier.clone().find(exposure) {
        return Some((other, Apart::Exposure));
    }
    let other = earlier.find(|other| other.power != group.power)?;
    Some((other, Apart::Power))
}

#[cfg(test)]
mod tests {
    use odyssey_hub_server_interface::{MarkerPower, ScreenGroup, TrackingExposurePreset};

    use super::{Apart, keeps_apart};

    #[test]
    fn a_card_says_what_keeps_its_screens_from_joining_others() {
        let group = |id, power: MarkerPower, exposure_us| ScreenGroup {
            id,
            power: power.into(),
            screen_ids: vec![id],
            automatic: true,
            preset: Some(TrackingExposurePreset {
                exposure_us,
                gain: 1,
            }),
            ..ScreenGroup::default()
        };
        let groups = [
            group(0, MarkerPower::Low, 200),
            group(1, MarkerPower::High, 100),
            group(2, MarkerPower::Low, 900),
            // Looks like the first. The warning says so.
            group(3, MarkerPower::Low, 200),
            ScreenGroup {
                automatic: false,
                ..group(4, MarkerPower::High, 300)
            },
        ];
        let reasons: Vec<_> = groups
            .iter()
            .map(|group| keeps_apart(group, &groups).map(|(other, reason)| (other.id, reason)))
            .collect();
        assert_eq!(
            reasons,
            [
                None,
                Some((0, Apart::Power)),
                Some((0, Apart::Exposure)),
                Some((2, Apart::Exposure)),
                None
            ]
        );
    }
}
