//! The checkbox. The library handles clicks, keys and screen readers, and this draws it.

use gpui::base::Checkbox as Behavior;
use gpui::{
    App, CursorStyle, ElementId, InteractiveElement as _, IntoElement, MouseButton,
    ParentElement as _, RenderOnce, SharedString, Styled as _, Window, div, px,
};

use super::wizard::{Icon, icon};
use crate::theme::{Palette, RADIUS_SM};

/// The width and height of the box, and the height of the label's first line beside it.
const SIZE: f32 = 20.0;

/// Between the box and its label.
const GAP: f32 = 10.0;

/// Where the label starts, to line up more text under it.
pub(crate) const LABEL_INDENT: f32 = SIZE + GAP;

/// From the box to the outside of the focus ring: 2 px of space and the 2 px ring.
const RING: f32 = 4.0;

type OnClick = Box<dyn Fn(&bool, &mut Window, &mut App)>;

/// A checkbox with its label right beside it, in the text size around it. Selecting the label
/// ticks it too.
#[derive(IntoElement)]
pub(crate) struct Checkbox {
    id: ElementId,
    label: SharedString,
    checked: bool,
    palette: Palette,
    box_only: bool,
    disabled: bool,
    on_click: Option<OnClick>,
}

pub(crate) fn checkbox(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    checked: bool,
    p: &Palette,
) -> Checkbox {
    Checkbox {
        id: id.into(),
        label: label.into(),
        checked,
        palette: *p,
        box_only: false,
        disabled: false,
        on_click: None,
    }
}

impl Checkbox {
    /// Shows only the box, where the row around it says what it ticks. The label is what a screen
    /// reader says.
    pub(crate) const fn box_only(mut self) -> Self {
        self.box_only = true;
        self
    }

    pub(crate) const fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    /// What a click does. It gets whether the box should be ticked now.
    pub(crate) fn on_click(
        mut self,
        handler: impl Fn(&bool, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_click = Some(Box::new(handler));
        self
    }
}

impl RenderOnce for Checkbox {
    fn render(self, _: &mut Window, _: &mut App) -> impl IntoElement {
        let p = self.palette;
        let group = SharedString::from("checkbox");
        let mut mark = div()
            .size(px(SIZE))
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(RADIUS_SM))
            .border_2();
        mark = if self.checked {
            mark.bg(p.accent).border_color(p.accent).child(icon(
                Icon::Tick,
                1.5 * SIZE,
                p.on_accent,
            ))
        } else {
            mark.border_color(p.fg_muted)
        };
        if !self.disabled {
            mark = mark.group_hover(group.clone(), move |mark| {
                mark.border_color(if self.checked {
                    p.accent_strong
                } else {
                    p.accent_ink
                })
            });
        }
        let mut el = Behavior::new(self.id)
            .checked(self.checked)
            .disabled(self.disabled)
            .accessibility_label(self.label.clone())
            .group(group)
            .flex()
            .items_start()
            .gap(px(GAP))
            // The place of the focus ring. It takes no room from what is around the checkbox.
            .m(px(-RING))
            .p(px(RING / 2.0))
            .border_2()
            .border_color(gpui::transparent_black())
            .rounded(px(RADIUS_SM + RING))
            .line_height(px(SIZE))
            .text_color(p.fg_strong)
            // A click leaves the keyboard focus where it is.
            .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
            .child(mark);
        el = if self.box_only {
            el.flex_none()
        } else {
            el.min_w_0()
                .max_w_full()
                .child(div().min_w_0().child(self.label))
        };
        if self.disabled {
            return el.opacity(0.5).cursor(CursorStyle::OperationNotAllowed);
        }
        el = el
            .cursor_pointer()
            .focus_visible(move |style| style.border_color(p.accent_ink));
        match self.on_click {
            Some(handler) => el.on_change(move |state, _, window, cx| {
                handler(&(state == gpui::base::CheckboxState::Checked), window, cx);
            }),
            None => el,
        }
    }
}

#[cfg(test)]
mod tests {
    use gpui::test::TestWindowExt as _;
    use gpui::{AppContext as _, Context, Render, TestAppContext, point};

    use super::*;
    use crate::theme::PALETTE;

    #[derive(Default)]
    struct Form {
        ticked: bool,
        disabled: bool,
    }

    impl Render for Form {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            div().flex().child(
                checkbox("box", "Use this screen", self.ticked, &PALETTE)
                    .disabled(self.disabled)
                    .on_click(cx.listener(|form, ticked: &bool, _, cx| {
                        form.ticked = *ticked;
                        cx.notify();
                    })),
            )
        }
    }

    #[gpui::test]
    fn the_box_and_its_label_tick_it_unless_it_is_disabled(cx: &mut TestAppContext) {
        crate::test_app::start(cx);
        let window = cx.add_window(|_, _| Form::default());
        let click = |x: f32, cx: &mut TestAppContext| {
            cx.update_window(window.into(), |_, window, cx| {
                window.render_frame(cx);
                window.click_at("box", point(px(RING + x), px(RING + SIZE / 2.0)), cx);
            })
            .expect("test window open");
            cx.run_until_parked();
            window
                .update(cx, |form, _, _| form.ticked)
                .expect("test window open")
        };
        assert!(click(SIZE / 2.0, cx), "the box");
        assert!(!click(LABEL_INDENT + 5.0, cx), "the label");
        window
            .update(cx, |form, _, cx| {
                form.disabled = true;
                cx.notify();
            })
            .expect("test window open");
        assert!(!click(SIZE / 2.0, cx), "disabled");
    }
}
