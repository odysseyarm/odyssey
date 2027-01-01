//! Areas that scroll up and down, with a thin scrollbar over their right edge.

use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use gpui::component::scroll::{Scrollbar, ScrollbarMode};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    App, Bounds, Div, ElementId, Entity, InteractiveElement, IntoElement, ParentElement, Pixels,
    RenderOnce, ScrollHandle, StatefulInteractiveElement, Styled as _, Window, canvas, div, px,
};

use super::ui::RING;

/// How long the scrollbar shows when there is more below than fits.
const HINT: Duration = Duration::from_millis(1500);

/// Whether the scrollbar has shown that there is more to see.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Hint {
    /// Everything fits, so there is nothing to show yet.
    #[default]
    Waiting,
    Showing,
    Shown,
}

impl Hint {
    /// What follows once the area has been laid out, or `None` to stay as it is.
    fn after_layout(self, overflows: bool) -> Option<Self> {
        match (self, overflows) {
            (Self::Waiting, true) => Some(Self::Showing),
            (Self::Shown, false) => Some(Self::Waiting),
            _ => None,
        }
    }
}

/// Lets Tab stop at `element`, and scrolls the [`scroll_area`] around it to show it then.
pub(crate) fn key_stop<E: InteractiveElement + ParentElement>(
    element: E,
    id: &ElementId,
    window: &mut Window,
    cx: &mut App,
) -> E {
    let focus = window
        .use_keyed_state((id.clone(), "focus"), cx, |_, cx| {
            cx.focus_handle().tab_stop(true)
        })
        .read(cx)
        .clone();
    let shown = window.use_keyed_state((id.clone(), "shown"), cx, |_, _| false);
    // A click doesn't scroll, because what was clicked would move away from the pointer.
    let focused = focus.is_focused(window) && window.last_input_was_keyboard();
    let arrived = focused && !*shown.read(cx);
    shown.update(cx, |shown, _| *shown = focused);
    element.track_focus(&focus).children(arrived.then(|| {
        canvas(
            |bounds, window, _| window.request_autoscroll(bounds.dilate(px(RING))),
            |_, (), _, _| {},
        )
        .absolute()
        .inset_0()
    }))
}

/// [`key_stop`] for an element that is built without the window, such as a row of a list.
#[derive(IntoElement)]
pub(crate) struct KeyStop<E: InteractiveElement + ParentElement + IntoElement + 'static> {
    pub(crate) id: ElementId,
    pub(crate) element: E,
}

impl<E: InteractiveElement + ParentElement + IntoElement + 'static> RenderOnce for KeyStop<E> {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        key_stop(self.element, &self.id, window, cx)
    }
}

/// How far to move the content down so that `wanted` is in `view`. The top wins when it is taller.
fn distance(view: Bounds<Pixels>, wanted: Bounds<Pixels>) -> Pixels {
    let above = view.top() - wanted.top();
    let below = wanted.bottom() - view.bottom();
    if above > px(0.0) {
        above
    } else if below > px(0.0) {
        -below.min(-above)
    } else {
        px(0.0)
    }
}

/// Makes `area` scroll. `frame` takes the area's place in the layout and holds the scrollbar,
/// which stays put while `area` moves, so size `area` to fill it.
///
/// The scrollbar shows while scrolling and near the right edge, and for a moment whenever
/// the content becomes taller than the area.
///
/// The bar needs `frame` to be positioned relatively, so an area that floats over others goes inside
/// an absolute parent.
pub(crate) fn scroll_area<E>(id: impl Into<ElementId>, frame: Div, area: E) -> ScrollArea<E>
where
    E: StatefulInteractiveElement + IntoElement + 'static,
{
    ScrollArea {
        id: id.into(),
        frame,
        area,
        handle: None,
    }
}

#[derive(IntoElement)]
pub(crate) struct ScrollArea<E: StatefulInteractiveElement + IntoElement + 'static> {
    id: ElementId,
    frame: Div,
    area: E,
    handle: Option<ScrollHandle>,
}

impl<E: StatefulInteractiveElement + IntoElement + 'static> ScrollArea<E> {
    /// Scrolls with a handle the caller keeps, to move the area from code.
    pub(crate) fn track_scroll(mut self, handle: &ScrollHandle) -> Self {
        self.handle = Some(handle.clone());
        self
    }
}

