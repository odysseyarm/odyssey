//! The screen picker: the displays drawn to scale as clickable tiles, with an Identify button.

use std::time::Duration;

use gpui::{
    App, Context, Div, Entity, FontWeight, Hsla, InteractiveElement as _, IntoElement,
    ParentElement as _, Render, Role, Stateful, StatefulInteractiveElement as _, Styled as _,
    Subscription, Task, Toggled, Window, div, px, relative,
};

use super::identify_overlay::{IDENTIFY_DURATION, identify_monitors};
use super::monitor_layout::{Detail, MonitorInfo, Tile, detail_for, layout};
use super::monitor_selection::MonitorSelection;
use crate::components::ui::{ButtonKind, button, focus_ring};
use crate::theme::{PALETTE, Palette, RADIUS};

/// Widest and tallest the diagram grows, in pixels. The diagram shrinks below
/// the width when its container is narrower.
const DIAGRAM_SIZE: [f64; 2] = [416.0, 200.0];

/// Keeps the Identify button disabled a moment past the overlay, so overlays
/// never stack.
const IDENTIFY_COOLDOWN: Duration = Duration::from_millis(400);

pub(crate) struct ScreenPicker {
    selection: Entity<MonitorSelection>,
    heading: fn(&Palette) -> Div,
    identifying: bool,
    identify_reset: Option<Task<()>>,
    _selection_changed: Subscription,
}

impl ScreenPicker {
    pub(crate) fn new(
        selection: Entity<MonitorSelection>,
        heading: fn(&Palette) -> Div,
        cx: &mut Context<Self>,
    ) -> Self {
        let selection_changed = cx.observe(&selection, |_, _, cx| cx.notify());
        Self {
            selection,
            heading,
            identifying: false,
            identify_reset: None,
            _selection_changed: selection_changed,
        }
    }

    fn identify(&mut self, cx: &mut Context<Self>) {
        self.identifying = true;
        identify_monitors(cx);
        let timer = cx
            .background_executor()
            .timer(IDENTIFY_DURATION + IDENTIFY_COOLDOWN);
        self.identify_reset = Some(cx.spawn(async move |this, cx| {
            timer.await;
            let _ = this.update(cx, |picker, cx| {
                picker.identifying = false;
                cx.notify();
            });
        }));
        cx.notify();
    }
}

impl Render for ScreenPicker {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = &PALETTE;
        let (monitors, selected) = {
            let selection = self.selection.read(cx);
            (selection.monitors().to_vec(), selection.selected())
        };
        let diagram = layout(&monitors, DIAGRAM_SIZE[0], DIAGRAM_SIZE[1]);

        let header = div()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .child((self.heading)(p))
            .child(
                button("identify-monitors", "Identify", ButtonKind::Secondary, p)
                    .small()
                    .disabled(monitors.is_empty() || self.identifying)
                    .on_click(cx.listener(|picker, _, _, cx| picker.identify(cx))),
            );

        let body = match diagram {
            Some(diagram) => {
                let diagram_box = div()
                    .flex()
                    .justify_center()
                    .rounded(px(RADIUS))
                    .bg(p.surface_alt)
                    .p_3()
                    .children(display_diagram(&self.selection, DIAGRAM_SIZE, None, cx));

                // A tile too small for its name and resolution gets them spelled out here.
                let selected_detail = selected
                    .filter(|&i| {
                        diagram
                            .tiles
                            .get(i)
                            .is_some_and(|tile| detail_for(tile) != Detail::Full)
                    })
                    .and_then(|i| monitors.get(i).map(|m| (i, m)))
                    .map(|(i, monitor)| {
                        let primary = if monitor.primary {
                            " (main display)"
                        } else {
                            ""
                        };
                        div()
                            .text_sm()
                            .text_color(p.fg_muted)
                            .text_center()
                            .child(format!(
                                "{}. {}, {}{primary}",
                                i + 1,
                                monitor.display_name(),
                                monitor.resolution()
                            ))
                    });
                let primary_legend = monitors
                    .iter()
                    .zip(&diagram.tiles)
                    .any(|(m, t)| m.primary && detail_for(t) != Detail::Full)
                    .then(|| {
                        div()
                            .text_xs()
                            .text_color(p.fg_muted)
                            .text_center()
                            .child("★ main display")
                    });
                div()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .child(diagram_box)
                    .children(selected_detail)
                    .children(primary_legend)
            }
            None => div()
                .rounded(px(RADIUS))
                .bg(p.surface_alt)
                .p_6()
                .text_center()
                .text_sm()
                .text_color(p.fg_muted)
                .child("No displays found."),
        };

        div().flex().flex_col().gap_3().child(header).child(body)
    }
}

