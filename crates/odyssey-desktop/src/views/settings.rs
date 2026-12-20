//! The Settings page: remote control, reduced motion, and the app version.

use gpui::{
    Context, InteractiveElement as _, IntoElement, ParentElement as _, Render, Styled as _,
    TestSupportExt as _, Window, div,
};

use crate::components::ui::{ButtonKind, button, card, card_title, page};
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
        let reduce_motion = cx.reduce_motion();
        let motion = card(p)
            .gap_2()
            .child(card_title(p, "Motion"))
            .child(
                div()
                    .text_sm()
                    .text_color(p.fg_muted)
                    .child("Reduce animation and transitions."),
            )
            .child(
                button(
                    "reduce-motion",
                    if reduce_motion {
                        "Reduced motion on"
                    } else {
                        "Reduced motion off"
                    },
                    if reduce_motion {
                        ButtonKind::Selected
                    } else {
                        ButtonKind::Secondary
                    },
                    p,
                )
                .on_click(cx.listener(|_, _, _, cx| {
                    let reduce_motion = !cx.reduce_motion();
                    cx.set_reduce_motion(reduce_motion);
                    let writer = cx.global::<crate::ui_state::UiStateWriter>().clone();
                    crate::runtime::spawn(async move {
                        if let Err(error) = writer
                            .update(move |state| state.reduce_motion = Some(reduce_motion))
                            .await
                        {
                            tracing::error!("Could not save motion preference: {error:#}");
                        }
                    });
                })),
            );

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
            [
                remote.into_any_element(),
                motion.into_any_element(),
                about.into_any_element(),
            ],
        )
        .id("settings")
        .test_support()
    }
}
