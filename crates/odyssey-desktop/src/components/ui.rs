//! Small shared GPUI building blocks: `card`, `button`, `badge`, `alert`, `progress`.

use gpui::{
    AnyElement, App, BoxShadow, ClickEvent, CursorStyle, Div, ElementId, FontWeight,
    InteractiveElement as _, IntoElement, ParentElement as _, RenderOnce, SharedString,
    StatefulInteractiveElement as _, Styled as _, TestSupportExt as _, Window, div, px, relative,
};

use super::wizard::{Icon, icon};
use crate::theme::{Palette, RADIUS_LG};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ButtonKind {
    Primary,
    Secondary,
    Selected,
    Danger,
    Ghost,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AlertKind {
    Info,
    Success,
    Warning,
    Danger,
}

type ClickHandler = Box<dyn Fn(&ClickEvent, &mut Window, &mut App) + 'static>;

/// A pill button (`btn`). Build it with [`button`].
#[derive(IntoElement)]
pub(crate) struct Button {
    id: ElementId,
    label: SharedString,
    kind: ButtonKind,
    palette: Palette,
    disabled: bool,
    small: bool,
    align_start: bool,
    on_click: Option<ClickHandler>,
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
        small: false,
        align_start: false,
        on_click: None,
    }
}

impl Button {
    pub(crate) fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    /// The compact `btn-sm` size.
    pub(crate) fn small(mut self) -> Self {
        self.small = true;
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

impl RenderOnce for Button {
    fn render(self, _: &mut Window, _: &mut App) -> impl IntoElement {
        let p = self.palette;
        let (bg, fg, border, hover) = match self.kind {
            ButtonKind::Primary => (p.accent, p.on_accent, p.accent, p.accent_strong),
            ButtonKind::Secondary => (p.surface, p.fg, p.line_strong, p.surface_hover),
            ButtonKind::Selected => (p.accent_soft, p.accent_ink, p.accent_soft, p.surface_hover),
            ButtonKind::Danger => (p.danger, p.on_danger, p.danger, p.danger),
            ButtonKind::Ghost => (p.surface, p.fg_muted, p.surface, p.surface_hover),
        };
        let mut el = div()
            .id(self.id)
            .test_support()
            .role(gpui::Role::Button)
            .aria_label(self.label.clone())
            .flex()
            .items_center()
            .justify_center()
            .flex_shrink_0()
            .rounded_full()
            .border_1()
            .border_color(border)
            .bg(bg)
            .text_color(fg)
            .font_weight(FontWeight::SEMIBOLD)
            .child(div().min_w_0().text_center().child(self.label));
        el = if self.small {
            el.px_3().py_1().text_xs()
        } else {
            el.px_5().py_2p5().text_sm()
        };
        if self.align_start {
            el = el.justify_start();
        }
        if self.kind == ButtonKind::Ghost {
            el = el.border_0();
        }
        if self.disabled {
            return el.opacity(0.5).cursor(CursorStyle::OperationNotAllowed);
        }
        el = el
            .cursor_pointer()
            .tab_index(0)
            .focus_visible(move |style| {
                style.shadow(vec![
                    BoxShadow::new(px(0.), px(0.), p.surface.into()).spread_radius(px(2.)),
                    BoxShadow::new(px(0.), px(0.), p.accent_ink.into()).spread_radius(px(4.)),
                ])
            })
            .hover(move |s| s.bg(hover))
            .active(|s| s.opacity(0.8));
        match self.on_click {
            Some(handler) => el.on_click(move |event, window, cx| handler(event, window, cx)),
            None => el,
        }
    }
}

/// `card`: rounded-xl border bg-surface p-5.
pub(crate) fn card(p: &Palette) -> Div {
    div()
        .flex()
        .flex_col()
        .rounded(px(RADIUS_LG))
        .border_1()
        .border_color(p.line)
        .bg(p.surface)
        .p_5()
}

/// `card-title`.
pub(crate) fn card_title(p: &Palette, text: impl Into<SharedString>) -> Div {
    div()
        .text_lg()
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(p.fg_strong)
        .child(text.into())
}

/// `badge badge-info`: a short fact about the thing beside it.
pub(crate) fn badge(p: &Palette, text: impl Into<SharedString>) -> Div {
    tinted_badge(p.info_soft, p.info_ink, text)
}

/// `badge badge-warning`: marks something with a catch, such as an experimental feature.
pub(crate) fn warning_badge(p: &Palette, text: impl Into<SharedString>) -> Div {
    tinted_badge(p.warning_soft, p.warning_ink, text)
}

fn tinted_badge(bg: gpui::Rgba, ink: gpui::Rgba, text: impl Into<SharedString>) -> Div {
    div()
        .flex_shrink_0()
        .rounded_full()
        .px_2()
        .bg(bg)
        .text_xs()
        .font_weight(FontWeight::MEDIUM)
        .text_color(ink)
        .child(text.into())
}

/// The mark and warning for a feature that can change tracking in ways that are still being
/// tested. It uses the warning colors, like the Experimental label in Vision Tool.
pub(crate) fn experimental(p: &Palette, warning: impl Into<SharedString>) -> Div {
    div()
        .flex()
        .flex_col()
        .gap_1()
        .child(div().flex().child(warning_badge(p, "Experimental")))
        .child(
            div()
                .text_xs()
                .text_color(p.warning_ink)
                .child(warning.into()),
        )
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
    div()
        .flex()
        .items_start()
        .gap_2()
        .text_sm()
        .text_color(p.fg)
        .child(icon(glyph, 20.0, ink))
        .child(div().flex_1().min_w_0().child(content))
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

/// Standard single-column sidebar page.
pub(crate) fn page(
    p: &Palette,
    title: impl Into<SharedString>,
    description: Option<SharedString>,
    children: impl IntoIterator<Item = AnyElement>,
) -> Div {
    page_with_width(p, title, description, children, 672.0)
}

pub(crate) fn page_with_width(
    p: &Palette,
    title: impl Into<SharedString>,
    description: Option<SharedString>,
    children: impl IntoIterator<Item = AnyElement>,
    max_width: f32,
) -> Div {
    let mut header = div().flex().flex_col().gap_1().child(
        div()
            .text_2xl()
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(p.fg_strong)
            .child(title.into()),
    );
    if let Some(description) = description {
        header = header.child(div().text_sm().text_color(p.fg_muted).child(description));
    }
    div()
        .w_full()
        .min_h_full()
        .bg(p.canvas)
        .px_6()
        .py_8()
        .child(
            div()
                .mx_auto()
                .w_full()
                .max_w(px(max_width))
                .flex()
                .flex_col()
                .gap_4()
                .child(header)
                .children(children),
        )
}
