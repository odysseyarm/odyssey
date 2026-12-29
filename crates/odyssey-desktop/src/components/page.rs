//! Scrollable frame for Home and Devices.

use gpui::{
    AnyElement, Div, ElementId, InteractiveElement as _, IntoElement, ParentElement as _,
    SharedString, StatefulInteractiveElement, Styled as _, TestSupportExt as _, div,
};

use crate::components::scroll::{ScrollArea, scroll_area};
use crate::components::ui;
use crate::theme::Palette;

/// `description` is one or two sentences under the title saying what the page
/// is for.
pub(crate) fn page<T: Into<SharedString>, C: IntoIterator<Item = AnyElement>>(
    id: &'static str,
    p: &Palette,
    title: T,
    description: Option<SharedString>,
    children: C,
) -> ScrollArea<impl StatefulInteractiveElement + IntoElement + use<T, C>> {
    framed(id, ui::page(p, title, description, children))
}

/// Lets the content of a page scroll. `id` finds the page in tests.
pub(crate) fn framed(
    id: &'static str,
    content: Div,
) -> ScrollArea<impl StatefulInteractiveElement + IntoElement> {
    scroll_area(
        (ElementId::from(id), "scroll"),
        div().size_full(),
        div().id(id).test_support().size_full().child(content),
    )
}
