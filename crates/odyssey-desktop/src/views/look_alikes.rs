//! The warning about two screens that a tracker can mistake for each other: which two, and which
//! marker to move.

use gpui::component::tooltip::Tooltip;
use gpui::{
    AnyElement, App, Div, Entity, InteractiveElement as _, IntoElement as _, ParentElement as _,
    SharedString, StatefulInteractiveElement as _, Styled as _, TestSupportExt as _, div, px,
};
use odyssey_autocalib::solve::METERS_PER_INCH;
use odyssey_hub_server_interface::{CalibratedScreen, LookAlike, MarkerMove};

use crate::components::screen_picture::{Markers, direction, screen_picture};
use crate::components::ui::{self, Button};
use crate::components::wizard::{Icon, icon};
use crate::screen_groups::ScreenGroups;
use crate::theme::Palette;
use crate::views::calibrate::automatic::screens::screen_label;
use crate::workspace::{Workspace, WorkspaceHandle};

/// Why two screens look alike, for the warning symbol.
pub(crate) const LOOK_ALIKE_REASON: &str =
    "Trackers recognize a screen by where its six markers are, and these two match.";

/// How the app calls a screen of the hub's list.
pub(crate) fn numbered(id: u32) -> String {
    u8::try_from(id).map_or_else(|_| "Screen".to_owned(), screen_label)
}

/// A warning symbol that says more when you point at it.
pub(crate) fn warning_mark(
    id: impl Into<gpui::ElementId>,
    tip: impl Into<SharedString>,
    p: &Palette,
) -> AnyElement {
    let tip = tip.into();
    div()
        .id(id)
        .test_support()
        .role(gpui::Role::Image)
        .aria_label(tip.clone())
        .flex_none()
        .child(icon(Icon::Warning, 18.0, p.warning_ink))
        .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
        .into_any_element()
}

/// `44 cm (17 in)`. A marker can't be placed more exactly by hand.
fn distance(meters: f32) -> String {
    format!(
        "{:.0} cm ({:.0} in)",
        meters * 100.0,
        f64::from(meters) / METERS_PER_INCH
    )
}

fn what_to_do(screen: &CalibratedScreen, fix: Option<&MarkerMove>) -> String {
    let name = numbered(screen.id);
    let marker = fix.and_then(|fix| Some((fix, screen.markers.get(fix.marker as usize)?)));
    match marker {
        Some((fix, marker)) => format!(
            "On {name}, move the circled marker {} {}. Then calibrate {name} again.",
            distance(fix.distance_m),
            direction(marker, fix, screen.width_m / screen.height_m)
        ),
        None => format!(
            "Arrange the markers of {name} differently from your other screens. Then calibrate {name} again."
        ),
    }
}

/// Which two screens look alike, and how to change one. `action` starts the calibration.
pub(crate) fn look_alike_card(
    groups: &ScreenGroups,
    found: &LookAlike,
    action: Option<Button>,
    p: &Palette,
) -> Option<Div> {
    let (like, screen) = (groups.screen(found.like)?, groups.screen(found.screen)?);
    let fix = found.r#move.as_ref();
    let picture = |drawn: Div| div().flex_1().min_w(px(200.)).max_w(px(340.)).child(drawn);
    Some(
        ui::card(p)
            .border_color(p.warning_ink)
            .gap_3()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(warning_mark(
                        ("look-alike", found.screen as usize),
                        LOOK_ALIKE_REASON,
                        p,
                    ))
                    .child(ui::card_title(
                        p,
                        format!(
                            "{} and {} look the same to your trackers",
                            numbered(found.like),
                            numbered(found.screen)
                        ),
                    )),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_4()
                    .child(picture(screen_picture(
                        like,
                        numbered(like.id),
                        &Markers::Plain,
                        p,
                    )))
                    .child(picture(screen_picture(
                        screen,
                        numbered(screen.id),
                        &fix.map_or(Markers::Plain, |fix| {
                            Markers::Move(fix, distance(fix.distance_m))
                        }),
                        p,
                    ))),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap_3()
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(260.))
                            .text_sm()
                            .child(what_to_do(screen, fix))
                            .child(
                                div()
                                    .text_color(p.fg_muted)
                                    .child("Until then, a tracker works on one of them at a time."),
                            ),
                    )
                    .children(action),
            ),
    )
}

/// Selects the display that shows `screen` in Setup, where it can be calibrated again. False when
/// none does.
pub(crate) fn select_display(screen: u32, cx: &mut App) -> bool {
    let workspace: Entity<Workspace> = cx.global::<WorkspaceHandle>().0.clone();
    let shown = u8::try_from(screen).ok().and_then(|screen| {
        let (index, _) = workspace.read(cx).display_of_screen(screen, cx)?;
        Some(index)
    });
    if let Some(index) = shown {
        let monitors = workspace.read(cx).monitors.clone();
        monitors.update(cx, |monitors, cx| monitors.select(index, cx));
    }
    shown.is_some()
}

#[cfg(test)]
mod tests {
    use odyssey_hub_server_interface::Vector2;

    use super::*;

    #[test]
    fn the_warning_says_which_marker_goes_where() {
        let screen = CalibratedScreen {
            id: 1,
            markers: vec![Vector2 { x: 0.5, y: 0.0 }],
            width_m: 1.22,
            height_m: 0.69,
            ..CalibratedScreen::default()
        };
        let fix = MarkerMove {
            marker: 0,
            to: Some(Vector2 { x: 0.3, y: 0.0 }),
            distance_m: 0.244,
        };
        assert_eq!(
            what_to_do(&screen, Some(&fix)),
            "On Screen 2, move the circled marker 24 cm (10 in) to the left. Then calibrate Screen 2 again."
        );
        assert_eq!(
            what_to_do(&screen, None),
            "Arrange the markers of Screen 2 differently from your other screens. Then calibrate Screen 2 again."
        );
    }
}
