//! Where trackers are, as Setup, Screens and the end of a calibration show it: the offer to move them
//! to a screen, and what the last change did, with its Undo.

use gpui::{App, Div, Entity, ParentElement as _, SharedString, Styled as _, div};
use odyssey_hub_server_interface::ExposureMode;

use super::device_label::{device_label_in, name_some};
use crate::components::ui::{self, AlertKind, ButtonKind, button};
use crate::hub::HubHandle;
use crate::screen_groups::{Did, Done, ScreenGroups, has_screen, power_of};
use crate::theme::Palette;

/// The names of these trackers, as far as they are connected.
fn names(trackers: &[[u8; 6]], cx: &App) -> String {
    let devices = &cx.global::<HubHandle>().0.read(cx).devices;
    let names: Vec<String> = devices
        .iter()
        .filter(|device| trackers.contains(&device.uuid))
        .map(|device| device_label_in(device, devices))
        .collect();
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    name_some(&names)
}

/// What a change did. `place` is the group it shows with, and `movers` names the trackers it moved.
fn said(what: &Did, place: &str, movers: &str) -> String {
    match what {
        Did::Moved(_) if movers.is_empty() => format!("Your trackers are on {place} now."),
        Did::Moved(_) => format!("Moved {movers} to {place}."),
        Did::Grouped => format!(
            "A tracker on {place} can now aim at every screen in the group. Arrange the markers differently on each screen, so that the tracker can tell them apart."
        ),
        Did::Saved => format!("Saved {place}."),
        Did::Removed {
            name,
            screens,
            had_trackers,
        } => {
            let verb = if screens.len() > 1 {
                "Separated"
            } else {
                "Removed"
            };
            if *had_trackers {
                format!("{verb} {name}. Its trackers are on {place} now.")
            } else {
                format!("{verb} {name}.")
            }
        }
    }
}

/// Who keeps a custom exposure on the group they moved to, when that has a shared one.
fn kept_custom(done: &Done, groups: &ScreenGroups) -> Vec<[u8; 6]> {
    let Did::Moved(moved) = &done.what else {
        return Vec::new();
    };
    let shared = groups
        .group(done.group)
        .is_some_and(|group| group.preset.is_some());
    moved
        .iter()
        .copied()
        .filter(|uuid| shared && groups.exposure_override(*uuid) == Some(ExposureMode::Fixed))
        .collect()
}

pub(super) fn keeps_custom(count: usize, names: &str) -> String {
    if count == 1 {
        format!("{names} keeps its custom exposure.")
    } else {
        format!("{names} keep their custom exposure.")
    }
}

/// What the last change did, with its Undo, until the next one.
pub(crate) fn done_notice(model: &Entity<ScreenGroups>, p: &Palette, cx: &App) -> Option<Div> {
    let groups = model.read(cx);
    let done = groups.done()?;
    let place = groups
        .done_at()
        .and_then(|id| groups.group(id))
        .map_or("another screen", |group| &group.name);
    let movers = match &done.what {
        Did::Moved(moved) => names(moved, cx),
        _ => String::new(),
    };
    let line = |text: String| {
        div()
            .flex()
            .items_center()
            .gap_3()
            .text_sm()
            .child(div().flex_1().min_w_0().child(text))
    };
    let custom = kept_custom(done, groups);
    let share = (!custom.is_empty()).then(|| {
        let (model, trackers) = (model.clone(), custom.clone());
        line(keeps_custom(custom.len(), &names(&custom, cx))).child(
            button(
                "share-exposure",
                "Use shared exposure",
                ButtonKind::Secondary,
                p,
            )
            .small()
            .disabled(groups.pending())
            .on_click(move |_, _, cx| {
                model.update(cx, |groups, cx| groups.share_exposure(&trackers, cx));
            }),
        )
    });
    let undo = model.clone();
    Some(
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                line(said(&done.what, place, &movers)).child(
                    button("screens-undo", "Undo", ButtonKind::Secondary, p)
                        .small()
                        .disabled(groups.pending())
                        .on_click(move |_, _, cx| undo.update(cx, ScreenGroups::undo)),
                ),
            )
            .children(
                done.problem
                    .clone()
                    .map(|problem| ui::alert(AlertKind::Warning, p, problem)),
            )
            .children(share),
    )
}