impl<E: StatefulInteractiveElement + IntoElement + 'static> RenderOnce for ScrollArea<E> {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let Self {
            id,
            frame,
            area,
            handle,
        } = self;
        let handle = handle.unwrap_or_else(|| {
            window
                .use_keyed_state((id.clone(), "handle"), cx, |_, _| ScrollHandle::new())
                .read(cx)
                .clone()
        });
        let hint = window.use_keyed_state((id.clone(), "hint"), cx, |_, _| Hint::default());
        let showing = *hint.read(cx) == Hint::Showing;
        let laid_out = handle.clone();
        // What something outside the area wants to show is not for this area.
        let outside = Rc::new(Cell::new(None));
        let held = Rc::clone(&outside);
        frame
            .relative()
            .child(
                canvas(
                    move |_, window, _| held.set(window.take_autoscroll()),
                    |_, (), _, _| {},
                )
                .absolute(),
            )
            .child(area.overflow_y_scroll().track_scroll(&handle))
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .child(
                        Scrollbar::vertical(&handle)
                            .id((id, "scrollbar"))
                            .viewport_from_layout()
                            .when(showing, |bar| bar.mode(ScrollbarMode::Always)),
                    )
                    .child(
                        canvas(
                            move |_, window, cx| {
                                let overflows = laid_out.max_offset().y > px(0.0);
                                update_hint(&hint, overflows, window, cx);
                                let Some(mut wanted) = window.take_autoscroll() else {
                                    if let Some(other) = outside.take() {
                                        window.request_autoscroll(other);
                                    }
                                    return;
                                };
                                let distance = distance(laid_out.bounds(), wanted);
                                if overflows && distance != px(0.0) {
                                    let mut offset = laid_out.offset();
                                    offset.y += distance;
                                    laid_out.set_offset(offset);
                                    wanted.origin.y += distance;
                                    window.on_next_frame(|window, _| window.refresh());
                                }
                                // An area around this one may have to scroll too.
                                window.request_autoscroll(wanted);
                            },
                            |_, (), _, _| {},
                        )
                        .absolute(),
                    ),
            )
    }
}

fn update_hint(hint: &Entity<Hint>, overflows: bool, window: &Window, cx: &mut App) {
    let Some(next) = hint.read(cx).after_layout(overflows) else {
        return;
    };
    hint.update(cx, |hint, _| *hint = next);
    if next != Hint::Showing {
        return;
    }
    let hint = hint.downgrade();
    window
        .spawn(cx, async move |cx| {
            // The change above came while drawing, which can't ask for another frame.
            let _ = hint.update(cx, |_, cx| cx.notify());
            cx.background_executor().timer(HINT).await;
            let _ = hint.update(cx, |hint, cx| {
                *hint = Hint::Shown;
                cx.notify();
            });
        })
        .detach();
}

#[cfg(test)]
mod tests {
    use gpui::test::TestWindowExt as _;
    use gpui::{AppContext as _, Context, Render, TestAppContext, TestSupportExt as _};

    use super::*;
    use crate::components::ui::{ButtonKind, button};
    use crate::test_app::inside;
    use crate::theme::PALETTE;

    const ROWS: usize = 12;

    /// Buttons in an area with room for about three, and one above it.
    struct Page;

    impl Render for Page {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let row = |id: String| button(id.clone(), id, ButtonKind::Secondary, &PALETTE);
            div().w(px(300.0)).child(row("above".into())).child(
                div().id("area").test_support().child(scroll_area(
                    "rows",
                    div(),
                    div()
                        .id("content")
                        .p(px(RING))
                        .max_h(px(150.0))
                        .flex()
                        .flex_col()
                        .children((0..ROWS).map(|i| row(format!("row-{i}")))),
                )),
            )
        }
    }

    #[gpui::test]
    fn what_tab_reaches_is_scrolled_into_view(cx: &mut TestAppContext) {
        crate::test_app::start(cx);
        let window = cx.add_window(|_, _| Page);
        let down = (0..ROWS).map(|i| (i, true));
        let up = (0..ROWS - 1).rev().map(|i| (i, false));
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            window.focus_next(cx);
        })
        .expect("test window open");
        for (i, forward) in down.chain(up) {
            // The key itself does nothing here. It makes the keyboard the last input.
            cx.simulate_keystrokes(window.into(), "tab");
            let (row, area) = cx
                .update_window(window.into(), |_, window, cx| {
                    if forward {
                        window.focus_next(cx);
                    } else {
                        window.focus_prev(cx);
                    }
                    window.render_frame(cx);
                    window.simulate_next_frame(cx);
                    window.render_frame(cx);
                    let row = window.find(format!("row-{i}")).bounds();
                    (row, window.find("area").bounds())
                })
                .expect("test window open");
            assert!(
                inside(row, area),
                "row {i}, forward {forward}: {row:?} in {area:?}"
            );
        }
    }

    #[test]
    fn the_scrollbar_shows_once_each_time_the_content_outgrows_the_area() {
        assert_eq!(Hint::Waiting.after_layout(false), None);
        assert_eq!(Hint::Waiting.after_layout(true), Some(Hint::Showing));
        for overflows in [false, true] {
            assert_eq!(Hint::Showing.after_layout(overflows), None);
        }
        assert_eq!(Hint::Shown.after_layout(true), None);
        assert_eq!(Hint::Shown.after_layout(false), Some(Hint::Waiting));
    }
}