/// The displays drawn to scale, each a button that chooses it. `note` says something about each
/// display instead of its name and resolution. `None` without a display.
pub(crate) fn display_diagram(
    selection: &Entity<MonitorSelection>,
    [width, height]: [f64; 2],
    note: Option<&dyn Fn(&MonitorInfo) -> String>,
    cx: &App,
) -> Option<Div> {
    let (monitors, selected) = {
        let selection = selection.read(cx);
        (selection.monitors(), selection.selected())
    };
    let diagram = layout(monitors, width, height)?;
    let tiles = monitors.iter().zip(&diagram.tiles).enumerate();
    let tiles = tiles.map(|(i, (monitor, tile))| {
        let selection = selection.clone();
        monitor_tile(
            i,
            monitor,
            tile,
            [diagram.width, diagram.height],
            selected == Some(i),
            note.map(|note| note(monitor)),
            &PALETTE,
            move |cx| selection.update(cx, |selection, cx| selection.select(i, cx)),
        )
    });
    Some(
        div()
            .relative()
            .w(px(diagram.width as f32))
            .max_w(relative(1.0))
            .aspect_ratio((diagram.width / diagram.height) as f32)
            .children(tiles),
    )
}

/// One clickable monitor in the diagram. `select` runs when it is clicked.
#[expect(
    clippy::too_many_arguments,
    reason = "a tile is exactly its monitor, geometry, state and handler"
)]
fn monitor_tile(
    index: usize,
    monitor: &MonitorInfo,
    tile: &Tile,
    [diagram_width, diagram_height]: [f64; 2],
    selected: bool,
    note: Option<String>,
    p: &Palette,
    select: impl Fn(&mut App) + 'static,
) -> impl IntoElement {
    let detail = detail_for(tile);
    let number = index + 1;
    let (bg, border, fg, hover_bg, hover_border) = if selected {
        (
            p.control,
            p.accent,
            p.fg_strong,
            p.control_hover,
            p.accent_strong,
        )
    } else {
        (p.surface, p.line_strong, p.fg, p.surface_hover, p.fg_muted)
    };
    let badge_bg: Hsla = if selected {
        p.accent.into()
    } else {
        p.surface_alt.into()
    };
    let badge_fg = if selected { p.on_accent } else { p.fg_strong };
    let fg_hsla: Hsla = fg.into();

    // The wrapper's padding leaves a visible gap between touching monitors.
    let placed = |content: Stateful<Div>| {
        div()
            .absolute()
            .p_0p5()
            .left(relative((tile.x / diagram_width) as f32))
            .top(relative((tile.y / diagram_height) as f32))
            .w(relative((tile.w / diagram_width) as f32))
            .h(relative((tile.h / diagram_height) as f32))
            .child(content)
    };
    let mut content = div()
        .id(("monitor-tile", index))
        .role(Role::RadioButton)
        .aria_label(format!("Display {number}"))
        .aria_toggled(if selected {
            Toggled::True
        } else {
            Toggled::False
        })
        .tab_index(0)
        .focus_visible(|style| focus_ring(style, p.surface_alt, p))
        .relative()
        .size_full()
        .overflow_hidden()
        .rounded(px(RADIUS))
        .border_2()
        .border_color(border)
        .bg(bg)
        .text_color(fg)
        .px_1()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap_0p5()
        .text_center()
        .cursor_pointer()
        // A tile under this one must not take the same click. The page still scrolls.
        .block_mouse_except_scroll()
        .hover(move |s| s.bg(hover_bg).border_color(hover_border))
        .on_click(move |_, _, cx| select(cx))
        .child(
            div()
                .flex()
                .items_center()
                .justify_center()
                .size_6()
                .flex_shrink_0()
                .rounded_full()
                .bg(badge_bg)
                .text_color(badge_fg)
                .text_sm()
                .font_weight(FontWeight::BOLD)
                .child(number.to_string()),
        );
    if selected {
        content = content.shadow_md();
    }
    if let Some(note) = note {
        let label = div().max_w_full().truncate().text_sm().child(note);
        content = content.children((detail != Detail::Minimal).then_some(label));
        return placed(content);
    }
    if matches!(detail, Detail::Named | Detail::Full) {
        content = content.child(
            div()
                .max_w_full()
                .truncate()
                .text_xs()
                .font_weight(FontWeight::MEDIUM)
                .child(monitor.display_name().to_owned()),
        );
    }
    if detail != Detail::Minimal {
        content = content.child(
            div()
                .max_w_full()
                .truncate()
                .text_size(px(12.0))
                .opacity(0.8)
                .child(monitor.resolution()),
        );
    }
    if monitor.primary {
        content = if detail == Detail::Full {
            content.child(
                div()
                    .rounded_full()
                    .px_1p5()
                    .text_size(px(12.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .bg(fg_hsla.opacity(0.15))
                    .child("Main display"),
            )
        } else {
            content.child(div().absolute().top_0p5().right_1().text_xs().child("★"))
        };
    }

    placed(content)
}
