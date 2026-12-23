//! Areas that scroll up and down, with a thin scrollbar over their right edge.

use std::time::Duration;

use gpui::component::scroll::{Scrollbar, ScrollbarMode};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    App, Div, ElementId, Entity, IntoElement, ParentElement as _, RenderOnce, ScrollHandle,
    StatefulInteractiveElement, Styled as _, Window, canvas, div,
};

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
        frame
            .relative()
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
                                let overflows = laid_out.max_offset().y > gpui::px(0.0);
                                update_hint(&hint, overflows, window, cx);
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
    use super::Hint;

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