/// Offers to bring the tracker chosen in Setup to `screen` when it is somewhere else, and says what
/// that did. `None` when it is there already. `here` is what the page calls the screen.
pub(crate) fn move_card(
    title: impl Into<SharedString>,
    model: &Entity<ScreenGroups>,
    screen: u8,
    here: &str,
    p: &Palette,
    cx: &App,
) -> Option<Div> {
    let groups = model.read(cx);
    let tracker = groups.selected()?;
    let target = groups.group_with(screen)?;
    let current = groups
        .tracker()?
        .active_group
        .and_then(|id| groups.group(id));
    let there = current.is_some_and(|group| has_screen(group, screen));
    let done = there.then(|| done_notice(model, p, cx)).flatten();
    let error = groups.error();
    if there && done.is_none() && error.is_none() {
        return None;
    }
    let pending = groups.pending();
    let several = groups.views().count() > 1;
    let action =
        |id: &'static str,
         label: &'static str,
         kind: ButtonKind,
         run: fn(&mut ScreenGroups, u32, &mut gpui::Context<ScreenGroups>)| {
            let (model, target) = (model.clone(), target.id);
            button(id, label, kind, p)
                .small()
                .disabled(pending)
                .on_click(move |_, _, cx| model.update(cx, |groups, cx| run(groups, target, cx)))
        };
    let row = || div().flex().flex_wrap().items_center().gap_2();
    let mut card = ui::card(p)
        .gap_3()
        .child(ui::card_title(p, title))
        .children(error.map(|error| ui::alert(AlertKind::Danger, p, error.to_owned())));
    let Some(current) = current.filter(|_| !there) else {
        // The tracker couldn't take the exposure of its screen, so it aims at none.
        return Some(card.children(done).children(error.map(|_| {
            row().child(action(
                "move-again",
                "Try again",
                ButtonKind::Secondary,
                ScreenGroups::move_selected,
            ))
        })));
    };
    let who = if several {
        names(&[tracker], cx)
    } else {
        "Your tracker".to_owned()
    };
    card = card.child(div().text_sm().child(format!(
        "{who} is on {}, so it can't aim at {here}.",
        current.name
    )));
    card = card.child(if several {
        row()
            .child(action(
                "move-all",
                "Move all trackers here",
                ButtonKind::Primary,
                ScreenGroups::move_all,
            ))
            .child(action(
                "move-one",
                "Move only this one",
                ButtonKind::Secondary,
                ScreenGroups::move_selected,
            ))
    } else {
        row().child(action(
            "move-one",
            "Move tracker here",
            ButtonKind::Primary,
            ScreenGroups::move_selected,
        ))
    });
    // One exposure has to fit every screen of a group, so other markers can't join.
    let join = (power_of(current) == power_of(target)).then(|| {
        let (model, from, to) = (model.clone(), current.id, target.id);
        div()
            .flex()
            .flex_col()
            .items_start()
            .gap_2()
            .border_t_1()
            .border_color(p.line)
            .pt_3()
            .text_sm()
            .text_color(p.fg_muted)
            .child(
                "Do you play on both at the same time? Group them, and a tracker can aim at both.",
            )
            .child(
                button("move-group", "Group them", ButtonKind::Secondary, p)
                    .small()
                    .disabled(pending)
                    .on_click(move |_, _, cx| {
                        model.update(cx, |groups, cx| groups.join(from, to, cx));
                    }),
            )
    });
    Some(card.children(join))
}

#[cfg(test)]
mod tests {
    use super::{keeps_custom, said};
    use crate::screen_groups::Did;

    #[test]
    fn a_change_says_what_it_did_and_where_the_trackers_are() {
        let removed = |screens: &[u8], had_trackers| Did::Removed {
            name: "Bay".into(),
            screens: screens.to_vec(),
            had_trackers,
        };
        for (what, movers, text) in [
            (
                Did::Moved(Vec::new()),
                "",
                "Your trackers are on Screen 2 now.",
            ),
            (Did::Moved(vec![[1; 6]]), "Red", "Moved Red to Screen 2."),
            (Did::Saved, "", "Saved Screen 2."),
            (
                removed(&[1, 2], true),
                "",
                "Separated Bay. Its trackers are on Screen 2 now.",
            ),
            (removed(&[1, 2], false), "", "Separated Bay."),
            (removed(&[], false), "", "Removed Bay."),
        ] {
            assert_eq!(said(&what, "Screen 2", movers), text);
        }
        assert_eq!(keeps_custom(1, "Red"), "Red keeps its custom exposure.");
        assert_eq!(
            keeps_custom(2, "Red and Blue"),
            "Red and Blue keep their custom exposure."
        );
    }
}
