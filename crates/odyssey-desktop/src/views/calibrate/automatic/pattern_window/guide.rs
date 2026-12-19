use std::time::Instant;

use gpui::{
    AnyElement, Context, FontWeight, InteractiveElement as _, IntoElement as _, KeyDownEvent,
    MouseButton, MouseDownEvent, MouseMoveEvent, ParentElement as _, Styled as _, Window,
    WindowAppearance, div, px,
};
use nalgebra::Point2;
use odyssey_autocalib::manual::TICKS;
use odyssey_autocalib::placement::tracker_order;
use tokio::sync::mpsc::UnboundedSender;

use super::marker_art::marker;
use super::mode::PatternEvent;
use super::screen::PatternView;
use crate::components::ui::{ButtonKind, button};
use crate::theme::{MOTION_MOVEMENT, Palette, RADIUS_LG};

type Layout = [[f64; 2]; 6];
const SIDES: Layout = [
    TICKS[0],
    TICKS[1],
    TICKS[2],
    [0.0, 0.5],
    [1.0, 0.28],
    [1.0, 0.72],
];
const HANDLE: f32 = 76.0;

#[derive(Clone, Copy, PartialEq)]
enum Choice {
    Standard,
    Sides,
    Freeform,
}

pub(super) struct Guide {
    choice: Choice,
    ticks: Layout,
    from: Layout,
    changed: Instant,
    selected: usize,
    dragging: bool,
}

fn viewport(window: &Window) -> [f32; 2] {
    let size = window.viewport_size();
    [size.width.into(), size.height.into()]
}

fn problem(ticks: &Layout, [w, h]: [f32; 2]) -> Option<&'static str> {
    let points = ticks.map(|[u, v]| Point2::new(u * f64::from(w), v * f64::from(h)));
    for (i, a) in points.iter().enumerate() {
        if points[..i]
            .iter()
            .any(|b| (a - b).norm_squared() < f64::from(HANDLE).powi(2))
        {
            return Some("Move the markers farther apart.");
        }
    }
    tracker_order(&points)
        .err()
        .map(|_| "Line up three markers across the top. Keep the others below them.")
}

// The front reads clockwise from edge 1. The edge facing the picture depends on the bezel.
fn orientation([u, v]: [f64; 2], [w, h]: [f32; 2], index: usize) -> (u8, u8) {
    let distances = [
        v * f64::from(h),
        (1.0 - u) * f64::from(w),
        (1.0 - v) * f64::from(h),
        u * f64::from(w),
    ];
    let side = (0..4)
        .min_by(|&a, &b| distances[a].total_cmp(&distances[b]))
        .unwrap_or(0) as u8;
    let edge = [1, 2, 3, 4, 1, 2][index];
    ((side + 7 - edge) % 4, edge)
}

impl Guide {
    pub(super) fn new() -> Self {
        Self {
            choice: Choice::Standard,
            ticks: TICKS,
            from: TICKS,
            changed: Instant::now(),
            selected: 0,
            dragging: false,
        }
    }

    pub(super) fn positions(&self, window: &Window) -> Option<Layout> {
        (!self.dragging && problem(&self.ticks, viewport(window)).is_none()).then_some(self.ticks)
    }

    fn choose(&mut self, choice: Choice) {
        self.from = self.ticks;
        self.changed = Instant::now();
        self.choice = choice;
        self.dragging = false;
        self.ticks = match choice {
            Choice::Standard => TICKS,
            Choice::Sides => SIDES,
            Choice::Freeform => self.ticks,
        };
    }

    fn drag(&mut self, event: &MouseMoveEvent, window: &Window) {
        if event.pressed_button != Some(MouseButton::Left) {
            self.dragging = false;
            return;
        }
        let size = viewport(window);
        let pointer = [f32::from(event.position.x), f32::from(event.position.y)];
        for axis in 0..2 {
            let span = size[axis];
            let value = f64::from((pointer[axis] / span).clamp(0.0, 1.0));
            let mut snapped = value;
            if pointer[axis] < HANDLE * 0.6 {
                snapped = 0.0;
            } else if pointer[axis] > span - HANDLE * 0.6 {
                snapped = 1.0;
            } else {
                for (i, point) in self.ticks.iter().enumerate() {
                    if i != self.selected && (point[axis] - value).abs() * f64::from(span) < 8.0 {
                        snapped = point[axis];
                        break;
                    }
                }
            }
            self.ticks[self.selected][axis] = snapped;
        }
        self.from = self.ticks;
    }

    pub(super) fn key(
        &mut self,
        event: &KeyDownEvent,
        window: &Window,
        cx: &mut Context<PatternView>,
    ) -> bool {
        let key = event.keystroke.key.as_str();
        match key {
            "enter" => return !event.is_held && self.positions(window).is_some(),
            "t" => self.choose(Choice::Standard),
            "s" => self.choose(Choice::Sides),
            "f" => self.choose(Choice::Freeform),
            "space" if self.choice == Choice::Freeform => self.selected = (self.selected + 1) % 6,
            "up" | "right" | "down" | "left" if self.choice == Choice::Freeform => {
                let axis = usize::from(matches!(key, "up" | "down"));
                let step = if matches!(key, "up" | "left") {
                    -4.0
                } else {
                    4.0
                };
                let pos = &mut self.ticks[self.selected][axis];
                *pos = (*pos + step / f64::from(viewport(window)[axis])).clamp(0.0, 1.0);
                self.from = self.ticks;
            }
            _ => return false,
        }
        cx.notify();
        false
    }

