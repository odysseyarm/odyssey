//! Scrollable frame for Setup and Devices.

use gpui::{
    AnyElement, ElementId, InteractiveElement as _, IntoElement, ParentElement as _, SharedString,
    StatefulInteractiveElement, Styled as _, TestSupportExt as _, div,
};

use crate::components::scroll::{ScrollArea, scroll_area};
use crate::components::ui;
use crate::theme::Palette;

/// `description` is one or two sentences under the title saying what the page
/// is for.
pub(crate) fn page<T: Into<SharedString>, C: IntoIterator<Item = AnyElement>>(
    id: &'static str,
    max_width: f32,
    p: &Palette,
    title: T,
    description: Option<SharedString>,
    children: C,
) -> ScrollArea<impl StatefulInteractiveElement + IntoElement + use<T, C>> {
    scroll_area(
        (ElementId::from(id), "scroll"),
        div().size_full(),
        div()
            .id(id)
            .test_support()
            .size_full()
            .child(ui::page_with_width(
                p,
                title,
                description,
                children,
                max_width,
            )),
    )
}
