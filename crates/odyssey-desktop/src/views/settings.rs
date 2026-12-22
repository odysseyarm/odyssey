//! The Settings page: remote control, reduced motion, USB diagnostics, and the app version.

mod usb_diagnostics;

use gpui::{
    AppContext as _, Context, Entity, InteractiveElement as _, IntoElement, ParentElement as _,
    Render, Styled as _, TestSupportExt as _, Window, div,
};

use self::usb_diagnostics::UsbDiagnostics;
use crate::components::ui::{ButtonKind, button, card, card_title, page};
use crate::theme::palette;
use crate::views::app_update_notice::AppUpdateModel;

pub(crate) struct SettingsView {
    app_update: Entity<AppUpdateModel>,
    usb_diagnostics: Option<Entity<UsbDiagnostics>>,
    /// Another page linked to USB diagnostics, so they come first.
    diagnostics_first: bool,
}

impl SettingsView {
    pub(crate) fn new(diagnostics: bool, cx: &mut Context<'_, Self>) -> Self {
        let app_update = cx.new(AppUpdateModel::new);
        cx.observe(&app_update, |_, _, cx| cx.notify()).detach();
        Self {
            app_update,
            usb_diagnostics: diagnostics.then(|| cx.new(UsbDiagnostics::new)),
            diagnostics_first: diagnostics,
        }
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
        about = about.children(self.app_update.read(cx).notice(p));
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
        let mut cards = vec![
            remote.into_any_element(),
            motion.into_any_element(),
            about.into_any_element(),
        ];
        let diagnostics = self.usb_diagnostics_card(p, cx);
        let place = if self.diagnostics_first {
            0
        } else {
            cards.len()
        };
        cards.insert(place, diagnostics);
        page(p, "Settings", None, cards)
            .id("settings")
            .test_support()
    }
}