    pub(super) fn render(
        &self,
        window: &mut Window,
        cx: &mut Context<PatternView>,
        events: UnboundedSender<PatternEvent>,
    ) -> AnyElement {
        let p = Palette::for_appearance(WindowAppearance::Dark);
        let size = viewport(window);
        let error = problem(&self.ticks, size);
        let phase = if cx.reduce_motion() || self.dragging {
            3.0
        } else {
            self.changed.elapsed().as_secs_f32() / MOTION_MOVEMENT.as_secs_f32()
        };
        if phase < 3.0 {
            window.request_animation_frame();
        }
        let travel = 1.0 - (1.0 - phase).max(0.0).powi(3);
        let flip = (3.0 - phase).clamp(0.0, 1.0);
        let mut choices = div().flex().flex_wrap().justify_center().gap_2();
        for (id, label, choice) in [
            ("standard", "Top and bottom", Choice::Standard),
            ("sides", "Top and sides", Choice::Sides),
            ("freeform", "Freeform", Choice::Freeform),
        ] {
            let kind = if self.choice == choice {
                ButtonKind::Selected
            } else {
                ButtonKind::Secondary
            };
            choices = choices.child(button(id, label, kind, &p).on_click(cx.listener(
                move |view, _, _, cx| {
                    if let Some(guide) = &mut view.guide {
                        guide.choose(choice);
                        cx.notify();
                    }
                },
            )));
        }
        let hint = match self.choice {
            Choice::Standard => {
                "Recommended. Choose Top and sides if there’s no room below or you see reflections."
            }
            Choice::Sides => {
                "Keep the top three in place. Move one to the left and two to the right."
            }
            Choice::Freeform => {
                "Drag a guide, or press Space to select one and the arrow keys to move it."
            }
        };
        let (turn, edge) = orientation(self.ticks[self.selected], size, self.selected);
        let mut panel = div()
            .flex()
            .flex_col()
            .items_center()
            .gap_3()
            .text_center()
            .max_w(px((size[0] - 2.0 * (HANDLE + 30.0)).max(240.0)))
            .child(
                div()
                    .text_3xl()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("Place your markers"),
            )
            .child(choices)
            .child(div().text_color(p.fg_muted).child(hint));
        if size[1] >= 650.0 && size[0] >= 690.0 {
            let example = |progress| {
                div()
                    .w(px(188.0))
                    .h(px(184.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(marker(turn, edge, 116.0, progress, &p))
            };
            panel = panel.child(
                div()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(example(1.0))
                    .child(
                        div()
                            .text_sm()
                            .text_color(p.fg_muted)
                            .child("Back  →  Front"),
                    )
                    .child(example(flip)),
            );
        }
        panel = panel.child(div().text_color(if error.is_some() { p.warning_ink } else { p.fg }).child(error.unwrap_or("Check the numbers on the back. Point each highlighted edge toward the picture.")))
            .child(button("start-aim", "Start aiming", ButtonKind::Primary, &p).disabled(error.is_some() || self.dragging).on_click(move |_, _, _| { let _ = events.send(PatternEvent::Capture); }))
            .child(div().text_xs().text_color(p.fg_muted).child("T / S / F  ·  Layout      Enter  ·  Start      Esc  ·  Cancel"));
        let mut root = div()
            .relative()
            .size_full()
            .bg(p.canvas)
            .font_family("Inter")
            .text_color(p.fg)
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .child(panel)
            .on_mouse_move(cx.listener(|view, event: &MouseMoveEvent, window, cx| {
                if let Some(guide) = &mut view.guide
                    && guide.dragging
                {
                    guide.drag(event, window);
                    cx.notify();
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|view, _, _, cx| {
                    if let Some(guide) = &mut view.guide
                        && guide.dragging
                    {
                        guide.dragging = false;
                        cx.notify();
                    }
                }),
            );
        for i in (0..6)
            .filter(|&i| i != self.selected)
            .chain([self.selected])
        {
            let tick = self.ticks[i];
            let (turn, edge) = orientation(tick, size, i);
            let offset = |axis: usize| {
                let start = self.from[i][axis] as f32;
                let value = start + (tick[axis] as f32 - start) * travel;
                px((value * size[axis] - HANDLE / 2.0).clamp(0.0, (size[axis] - HANDLE).max(0.0)))
            };
            let selected = self.choice == Choice::Freeform && i == self.selected;
            root = root.child(
                div()
                    .absolute()
                    .left(offset(0))
                    .top(offset(1))
                    .size(px(HANDLE))
                    .rounded(px(RADIUS_LG))
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .bg(if selected { p.accent_soft } else { p.canvas })
                    .hover(move |s| s.bg(p.surface_hover))
                    .child(marker(turn, edge, 64.0, 0.0, &p))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |view, _: &MouseDownEvent, _, cx| {
                            if let Some(guide) = &mut view.guide {
                                guide.choose(Choice::Freeform);
                                guide.selected = i;
                                guide.dragging = true;
                                cx.notify();
                            }
                        }),
                    ),
            );
        }
        root.into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::{SIDES, TICKS, orientation, problem};

    #[test]
    fn presets_keep_distinct_edges_in_each_row_and_reject_overlap() {
        let size = [1920.0, 1080.0];
        for (ticks, sides) in [(TICKS, [2, 2, 2, 0, 0, 0]), (SIDES, [2, 2, 2, 1, 3, 3])] {
            assert_eq!(problem(&ticks, size), None);
            for (i, tick) in ticks.into_iter().enumerate() {
                let (turn, edge) = orientation(tick, size, i);
                assert_eq!((turn + edge - 1) % 4, sides[i]);
                for (j, other) in ticks[..i].iter().enumerate() {
                    if sides[i] == sides[j] {
                        assert_ne!(edge, orientation(*other, size, j).1);
                    }
                }
            }
        }
        let mut bad = SIDES;
        bad[4] = bad[5];
        assert!(problem(&bad, size).is_some());
    }
}
