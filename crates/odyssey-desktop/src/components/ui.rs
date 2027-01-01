//! Small shared GPUI building blocks: tiles, buttons, setting rows, badges and messages.

use gpui::component::tooltip::Tooltip;
use gpui::{
    AnyElement, App, BoxShadow, ClickEvent, CursorStyle, Div, ElementId, FontWeight,
    InteractiveElement as _, IntoElement, ParentElement as _, RenderOnce, Rgba, SharedString,
    StatefulInteractiveElement as _, StyleRefinement, Styled as _, TestSupportExt as _, Window,
    div, px, relative,
};

use super::scroll::key_stop;
use super::wizard::{Icon, icon};
use crate::theme::{Palette, RADIUS, RADIUS_LG, RADIUS_SM};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ButtonKind {
    /// The one thing to do next. At most one in a view.
    Primary,
    Secondary,
    /// The chosen option in [`choices`].
    Selected,
    Danger,
    /// An option that isn't chosen, or an action beside something more important.
    Ghost,
}

impl ButtonKind {
    /// One of [`choices`].
    pub(crate) const fn choice(chosen: bool) -> Self {
        if chosen { Self::Selected } else { Self::Ghost }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AlertKind {
    Info,
    Success,
    Warning,
    Danger,
}

type ClickHandler = Box<dyn Fn(&ClickEvent, &mut Window, &mut App) + 'static>;

/// Build it with [`button`].
#[derive(IntoElement)]
pub(crate) struct Button {
    id: ElementId,
    label: SharedString,
    kind: ButtonKind,
    palette: Palette,
    disabled: bool,
    size: ButtonSize,
    icon: Option<Icon>,
    icon_only: bool,
    align_start: bool,
    on_click: Option<ClickHandler>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ButtonSize {
    Small,
    Normal,
    Large,
}

pub(crate) fn button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    kind: ButtonKind,
    palette: &Palette,
) -> Button {
    Button {
        id: id.into(),
        label: label.into(),
        kind,
        palette: *palette,
        disabled: false,
        size: ButtonSize::Normal,
        icon: None,
        icon_only: false,
        align_start: false,
        on_click: None,
    }
}

impl Button {
    pub(crate) fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    /// For dense lists and tables.
    pub(crate) fn small(mut self) -> Self {
        self.size = ButtonSize::Small;
        self
    }

    /// For the next step of a page.
    pub(crate) fn large(mut self) -> Self {
        self.size = ButtonSize::Large;
        self
    }

    /// Puts an icon before the label.
    pub(crate) fn icon(mut self, icon: Icon) -> Self {
        self.icon = Some(icon);
        self
    }

    /// Shows only the icon. The label is what a screen reader says, and what shows on hover.
    pub(crate) fn icon_only(mut self, icon: Icon) -> Self {
        self.icon = Some(icon);
        self.icon_only = true;
        self
    }

    /// Puts the label at the left, for buttons listed one under the other.
    pub(crate) fn align_start(mut self) -> Self {
        self.align_start = true;
        self
    }

    pub(crate) fn on_click(
        mut self,
        handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_click = Some(Box::new(handler));
        self
    }
}

/// How far [`focus_ring`] reaches past the element, in pixels. A list that scrolls needs this much
/// padding, because the scroll area cuts off what is outside it. The same negative margin on its
/// frame keeps the rows in line with what is around the list.
pub(crate) const RING: f32 = 4.0;

/// The ring around what has the keyboard focus. `behind` is the color it lies on, which shows in the
/// gap.
///
/// The ring is drawn behind the element, so one without a background needs one while it has the
/// focus.
pub(crate) fn focus_ring(style: StyleRefinement, behind: Rgba, p: &Palette) -> StyleRefinement {
    let ring = |color: Rgba, spread| {
        BoxShadow::new(px(0.), px(0.), color.into()).spread_radius(px(spread))
    };
    // The first is the lowest.
    style.shadow(vec![ring(p.accent_ink, RING), ring(behind, RING / 2.0)])
}

impl RenderOnce for Button {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let p = self.palette;
        let clear = gpui::transparent_black().into();
        let id = self.id.clone();
        let (bg, fg, hover) = match self.kind {
            ButtonKind::Primary => (p.accent, p.on_accent, p.accent_strong),
            ButtonKind::Secondary => (p.control, p.fg_strong, p.control_hover),
            ButtonKind::Selected => (p.control, p.fg_strong, p.control),
            ButtonKind::Danger => (p.danger, p.on_danger, p.danger),
            ButtonKind::Ghost => (clear, p.fg_muted, p.surface_hover),
        };
        let (height, pad, radius, glyph) = match self.size {
            ButtonSize::Small => (32.0, 12.0, RADIUS_SM, 16.0),
            ButtonSize::Normal => (40.0, 18.0, RADIUS, 18.0),
            ButtonSize::Large => (52.0, 28.0, RADIUS, 20.0),
        };
        let mut el = div()
            .id(self.id)
            .test_support()
            .role(gpui::Role::Button)
            .aria_label(self.label.clone())
            .flex()
            .items_center()
            .justify_center()
            .gap_2()
            .flex_shrink_0()
            .max_w_full()
            // A label that wraps makes the button taller.
            .min_h(px(height))
            .rounded(px(radius))
            .bg(bg)
            .text_color(fg)
            .font_weight(FontWeight::SEMIBOLD)
            .children(self.icon.map(|name| icon(name, glyph, fg)));
        el = if self.size == ButtonSize::Large {
            el.text_base()
        } else {
            el.text_sm()
        };
        el = if self.icon_only {
            let label = self.label;
            el.w(px(height))
                .tooltip(move |window, cx| Tooltip::new(label.clone()).build(window, cx))
        } else {
            el.px(px(pad))
                .py_1()
                .child(div().min_w_0().text_center().child(self.label))
        };
        if self.align_start {
            el = el.justify_start();
        }
        if self.disabled {
            return el.opacity(0.5).cursor(CursorStyle::OperationNotAllowed);
        }
        el = key_stop(el, &id, window, cx)
            .cursor_pointer()
            .focus_visible(move |style| {
                let style = if self.kind == ButtonKind::Ghost {
                    style.bg(hover)
                } else {
                    style
                };
                focus_ring(style, p.surface, &p)
            })
            .hover(move |s| s.bg(hover))
            .active(|s| s.opacity(0.8));
        match self.on_click {
            Some(handler) => el.on_click(move |event, window, cx| handler(event, window, cx)),
            None => el,
        }
    }
}

/// The outside of a piece with text. The text wraps in the space there is, and doesn't stick out.
///
/// GPUI takes the full length of a text as its smallest width. Whatever is between this and the
/// text needs `min_w_0` too.
pub(crate) fn fitting() -> Div {
    div().min_w_0().max_w_full()
}

/// A tile: one thing and what belongs to it.
pub(crate) fn card(p: &Palette) -> Div {
    div()
        .flex()
        .flex_col()
        .rounded(px(RADIUS_LG))
        .bg(p.surface)
        .p_5()
}

/// The title of a [`card`].
pub(crate) fn card_title(p: &Palette, text: impl Into<SharedString>) -> Div {
    fitting()
        .text_lg()
        .line_height(relative(1.25))
        .font_weight(FontWeight::BOLD)
        .text_color(p.fg_strong)
        .child(text.into())
}

/// Options of which one is chosen, side by side. The chosen button is [`ButtonKind::Selected`]
/// and the others are [`ButtonKind::Ghost`].
pub(crate) fn choices(p: &Palette, buttons: impl IntoIterator<Item = Button>) -> Div {
    div().flex().child(
        div()
            .flex()
            .flex_wrap()
            .min_w_0()
            .gap_0p5()
            .p(px(3.0))
            .rounded(px(RADIUS))
            .bg(p.canvas)
            .children(buttons.into_iter().map(Button::small)),
    )
}

/// Setting rows, with a thin line between them.
pub(crate) fn rows(p: &Palette, rows: impl IntoIterator<Item = AnyElement>) -> Div {
    let line = p.line;
    div()
        .flex()
        .flex_col()
        .overflow_hidden()
        .rounded(px(RADIUS_LG))
        .bg(p.surface)
        .children(rows.into_iter().enumerate().map(move |(index, row)| {
            let row = div().child(row);
            if index == 0 {
                row
            } else {
                row.border_t_1().border_color(line)
            }
        }))
}

/// One setting: what it is at the left, and its control at the right.
pub(crate) fn row(
    p: &Palette,
    label: impl Into<SharedString>,
    note: Option<SharedString>,
    control: impl IntoElement,
) -> Div {
    fitting()
        .flex()
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap_x_4()
        .gap_y_2()
        .min_h(px(60.0))
        .px_5()
        .py_2p5()
        .child(
            div()
                .flex_1()
                .min_w(px(160.0))
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(p.fg_strong)
                        .child(label.into()),
                )
                .children(note.map(|note| div().text_sm().text_color(p.fg_muted).child(note))),
        )
        .child(control)
}

