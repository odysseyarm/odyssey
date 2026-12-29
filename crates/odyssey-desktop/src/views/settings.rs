//! The Settings page: remote control, USB diagnostics, the file for support, motion, and the app
//! version.

mod support_file;
mod usb_diagnostics;

use gpui::component::switch::Switch;
use gpui::{
    AppContext as _, Context, Entity, InteractiveElement as _, IntoElement, ParentElement as _,
    Render, Styled as _, TestSupportExt as _, Window, div,
};

use self::support_file::SupportFile;
use self::usb_diagnostics::UsbDiagnostics;
use crate::components::ui::{self, page};
use crate::theme::PALETTE;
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
        let p = &PALETTE;
        let motion = Switch::new("reduce-motion")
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
            }));
        let motion = ui::row(
            p,
            "Reduce motion",
            Some("Turns animations and transitions off.".into()),
            motion,
        );

        let mut about = vec![];
        about.extend(self.app_update.read(cx).notice(p));
        if odyssey_hub_server::policy::offline() {
            about.push(
                div()
                    .id("offline-status")
                    .test_support()
                    .text_color(p.fg_muted)
                    .child(format!(
                        "Offline · Firmware pack: {}",
                        odyssey_hub_server::policy::firmware_pack_dir().display()
                    ))
                    .into_any_element(),
            );
        }

        let version = env!("ODYSSEY_BUILD_VERSION");
        let about = ui::row_with(
            ui::row(p, "Version", None, div().text_sm().child(version)),
            about,
        );

        let remote = cx.global::<crate::remote::RemoteHandle>().0.clone();
        let mut rows = vec![
            remote.into_any_element(),
            self.usb_diagnostics_row(p, cx),
            self.support_file_row(p, cx),
            motion.into_any_element(),
            about.into_any_element(),
        ];
        if self.diagnostics_first {
            rows.swap(0, 1);
        }
        page(p, "Settings", None, [ui::rows(p, rows).into_any_element()])
            .id("settings")
            .test_support()
    }
}
