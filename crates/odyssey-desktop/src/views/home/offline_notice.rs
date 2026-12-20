//! The warning on Setup that lists the administrator policy sources that could not be read.
//!
//! The warning stays up while any remain, because an unreadable policy turns offline mode on.

use gpui::{
    AnyElement, InteractiveElement as _, IntoElement as _, ParentElement as _, Styled as _,
    TestSupportExt as _, div,
};

use crate::components::ui::{self, AlertKind};
use crate::theme::Palette;

pub(super) fn offline_notice(p: &Palette) -> Option<AnyElement> {
    let policy = odyssey_hub_server::policy::current();
    if policy.issues.is_empty() {
        return None;
    }

    let mut body = div()
        .id("policy-warning")
        .test_support()
        .flex()
        .flex_col()
        .gap_1();
    for issue in &policy.issues {
        body = body.child(
            div()
                .font_weight(gpui::FontWeight::MEDIUM)
                .child(issue.clone()),
        );
    }
    Some(ui::alert(AlertKind::Warning, p, body).into_any_element())
}