/// A [`row`] with more under it, such as what a change did.
pub(crate) fn row_with(row: Div, more: Vec<AnyElement>) -> Div {
    let more = (!more.is_empty()).then(|| {
        div()
            .px_5()
            .pb_4()
            .flex()
            .flex_col()
            .gap_3()
            .text_sm()
            .children(more)
    });
    div().child(row).children(more)
}

/// A state in words, with its icon.
pub(crate) fn status(glyph: Icon, ink: Rgba, text: impl Into<SharedString>, p: &Palette) -> Div {
    fitting()
        .flex()
        .items_center()
        .gap_1p5()
        .text_sm()
        .text_color(p.fg_muted)
        .child(icon(glyph, 18.0, ink))
        .child(div().min_w_0().child(text.into()))
}

/// What is known about a device, one line each.
pub(crate) fn facts(p: &Palette, facts: Vec<(&'static str, AnyElement)>) -> Div {
    fitting()
        .flex()
        .flex_col()
        .gap_2()
        .text_sm()
        .children(facts.into_iter().map(|(label, value)| {
            div()
                .flex()
                .justify_between()
                .gap_4()
                .child(div().flex_none().text_color(p.fg_muted).child(label))
                .child(div().min_w_0().text_right().text_color(p.fg).child(value))
        }))
}

/// A battery at or below this many percent needs charging soon.
pub(crate) const LOW_BATTERY: u8 = 15;

/// How full a battery is, as a drawing and in percent.
pub(crate) fn battery(percent: u8, charging: bool, p: &Palette) -> Div {
    let percent = percent.min(100);
    let ink = if charging || percent > LOW_BATTERY {
        p.success_ink
    } else {
        p.warning_ink
    };
    let drawing = div()
        .flex()
        .items_center()
        .child(
            div()
                .w(px(20.0))
                .h(px(11.0))
                .p(px(1.0))
                .rounded(px(3.0))
                .border_1()
                .border_color(p.fg_muted)
                .child(
                    div()
                        .h_full()
                        .w(relative(f32::from(percent) / 100.0))
                        .rounded(px(1.0))
                        .bg(ink),
                ),
        )
        .child(
            div()
                .w(px(2.0))
                .h(px(5.0))
                .rounded_r(px(1.0))
                .bg(p.fg_muted),
        );
    fitting()
        .flex()
        .items_center()
        .gap_1p5()
        .text_sm()
        .text_color(p.fg_muted)
        .child(drawing)
        .child(div().min_w_0().child(if charging {
            format!("{percent}%, charging")
        } else {
            format!("{percent}%")
        }))
}

/// `badge badge-info`: a short fact about the thing beside it.
pub(crate) fn badge(p: &Palette, text: impl Into<SharedString>) -> Div {
    tinted_badge(p.control_hover, p.fg_strong, text)
}

fn tinted_badge(bg: Rgba, ink: Rgba, text: impl Into<SharedString>) -> Div {
    fitting()
        .flex_shrink_0()
        .rounded_full()
        .px_2()
        .bg(bg)
        .text_xs()
        .font_weight(FontWeight::MEDIUM)
        .text_color(ink)
        .child(text.into())
}

/// A message: an icon in the status colour beside the text. It has no box, because a bordered,
/// tinted box looks like a choice to select.
pub(crate) fn alert(kind: AlertKind, p: &Palette, content: impl IntoElement) -> impl IntoElement {
    let (glyph, ink) = match kind {
        AlertKind::Info => (Icon::Info, p.info_ink),
        AlertKind::Success => (Icon::Check, p.success_ink),
        AlertKind::Warning => (Icon::Warning, p.warning_ink),
        AlertKind::Danger => (Icon::Cross, p.danger_ink),
    };
    fitting()
        .flex()
        .items_start()
        .gap_2()
        .text_sm()
        .text_color(p.fg)
        .child(icon(glyph, 20.0, ink))
        .child(div().flex_1().min_w_0().child(content))
}

/// `shown` in the space of the largest of `possible`, so that what is below stays where it is
/// when a live message changes. All of them lie in one cell of a grid, and only `shown` is painted.
pub(crate) fn steady(
    shown: impl IntoElement,
    possible: impl IntoIterator<Item = impl IntoElement>,
) -> Div {
    let cell = || div().col_start(1).row_start(1);
    div()
        .grid()
        .grid_cols(1)
        .child(cell().child(shown))
        .children(
            possible
                .into_iter()
                .map(|other| cell().invisible().child(other)),
        )
}

/// A horizontal progress bar filled to `percent` (clamped to 100).
pub(crate) fn progress_bar(p: &Palette, percent: usize) -> impl IntoElement {
    div()
        .h(px(8.0))
        .w_full()
        .overflow_hidden()
        .rounded_full()
        .bg(p.line)
        .child(
            div()
                .h_full()
                .rounded_full()
                .bg(p.accent)
                .w(relative(percent.min(100) as f32 / 100.0)),
        )
}

/// A page of the menu: its title, and what is on it.
pub(crate) fn page(
    p: &Palette,
    title: impl Into<SharedString>,
    description: Option<SharedString>,
    children: impl IntoIterator<Item = AnyElement>,
) -> Div {
    page_with(p, title, description, None, children)
}

/// A [`page`] with its main action beside the title.
pub(crate) fn page_with(
    p: &Palette,
    title: impl Into<SharedString>,
    description: Option<SharedString>,
    action: Option<AnyElement>,
    children: impl IntoIterator<Item = AnyElement>,
) -> Div {
    let header = div()
        .flex()
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap_4()
        .min_h(px(40.0))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .child(page_title(p, title))
                .children(
                    description.map(|text| div().text_sm().text_color(p.fg_muted).child(text)),
                ),
        )
        .children(action);
    page_body(p, header, children)
}

