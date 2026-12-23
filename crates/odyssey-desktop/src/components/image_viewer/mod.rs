//! The USB image viewer, which shows a tracker's sensor picture live.
//!
//! A live session alone owns its image stream. Stopping, closing the window, removing the row or
//! losing the USB link drops it and cancels the RPC. Tracking then resumes, except on legacy
//! PAJ7025 sensors, which need a reboot or reconnect. Camera calibration stays in
//! odyssey-vision-tool on purpose.

mod dialog;
mod frame;
mod session;

use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyWindowHandle, AppContext as _, Bounds, Context, Entity, IntoElement, ParentElement as _,
    Render, SharedString, Styled as _, TitlebarOptions, WeakEntity, Window, WindowBounds,
    WindowOptions, div, px, size,
};
use odyssey_hub_common::device::Device;

use self::dialog::ImageDialog;
use crate::components::ui::{ButtonKind, button};
use crate::hub::HubHandle;
use crate::theme::palette;

const DIALOG_WIDTH: f32 = 820.0;
const DIALOG_HEIGHT: f32 = 760.0;

/// The "Image / IR" button of one device row. The capture itself runs in a
/// window of its own.
pub(crate) struct ImageViewer {
    device: Device,
    is_updating: bool,
    key: String,
    needs_reboot: Entity<bool>,
    /// Weak, so closing the window ends the capture session with it.
    dialog: Option<(AnyWindowHandle, WeakEntity<ImageDialog>)>,
    opening: bool,
}

impl ImageViewer {
    pub(crate) fn new(device: Device, is_updating: bool, cx: &mut Context<Self>) -> Self {
        let needs_reboot = cx.new(|_| false);
        cx.observe(&needs_reboot, |_, _, cx| cx.notify()).detach();
        // The row is gone, so capture must not keep running without it.
        cx.on_release(|this, cx| {
            if let Some((window, _)) = this.dialog.take() {
                let _ = window.update(cx, |_, window, _| window.remove_window());
            }
        })
        .detach();
        Self {
            key: hex::encode(device.uuid),
            device,
            is_updating,
            needs_reboot,
            dialog: None,
            opening: false,
        }
    }

    pub(crate) fn set_state(&mut self, device: Device, is_updating: bool, cx: &mut Context<Self>) {
        if self.device == device && self.is_updating == is_updating {
            return;
        }
        self.device = device.clone();
        self.is_updating = is_updating;
        if let Some((_, dialog)) = &self.dialog
            && dialog
                .update(cx, |dialog, cx| dialog.set_state(device, is_updating, cx))
                .is_err()
        {
            self.dialog = None;
        }
        cx.notify();
    }

    fn open(&mut self, cx: &mut Context<Self>) {
        if self.opening {
            return;
        }
        if let Some((window, dialog)) = &self.dialog
            && dialog.upgrade().is_some()
            && window
                .update(cx, |_, window, _| window.activate_window())
                .is_ok()
        {
            return;
        }
        let options = WindowOptions {
            titlebar: Some(TitlebarOptions {
                title: Some(
                    format!(
                        "Camera preview: {}",
                        crate::views::device_label_in(
                            &self.device,
                            &cx.global::<HubHandle>().0.read(cx).devices
                        )
                    )
                    .into(),
                ),
                ..Default::default()
            }),
            window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                None,
                size(px(DIALOG_WIDTH), px(DIALOG_HEIGHT)),
                cx,
            ))),
            ..Default::default()
        };
        let device = self.device.clone();
        let is_updating = self.is_updating;
        let needs_reboot = self.needs_reboot.clone();
        self.opening = true;
        let opening = gpui::open_window(options, cx, move |window, cx| {
            cx.new(|cx| ImageDialog::new(device, is_updating, needs_reboot, window, cx))
        });
        cx.spawn(async move |this, cx| {
            let result = opening.await;
            let Some(this) = this.upgrade() else {
                if let Ok((window, _)) = result {
                    let _ = window.update(cx, |_, window, _| window.remove_window());
                }
                return;
            };
            this.update(cx, |this, cx| {
                this.opening = false;
                match result {
                    Ok((window, dialog)) => {
                        dialog.update(cx, |dialog, cx| {
                            dialog.set_state(this.device.clone(), this.is_updating, cx);
                        });
                        this.dialog = Some((window, dialog.downgrade()));
                    }
                    Err(error) => tracing::error!("Could not open the image window: {error:#}"),
                }
            });
        })
        .detach();
    }
}

impl Render for ImageViewer {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Keep the action reachable even over BLE so the USB requirement is visible.
        let known_sensor = matches!(self.device.product_id, 0x520f..=0x5211);
        if !known_sensor {
            return div();
        }
        let palette = &palette(cx);
        div()
            .flex()
            .items_center()
            .gap_2()
            .child(
                button(
                    SharedString::from(format!("image-ir-{}", self.key)),
                    "Open camera preview",
                    ButtonKind::Secondary,
                    palette,
                )
                .small()
                .on_click(cx.listener(|this, _, _, cx| this.open(cx))),
            )
            .when(*self.needs_reboot.read(cx), |this| {
                this.child(
                    div()
                        .text_sm()
                        .text_color(palette.warning_ink)
                        .child("Restart the tracker to track again."),
                )
            })
    }
}
