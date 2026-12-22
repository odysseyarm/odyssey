//! Scrollable frame for Setup and Devices.

use gpui::{
    AnyElement, InteractiveElement as _, IntoElement, ParentElement as _, SharedString,
    StatefulInteractiveElement, Styled as _, TestSupportExt as _, div,
};

use crate::components::ui;
use crate::theme::Palette;

/// `description` is one or two sentences under the title saying what the page
/// is for.
pub(crate) fn page(
    id: &'static str,
    max_width: f32,
    p: &Palette,
    title: impl Into<SharedString>,
    description: Option<SharedString>,
    children: impl IntoIterator<Item = AnyElement>,
) -> impl IntoElement + StatefulInteractiveElement {
    div()
        .id(id)
        .test_support()
        .size_full()
        .overflow_y_scroll()
        .child(ui::page_with_width(
            p,
            title,
            description,
            children,
            max_width,
        ))
}
