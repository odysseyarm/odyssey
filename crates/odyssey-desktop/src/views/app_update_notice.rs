//! A quiet line on Setup and in Settings when a newer Odyssey app has been published.

use gpui::{
    AnyElement, Context, InteractiveElement as _, IntoElement as _, ParentElement as _,
    StatefulInteractiveElement as _, Styled as _, div,
};

use crate::app_update::{self, Newer};
use crate::runtime;
use crate::theme::Palette;

/// The newer app, once the lookup finds one. Offline mode never looks.
pub(in crate::views) struct AppUpdateModel {
    newer: Option<Newer>,
}

impl AppUpdateModel {
    pub(in crate::views) fn new(cx: &mut Context<'_, Self>) -> Self {
        if !odyssey_hub_server::policy::offline() {
            let lookup = runtime::spawn(app_update::check());
            cx.spawn(async move |this, cx| {
                if let Ok(Some(newer)) = lookup.await {
                    let _ = this.update(cx, |this, cx| {
                        this.newer = Some(newer);
                        cx.notify();
                    });
                }
            })
            .detach();
        }
        Self { newer: None }
    }

    pub(in crate::views) fn notice(&self, p: &Palette) -> Option<AnyElement> {
        let newer = self.newer.clone()?;
        Some(
            div()
                .flex()
                .flex_wrap()
                .gap_1()
                .text_xs()
                .text_color(p.fg_muted)
                .child(format!("Odyssey app {} is available.", newer.version))
                .child(
                    div()
                        .id("app-update-link")
                        .cursor_pointer()
                        .underline()
                        .text_color(p.accent_ink)
                        .on_click(move |_, _, cx| cx.open_url(&newer.url))
                        .child("See what's new"),
                )
                .into_any_element(),
        )
    }
}
