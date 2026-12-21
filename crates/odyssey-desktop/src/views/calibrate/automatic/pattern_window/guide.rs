//! The marker placement guide in the pattern window: where the six markers go around the
//! picture, from a preset or dragged freely, and which numbered edge of each faces the picture.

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

use super::marker_art::{HEIGHT_RATIO, led_offset, marker};
use super::mode::PatternEvent;
use super::screen::PatternView;
use crate::components::ui::{ButtonKind, button};
use crate::components::wizard::with_alpha;
use crate::theme::{MOTION_MOVEMENT, Palette, RADIUS_LG};

type Layout = [[f64; 2]; 6];

pub(crate) struct Placement {
    pub(crate) ticks: Layout,
    offsets: Layout,
}

impl Placement {
    pub(crate) fn anchors(&self, size_m: [f64; 2]) -> [Point2<f64>; 6] {
        std::array::from_fn(|i| {
            Point2::from(
                [0, 1].map(|axis| self.ticks[i][axis] * size_m[axis] + self.offsets[i][axis]),
            )
        })
    }
}

const SIDES: Layout = [
    TICKS[0],
    TICKS[1],
    TICKS[2],
    [0.0, 0.5],
    [1.0, 0.28],
    [1.0, 0.72],
];
const HANDLE: f32 = 76.0;
const EDGES: [u8; 6] = [1, 2, 3, 4, 1, 2];

#[derive(Clone, Copy, PartialEq)]
enum Choice {
    Standard,
    Sides,
    Freeform,
}

pub(super) struct Guide {
    choice: Choice,
    ticks: Layout,
    /// The numbered edge of each marker that sits against the picture.
    edges: [u8; 6],
    from: Layout,
    changed: Instant,
    selected: usize,
    dragging: bool,
}

fn viewport(window: &Window) -> [f32; 2] {
    let size = window.viewport_size();
    [size.width.into(), size.height.into()]
}

fn problem(ticks: &Layout, edges: [u8; 6], size: [f32; 2]) -> Option<&'static str> {
    let [w, h] = size;
    let points = ticks.map(|[u, v]| Point2::new(u * f64::from(w), v * f64::from(h)));
    for (i, a) in points.iter().enumerate() {
        if points[..i]
            .iter()
            .any(|b| (a - b).norm_squared() < f64::from(HANDLE).powi(2))
        {
            return Some("Move the markers farther apart.");
        }
    }
    for i in 0..6 {
        if (0..i).any(|j| edges[i] == edges[j] && side(ticks[i], size) == side(ticks[j], size)) {
            return Some(
                "Turn the markers so no two along one edge have the same number against it.",
            );
        }
    }
    tracker_order(&points)
        .err()
        .map(|_| "Line up three markers across the top. Keep the others below them.")
}

/// The screen side nearest `tick`: 0 top, 1 right, 2 bottom, 3 left.
fn side([u, v]: [f64; 2], [w, h]: [f32; 2]) -> u8 {
    let distances = [
        v * f64::from(h),
        (1.0 - u) * f64::from(w),
        (1.0 - v) * f64::from(h),
        u * f64::from(w),
    ];
    (0..4)
        .min_by(|&a, &b| distances[a].total_cmp(&distances[b]))
        .unwrap_or(0) as u8
}

// The front reads clockwise from edge 1, so this turn puts `edge` toward the picture.
fn turn_for(tick: [f64; 2], size: [f32; 2], edge: u8) -> u8 {
    (side(tick, size) + 7 - edge) % 4
}

/// The edge of each marker to put against the picture, so no two on one side show the same
/// number. Falls back to the standard edges when that still leaves a problem.
fn turns_for(ticks: &Layout, size: [f32; 2]) -> [u8; 6] {
    let mut edges = [0_u8; 6];
    for i in 0..6 {
        let here = side(ticks[i], size);
        edges[i] = (1..=4)
            .find(|e| (0..i).all(|j| edges[j] != *e || side(ticks[j], size) != here))
            .unwrap_or(EDGES[i]);
    }
    if problem(ticks, edges, size).is_some() {
        return EDGES;
    }
    edges
}

impl Guide {
    pub(super) fn placed(mut ticks: Layout, size_m: [f64; 2], window: &Window) -> Self {
        let size = viewport(window);
        let edges = turns_for(&ticks, size);
        for (tick, edge) in ticks.iter_mut().zip(edges) {
            let offset = led_offset(turn_for(*tick, size, edge), *tick, 0.0);
            for axis in 0..2 {
                if tick[axis] > 0.0 && tick[axis] < 1.0 {
                    tick[axis] = (tick[axis] - offset[axis] / size_m[axis]).clamp(0.0, 1.0);
                }
            }
        }
        Self {
            choice: Choice::Freeform,
            ticks,
            edges,
            from: ticks,
            ..Self::new()
        }
    }

