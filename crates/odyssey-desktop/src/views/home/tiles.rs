//! The display and the tracker in use, below the next step.

use gpui::{
    AnyElement, Context, Div, IntoElement, ParentElement as _, SharedString, Styled as _, div, px,
};

use super::next_step::{Step, TrackerStatus};
use super::{Changing, HomeEvent, HomeView};
use crate::components::art::{self, picture};
use crate::components::screen_picture::{Markers, screen_picture};
use crate::components::ui::{self, Button, ButtonKind, button};
use crate::components::wizard::Icon;
use crate::theme::Palette;
use crate::views::calibrate::automatic::screens::screen_label;

/// Room for a state such as "Calibrated with a different shape" in two lines.
const WORDS_WIDTH: f32 = 180.0;

/// The height with a state of two lines and the button under it, so that a state that changes
/// doesn't move the page.
pub(super) const TILE_HEIGHT: f32 = 144.0;

fn tile(
    drawing: impl IntoElement,
    name: impl Into<SharedString>,
    states: Vec<Div>,
    change: Option<Button>,
    p: &Palette,
) -> Div {
    ui::card(p)
        .flex_row()
        .items_center()
        .gap_4()
        .flex_basis(px(360.0))
        .flex_grow(1.0)
        .min_w_0()
        .min_h(px(TILE_HEIGHT))
        .py_3()
        .child(div().flex_none().w(px(130.0)).child(drawing))
        .child(
            // The button goes under the words when both don't fit side by side.
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_wrap()
                .items_center()
                .gap_x_4()
                .gap_y_2()
                .child(
                    div()
                        .flex_1()
                        .min_w(px(WORDS_WIDTH))
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(ui::card_title(p, name))
                        .child(div().flex().flex_wrap().gap_x_4().children(states)),
                )
                .children(change),
        )
}

impl HomeView {
    pub(super) fn tiles(&self, step: Step, p: &Palette, cx: &mut Context<Self>) -> AnyElement {
        div()
            .flex()
            .flex_wrap()
            .gap_4()
            .child(self.display_tile(step, p, cx))
            .child(self.tracker_tile(step, p, cx))
            .into_any_element()
    }