/// A page under its own kind of header.
pub(crate) fn page_body(
    p: &Palette,
    header: impl IntoElement,
    children: impl IntoIterator<Item = AnyElement>,
) -> Div {
    div()
        .w_full()
        .min_h_full()
        .bg(p.canvas)
        .px_7()
        .py_6()
        .child(
            div()
                .w_full()
                // Wider rows are hard to follow with the eyes.
                .max_w(px(1280.0))
                .flex()
                .flex_col()
                .gap_5()
                .child(header)
                .children(children),
        )
}

/// The title of a page.
pub(crate) fn page_title(p: &Palette, text: impl Into<SharedString>) -> Div {
    fitting()
        .text_size(px(26.0))
        .line_height(relative(1.2))
        .font_weight(FontWeight::BOLD)
        .text_color(p.fg_strong)
        .child(text.into())
}

#[cfg(test)]
mod tests {
    use gpui::test::TestWindowExt as _;
    use gpui::{AppContext as _, Context, Render, TestAppContext};

    use super::*;
    use crate::components::checkbox::checkbox;
    use crate::components::wizard::{Tone, status_banner};
    use crate::test_app::{inside, text_lines};
    use crate::theme::PALETTE;

    const TEXT: &str = "Calibrated with a different shape";

    /// Every piece with text.
    fn pieces() -> Vec<(&'static str, AnyElement)> {
        let p = &PALETTE;
        let ink = p.fg;
        let kind = ButtonKind::Secondary;
        let left = div().text_left().child(TEXT).into_any_element();
        vec![
            ("card_title", card_title(p, TEXT).into_any_element()),
            ("page_title", page_title(p, TEXT).into_any_element()),
            (
                "status",
                status(Icon::Info, ink, TEXT, p).into_any_element(),
            ),
            ("battery", battery(100, true, p).into_any_element()),
            ("badge", badge(p, TEXT).into_any_element()),
            ("alert", alert(AlertKind::Info, p, TEXT).into_any_element()),
            (
                "status_banner",
                status_banner(p, Tone::Good, Icon::Check, TEXT, TEXT).into_any_element(),
            ),
            ("button", button("b", TEXT, kind, p).into_any_element()),
            (
                "button with an icon",
                button("i", TEXT, kind, p)
                    .icon(Icon::Info)
                    .into_any_element(),
            ),
            ("checkbox", checkbox("c", TEXT, true, p).into_any_element()),
            (
                "row",
                row(p, TEXT, Some(TEXT.into()), div()).into_any_element(),
            ),
            ("facts", facts(p, vec![("Name", left)]).into_any_element()),
        ]
    }