    pub(super) fn new() -> Self {
        Self {
            choice: Choice::Standard,
            ticks: TICKS,
            edges: EDGES,
            from: TICKS,
            changed: Instant::now(),
            selected: 0,
            dragging: false,
        }
    }

    pub(super) fn positions(&self, window: &Window, gap_m: f64) -> Option<Placement> {
        let size = viewport(window);
        if self.dragging || problem(&self.ticks, self.edges, size).is_some() {
            return None;
        }
        let offsets = std::array::from_fn(|i| {
            let tick = self.ticks[i];
            led_offset(turn_for(tick, size, self.edges[i]), tick, gap_m)
        });
        Some(Placement {
            ticks: self.ticks,
            offsets,
        })
    }

    fn choose(&mut self, choice: Choice) {
        self.from = self.ticks;
        self.changed = Instant::now();
        self.choice = choice;
        self.dragging = false;
        (self.ticks, self.edges) = match choice {
            Choice::Standard => (TICKS, EDGES),
            Choice::Sides => (SIDES, EDGES),
            Choice::Freeform => (self.ticks, self.edges),
        };
    }

    fn rotate(&mut self, index: usize) {
        if self.choice != Choice::Freeform {
            self.choose(Choice::Freeform);
        }
        self.selected = index;
        self.edges[index] = self.edges[index] % 4 + 1;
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
            "enter" => return !event.is_held && self.positions(window, 0.0).is_some(),
            "t" => self.choose(Choice::Standard),
            "s" => self.choose(Choice::Sides),
            "f" => self.choose(Choice::Freeform),
            "r" => self.rotate(self.selected),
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
        let error = problem(&self.ticks, self.edges, size);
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
                "Drag a guide to move it. Right-click it or press R to turn it. Space selects the next one."
            }
        };
        let edge = self.edges[self.selected];
        let turn = turn_for(self.ticks[self.selected], size, edge);
        let facing = (turn + edge - 1) % 4;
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
        if self.choice == Choice::Freeform {
            panel = panel.child(
                button(
                    "turn-marker",
                    "Turn selected marker",
                    ButtonKind::Secondary,
                    &p,
                )
                .on_click(cx.listener(|view, _, _, cx| {
                    if let Some(guide) = &mut view.guide {
                        guide.rotate(guide.selected);
                        cx.notify();
                    }
                })),
            );
        }
        if size[1] >= 650.0 && size[0] >= 690.0 {
            let example = |progress, picture: bool| {
                let (bw, bh) = (188.0, 184.0);
                let (w, h) = if turn.is_multiple_of(2) {
                    (116.0, 116.0 * HEIGHT_RATIO)
                } else {
                    (116.0 * HEIGHT_RATIO, 116.0)
                };
                let (left, top, width, height) = match facing {
                    0 => (0.0, 0.0, bw, (bh - h) / 2.0),
                    1 => (f32::midpoint(bw, w), 0.0, (bw - w) / 2.0, bh),
                    2 => (0.0, f32::midpoint(bh, h), bw, (bh - h) / 2.0),
                    _ => (0.0, 0.0, (bw - w) / 2.0, bh),
                };
                let edge_line = |s: gpui::Div| match facing {
                    0 => s.border_b_2(),
                    1 => s.border_l_2(),
                    2 => s.border_t_2(),
                    _ => s.border_r_2(),
                };
                div()
                    .relative()
                    .w(px(bw))
                    .h(px(bh))
                    .flex()
                    .items_center()
                    .justify_center()
                    .children(picture.then(|| {
                        edge_line(
                            div()
                                .absolute()
                                .left(px(left))
                                .top(px(top))
                                .w(px(width))
                                .h(px(height))
                                .bg(p.surface)
                                .border_color(p.accent),
                        )
                        .child(
                            div()
                                .absolute()
                                .right(px(6.0))
                                .bottom(px(4.0))
                                .text_xs()
                                .text_color(p.fg_muted)
                                .child("Picture"),
                        )
                    }))
                    .child(marker(turn, edge, 116.0, progress, &p))
            };
            panel = panel.child(
                div()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(example(1.0, false))
                    .child(
                        div()
                            .text_sm()
                            .text_color(p.fg_muted)
                            .child("Back  →  Front"),
                    )
                    .child(example(flip, true)),
            );
        }
        panel = panel.child(div().text_color(if error.is_some() { p.warning_ink } else { p.fg }).child(error.unwrap_or("Center each marker on its guide just outside the picture. Face the highlighted edge toward the picture.")))
            .child(button("start-aim", "Start aiming", ButtonKind::Primary, &p).disabled(error.is_some() || self.dragging).on_click(move |_, _, _| { let _ = events.send(PatternEvent::Capture); }))
            .child(div().text_xs().text_color(p.fg_muted).child("T / S / F  ·  Layout      R  ·  Turn      Enter  ·  Start      Esc  ·  Cancel"));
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
            .child(
                div()
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full()
                    .border_2()
                    .border_color(with_alpha(p.accent, 0.55)),
            )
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
            let edge = self.edges[i];
            let at = [0, 1].map(|axis| {
                let start = self.from[i][axis] as f32;
                start + (self.ticks[i][axis] as f32 - start) * travel
            });
            let turn = turn_for(at.map(f64::from), size, edge);
            let offset = |axis: usize| {
                px((at[axis] * size[axis] - HANDLE / 2.0).clamp(0.0, size[axis] - HANDLE))
            };
            let gap = |nearest: u8| match nearest {
                0 => at[1] * size[1],
                1 => (1.0 - at[0]) * size[0],
                2 => (1.0 - at[1]) * size[1],
                _ => at[0] * size[0],
            };
            let nearest = side(at.map(f64::from), size);
            let flush = (gap(nearest) < HANDLE / 2.0).then_some(nearest);
            let selected = self.choice == Choice::Freeform && i == self.selected;
            root = root.child(
                match flush {
                    Some(0) => div().items_start().justify_center(),
                    Some(1) => div().items_center().justify_end(),
                    Some(2) => div().items_end().justify_center(),
                    Some(_) => div().items_center().justify_start(),
                    None => div().items_center().justify_center(),
                }
                .absolute()
                .left(offset(0))
                .top(offset(1))
                .size(px(HANDLE))
                .rounded(px(RADIUS_LG))
                .flex()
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
                )
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(move |view, _: &MouseDownEvent, _, cx| {
                        if let Some(guide) = &mut view.guide {
                            guide.rotate(i);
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
    use super::{EDGES, SIDES, TICKS, problem, side, turn_for, turns_for};

    #[test]
    fn presets_face_the_picture_and_reject_overlap_or_repeated_edges() {
        let size = [1920.0, 1080.0];
        for ticks in [TICKS, SIDES] {
            assert_eq!(problem(&ticks, EDGES, size), None);
            for (tick, edge) in ticks.into_iter().zip(EDGES) {
                let facing = (turn_for(tick, size, edge) + edge - 1) % 4;
                assert_eq!(facing, (side(tick, size) + 2) % 4);
            }
        }
        let mut overlap = SIDES;
        overlap[4] = overlap[5];
        assert!(problem(&overlap, EDGES, size).is_some());
        let mut repeated = EDGES;
        repeated[1] = repeated[0];
        assert!(problem(&TICKS, repeated, size).is_some());
    }

    #[test]
    fn led_centers_follow_facing_edge_and_bezel_gap() {
        let size = [1920.0, 1080.0];
        for (tick, edge, expected_mm) in [
            ([0.5, 0.0], 1, [6.227, -23.5]),
            ([0.5, 0.0], 2, [7.0, -44.227]),
            ([0.5, 0.0], 3, [-6.227, -37.5]),
            ([0.5, 0.0], 4, [-7.0, -31.773]),
            ([0.0, 0.5], 1, [-23.5, -6.227]),
            ([1.0, 0.5], 1, [23.5, 6.227]),
            ([0.5, 1.0], 1, [-6.227, 23.5]),
        ] {
            let offset = super::led_offset(turn_for(tick, size, edge), tick, 0.010);
            for axis in 0..2 {
                assert!(
                    (offset[axis] * 1000.0 - expected_mm[axis]).abs() < 1e-6,
                    "{tick:?} {edge}: {offset:?}"
                );
            }
        }
    }

    #[test]
    fn saved_layouts_get_edges_that_pass_the_placement_check() {
        let size = [1920.0, 1080.0];
        for ticks in [TICKS, SIDES] {
            assert_eq!(problem(&ticks, turns_for(&ticks, size), size), None);
        }
    }
}