    fn change_button(
        &self,
        id: &'static str,
        what: Changing,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> Option<Button> {
        (self.changing != Some(what)).then(|| {
            button(id, "Change", ButtonKind::Secondary, p).on_click(cx.listener(
                move |this, _, _, cx| {
                    this.changing = Some(what);
                    cx.notify();
                },
            ))
        })
    }

    fn display_tile(&self, step: Step, p: &Palette, cx: &mut Context<Self>) -> Div {
        let workspace = self.workspace.read(cx);
        let selection = self.selection.read(cx);
        let screen = self.screen(cx);
        let name = match (screen, selection.selected()) {
            (Some(screen), _) => screen_label(screen),
            (None, Some(index)) => format!("Display {}", index + 1),
            (None, None) => "No display".to_owned(),
        };
        let warning = |text: String| ui::status(Icon::Warning, p.warning_ink, text, p);
        let looks_like = screen.and_then(|screen| self.screen_groups.read(cx).looks_like(screen));
        let misshapen = screen
            .zip(selection.selected_monitor())
            .is_some_and(|(screen, monitor)| workspace.shape_differs(screen, &monitor.key));
        let status = if workspace.calibration_loading {
            ui::status(Icon::Info, p.fg_muted, "Checking calibration…", p)
        } else if workspace.calibration_error.is_some() {
            warning("Couldn't read the saved calibration".into())
        } else if let Some(other) = looks_like {
            warning(format!("Looks the same as {}", screen_label(other)))
        } else if misshapen {
            warning("Calibrated with a different shape".into())
        } else if screen.is_some() {
            ui::status(Icon::Check, p.success_ink, "Calibrated", p)
        } else {
            ui::status(Icon::Info, p.fg_muted, "Not calibrated", p)
        };
        let drawing = screen_picture(
            &self.drawn_screen(screen, cx),
            div(),
            &if screen.is_some() {
                Markers::Plain
            } else {
                Markers::Seen(false)
            },
            p,
        );
        let change = (step != Step::ChooseDisplay)
            .then(|| self.change_button("change-display", Changing::Display, p, cx))
            .flatten();
        tile(drawing, name, vec![status], change, p)
    }

    fn tracker_tile(&self, step: Step, p: &Palette, cx: &mut Context<Self>) -> Div {
        let drawing = |dimmed: bool| picture(art::Device::Tracker, 130.0).dimmed(dimmed);
        let hub = self.hub.read(cx);
        let Some((uuid, status)) = self
            .workspace
            .read(cx)
            .selected_device
            .zip(self.tracker_status(cx))
        else {
            let text = if hub.service.is_none() {
                "Starting Odyssey…"
            } else if hub.devices.is_empty() {
                "None connected"
            } else {
                "None chosen"
            };
            let status = ui::status(Icon::Info, p.fg_muted, text, p);
            let offered = self.pairing_offer.read(cx).card().is_some();
            let next = match step {
                Step::ConnectTracker | Step::ChooseTracker => None,
                _ if hub.devices.is_empty() => (!offered).then(|| {
                    button("pair-tracker", "Pair tracker", ButtonKind::Secondary, p)
                        .on_click(cx.listener(|_, _, _, cx| cx.emit(HomeEvent::Pairing)))
                }),
                _ => self.change_button("change-tracker", Changing::Tracker, p, cx),
            };
            return tile(drawing(true), "No tracker", vec![status], next, p);
        };
        let mut states = vec![match status {
            TrackerStatus::Ready => ui::status(Icon::Check, p.success_ink, status.label(), p),
            TrackerStatus::Offline | TrackerStatus::Unknown => {
                ui::status(Icon::Info, p.fg_muted, status.label(), p)
            }
            _ => ui::status(Icon::Warning, p.warning_ink, status.label(), p),
        }];
        if let Some((percent, charging)) = hub.battery_states.get(&uuid).copied()
            && status == TrackerStatus::Ready
        {
            states.push(ui::battery(percent, charging, p));
        }
        let change = self.change_button("change-tracker", Changing::Tracker, p, cx);
        let absent = matches!(status, TrackerStatus::Offline | TrackerStatus::Unknown);
        tile(
            drawing(absent),
            self.hub.read(cx).name_of(uuid),
            states,
            change,
            p,
        )
    }
}

#[cfg(test)]
mod tests {
    use gpui::test::TestWindowExt as _;
    use gpui::{
        AppContext as _, InteractiveElement as _, Render, TestAppContext, TestSupportExt as _,
        Window,
    };

    use super::*;
    use crate::test_app::{inside, text_lines};
    use crate::theme::PALETTE;

    struct Page {
        width: f32,
        state: &'static str,
    }

    impl Render for Page {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let p = &PALETTE;
            let state = ui::status(Icon::Warning, p.warning_ink, self.state, p);
            let change = button("change", "Change", ButtonKind::Secondary, p);
            div().flex().flex_col().items_start().underline().child(
                tile(div().h(px(80.0)), "Screen 1", vec![state], Some(change), p)
                    .id("tile")
                    .test_support()
                    .flex_none()
                    .w(px(self.width)),
            )
        }
    }

    #[gpui::test]
    fn the_words_and_the_button_of_a_tile_have_their_own_place_at_every_width(
        cx: &mut TestAppContext,
    ) {
        crate::test_app::start(cx);
        let window = cx.add_window(|_, _| Page {
            width: 0.0,
            state: "",
        });
        for width in (360_u16..=760).step_by(20).map(f32::from) {
            for state in [
                "Calibrated",
                "Calibrated with a different shape",
                "Couldn't read the saved calibration",
            ] {
                window
                    .update(cx, |page, _, _| (page.width, page.state) = (width, state))
                    .expect("test window open");
                let (tile, change, lines) = cx
                    .update_window(window.into(), |_, window, cx| {
                        window.render_frame(cx);
                        let bounds = |id| window.find(id).bounds();
                        (bounds("tile"), bounds("change"), text_lines(window))
                    })
                    .expect("test window open");
                let name = format!("{state:?} at {width} px");
                assert!(
                    lines.len() >= 3,
                    "{name}: the name, the state and the button"
                );
                assert!(inside(change, tile), "{name}: {change:?}");
                for line in lines {
                    assert!(inside(line, tile), "{name}: {line:?} sticks out");
                    assert!(
                        inside(line, change) || !line.intersects(&change),
                        "{name}: {line:?} is under the button"
                    );
                }
                assert_eq!(tile.size.height, px(TILE_HEIGHT), "{name}: the page moves");
            }
        }
    }
}