    #[derive(Clone, Copy, Debug)]
    enum Around {
        Row,
        WrappingRow,
        Column,
    }

    const WIDTH: f32 = 200.0;

    struct Narrow {
        around: Around,
        piece: usize,
    }

    impl Render for Narrow {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let (_, piece) = pieces().swap_remove(self.piece);
            let space = div()
                .id("space")
                .test_support()
                .flex()
                .w(px(WIDTH))
                .underline();
            let space = match self.around {
                Around::Row => space,
                Around::WrappingRow => space.flex_wrap(),
                Around::Column => space.flex_col().items_start(),
            };
            div().flex().items_start().child(space.child(piece))
        }
    }

    #[gpui::test]
    fn the_text_of_every_piece_stays_in_a_narrow_space(cx: &mut TestAppContext) {
        crate::test_app::start(cx);
        let window = cx.add_window(|_, _| Narrow {
            around: Around::Row,
            piece: 0,
        });
        let mut out = Vec::new();
        for around in [Around::Row, Around::WrappingRow, Around::Column] {
            for (piece, (name, _)) in pieces().into_iter().enumerate() {
                window
                    .update(cx, |narrow, _, _| *narrow = Narrow { around, piece })
                    .expect("test window open");
                let (space, lines) = cx
                    .update_window(window.into(), |_, window, cx| {
                        window.render_frame(cx);
                        (window.find("space").bounds(), text_lines(window))
                    })
                    .expect("test window open");
                assert!(!lines.is_empty(), "{name} has text");
                if lines.iter().any(|line| !inside(*line, space)) {
                    out.push(format!("{name} in {around:?}: {lines:?}"));
                }
            }
        }
        assert!(out.is_empty(), "text sticks out:\n{}", out.join("\n"));
    }
}
