//! The Settings page: remote control, USB diagnostics, the file for support, motion, and the app
//! version.

mod support_file;
mod usb_diagnostics;

use gpui::component::checkbox::Checkbox;
use gpui::{
    AppContext as _, Context, Entity, InteractiveElement as _, IntoElement, ParentElement as _,
    Render, Styled as _, TestSupportExt as _, Window, div,
};

use self::support_file::SupportFile;
use self::usb_diagnostics::UsbDiagnostics;
use crate::components::ui::{card, card_title, page};
use crate::theme::palette;
use crate::views::app_update_notice::AppUpdateModel;

pub(crate) struct SettingsView {
    app_update: Entity<AppUpdateModel>,
    usb_diagnostics: Option<Entity<UsbDiagnostics>>,
    /// Another page linked to USB diagnostics, so they come first.
    diagnostics_first: bool,
    support_file: SupportFile,
}

impl SettingsView {
    pub(crate) fn new(diagnostics: bool, cx: &mut Context<'_, Self>) -> Self {
        let app_update = cx.new(AppUpdateModel::new);
        cx.observe(&app_update, |_, _, cx| cx.notify()).detach();
        Self {
            app_update,
            usb_diagnostics: diagnostics.then(|| cx.new(UsbDiagnostics::new)),
            diagnostics_first: diagnostics,
            support_file: SupportFile::default(),
        }
    }
}

impl Render for SettingsView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<'_, Self>) -> impl IntoElement {
        let p = &palette(cx);
        let motion = card(p).gap_2().child(card_title(p, "Motion")).child(
            Checkbox::new("reduce-motion")
                .label("Reduce animation and transitions")
                .checked(cx.reduce_motion())
                .on_click(cx.listener(|_, checked: &bool, _, cx| {
                    let reduce_motion = *checked;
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
                    cx.notify();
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
            self.usb_diagnostics_card(p, cx),
            self.support_file_card(p, cx),
            motion.into_any_element(),
            about.into_any_element(),
        ];
        if self.diagnostics_first {
            cards.swap(0, 1);
        }
        page(p, "Settings", None, cards)
            .id("settings")
            .test_support()
    }
}
