use gpui::{
    Context, InteractiveElement as _, IntoElement, ParentElement as _, Render, Styled as _,
    TestSupportExt as _, Window, div,
};

use crate::components::ui::{card, card_title, page};
use crate::theme::palette;

pub(crate) struct SettingsView;

impl SettingsView {
    pub(crate) fn new(_window: &mut Window, _cx: &mut Context<'_, Self>) -> Self {
        Self
    }
}

impl Render for SettingsView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<'_, Self>) -> impl IntoElement {
        let p = &palette(cx);

        let mut about = card(p).gap_1().child(card_title(p, "About")).child(
            div()
                .text_sm()
                .text_color(p.fg_muted)
                .child(format!("Odyssey app v{}", env!("ODYSSEY_BUILD_VERSION"))),
        );
        if odyssey_hub_server::policy::offline() {
            about = about.child(
                div()
                    .id("offline-status")
                    .test_support()
                    .text_sm()
                    .text_color(p.fg_muted)
                    .child(format!(
                        "Offline · Firmware pack: {}",
                        odyssey_hub_server::policy::firmware_pack_dir().display()
                    )),
            );
        }

        let remote = cx.global::<crate::remote::RemoteHandle>().0.clone();
        page(
            p,
            "Settings",
            None,
            [remote.into_any_element(), about.into_any_element()],
        )
        .id("settings")
        .test_support()
    }
}
