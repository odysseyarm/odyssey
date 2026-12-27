//! The live image window of one device: camera and frame rate choice, start and stop, and the
//! latest picture.

use std::time::{Duration, Instant};

use gpui::component::button::Button;
use gpui::component::select::{Select, SelectEvent, SelectState};
use gpui::component::{Disableable as _, IndexPath, Sizable as _};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AppContext as _, Context, Entity, FocusHandle, InteractiveElement as _, IntoElement,
    KeyDownEvent, ParentElement as _, Render, SharedString, Styled as _, Subscription, Task,
    Window, div, px,
};
use odyssey_hub_common::device::{Device, DfuMode, EventsTransport};
use odyssey_protocol::Port;

use super::frame::{PresentedFrame, frame_view};
use super::session::{LiveSession, SessionEvent};
use crate::components::scroll::scroll_area;
use crate::hub::HubHandle;
use crate::runtime;
use crate::theme::palette;

const MAX_FPS: u8 = 15;
const CAMERA_OPTIONS: [&str; 2] = ["Near-field camera", "Wide-field camera"];

fn unavailable(device: &Device, is_updating: bool) -> Option<&'static str> {
    if is_updating {
        Some("Wait until the firmware update is complete, then start the preview.")
    } else if device.dfu != DfuMode::None && !device.control {
        Some("The tracker is in update mode. Finish the update, then start the preview.")
    } else if !device.control
        || !device.events_connected
        || device.events_transport != EventsTransport::Wired
    {
        Some(
            "Connect the tracker directly to this computer using the USB cable. If you see Connection settings, open it and select Use USB.",
        )
    } else {
        None
    }
}

/// Legacy PAJ7025 sensors lose tracking in image mode until a reboot.
fn is_legacy(device: &Device) -> bool {
    matches!(device.product_id, 0x520f | 0x5210)
}

/// The live image window of one device.
pub(super) struct ImageDialog {
    device: Device,
    is_updating: bool,
    /// Shared with the viewer: legacy image mode outlives the window.
    needs_reboot: Entity<bool>,
    camera: Port,
    fps: u8,
    running: bool,
    status: String,
    error: Option<String>,
    latest: Option<PresentedFrame>,
    rebooting: bool,
    /// Availability at the last device update, so a loss is handled once.
    could_stream: Option<bool>,
    session: Option<LiveSession>,
    camera_select: Entity<SelectState<Vec<SharedString>>>,
    fps_select: Entity<SelectState<Vec<SharedString>>>,
    focus: FocusHandle,
    _subscriptions: Vec<Subscription>,
    _clock: Task<()>,
}

impl ImageDialog {
    pub(super) fn new(
        device: Device,
        is_updating: bool,
        needs_reboot: Entity<bool>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let supports_wf = is_legacy(&device);
        let camera_options: Vec<SharedString> = CAMERA_OPTIONS
            .iter()
            .take(if supports_wf { 2 } else { 1 })
            .map(|&name| SharedString::from(name))
            .collect();
        let camera_select = cx.new(|cx| {
            SelectState::new(
                camera_options,
                Some(IndexPath::default().row(0)),
                window,
                cx,
            )
        });
        let fps_options: Vec<SharedString> = (1..=MAX_FPS)
            .map(|value| SharedString::from(value.to_string()))
            .collect();
        let fps = MAX_FPS;
        let fps_select = cx.new(|cx| {
            SelectState::new(
                fps_options,
                Some(IndexPath::default().row(usize::from(fps) - 1)),
                window,
                cx,
            )
        });
        let subscriptions = vec![
            cx.subscribe_in(
                &camera_select,
                window,
                |this, _, event: &SelectEvent<Vec<SharedString>>, window, cx| {
                    if let SelectEvent::Confirm(Some(chosen)) = event {
                        this.camera = if chosen.as_ref() == CAMERA_OPTIONS[1] {
                            Port::Wf
                        } else {
                            Port::Nf
                        };
                        this.set_latest(None, window);
                        cx.notify();
                    }
                },
            ),
            cx.subscribe_in(
                &fps_select,
                window,
                |this, _, event: &SelectEvent<Vec<SharedString>>, _, cx| {
                    if let SelectEvent::Confirm(Some(chosen)) = event
                        && let Ok(value) = chosen.parse::<u8>()
                    {
                        this.fps = value;
                        cx.notify();
                    }
                },
            ),
        ];
        // Updates receive age even when no new frames arrive or the view is paused.
        let clock = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(250))
                    .await;
                if this.update(cx, |_, cx| cx.notify()).is_err() {
                    break;
                }
            }
        });
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        let mut dialog = Self {
            device,
            is_updating,
            needs_reboot,
            camera: Port::Nf,
            fps,
            running: false,
            status: "Preview is off".to_owned(),
            error: None,
            latest: None,
            rebooting: false,
            could_stream: None,
            session: None,
            camera_select,
            fps_select,
            focus,
            _subscriptions: subscriptions,
            _clock: clock,
        };
        dialog.sync_availability();
        dialog
    }

    /// Follows the device as the hub reports it.
    pub(super) fn set_state(&mut self, device: Device, is_updating: bool, cx: &mut Context<Self>) {
        self.device = device;
        self.is_updating = is_updating;
        self.sync_availability();
        cx.notify();
    }

    /// Stops capture when the USB image connection goes away.
    fn sync_availability(&mut self) {
        let can_stream = unavailable(&self.device, self.is_updating).is_none();
        if self.could_stream == Some(can_stream) {
            return;
        }
        let was_unavailable = self.could_stream == Some(false);
        self.could_stream = Some(can_stream);
        if can_stream {
            if was_unavailable {
                "Preview is off".clone_into(&mut self.status);
            }
        } else {
            self.running = false;
            self.session = None;
            if is_legacy(&self.device) {
                "USB preview unavailable. If you started the preview, restart the tracker to track again."
            } else {
                "USB preview unavailable"
            }
            .clone_into(&mut self.status);
        }
    }

    fn set_latest(&mut self, frame: Option<PresentedFrame>, window: &mut Window) {
        if let Some(old) = std::mem::replace(&mut self.latest, frame) {
            // The atlas keeps a texture per image until told otherwise.
            let _ = window.drop_image(old.image);
        }
    }

    pub(super) fn on_session_event(
        &mut self,
        event: SessionEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let legacy = is_legacy(&self.device);
        match event {
            SessionEvent::Started => {
                if legacy {
                    "Preview is on. Restart the tracker when you're ready to track again."
                } else {
                    "Preview is on. To track again, select Stop preview or Close."
                }
                .clone_into(&mut self.status);
            }
            SessionEvent::StartFailed(cause) => {
                self.error = Some(format!(
                    "Couldn't start the camera preview. Check the USB connection and try again. ({cause})"
                ));
                if legacy {
                    "Tracking may have stopped. Restart the tracker before trying again."
                } else {
                    "Preview is off"
                }
                .clone_into(&mut self.status);
                self.running = false;
                self.session = None;
            }
            SessionEvent::Frame(frame) => self.set_latest(Some(frame), window),
            SessionEvent::Ended(failure) => {
                self.error = Some(failure);
                if legacy {
                    "Preview stopped. Restart the tracker to track again."
                } else {
                    "Preview stopped"
                }
                .clone_into(&mut self.status);
                self.running = false;
                self.session = None;
            }
        }
        cx.notify();
    }

    fn start(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.set_latest(None, window);
        self.error = None;
        "Starting camera preview…".clone_into(&mut self.status);
        let legacy = is_legacy(&self.device);
        if legacy {
            self.needs_reboot.update(cx, |needs_reboot, cx| {
                *needs_reboot = true;
                cx.notify();
            });
        }
        self.running = true;
        let client = cx.global::<HubHandle>().0.read(cx).client();
        self.session = Some(LiveSession::start(
            client,
            self.device.clone(),
            self.camera,
            self.fps,
            window,
            cx,
        ));
        cx.notify();
    }

    fn stop(&mut self, cx: &mut Context<Self>) {
        self.running = false;
        self.session = None;
        if is_legacy(&self.device) {
            "Preview stopped. Restart the tracker to track again."
        } else {
            "Preview stopped. Tracking is starting again."
        }
        .clone_into(&mut self.status);
        cx.notify();
    }

    fn reboot(&mut self, cx: &mut Context<Self>) {
        self.running = false;
        self.session = None;
        self.rebooting = true;
        "Restarting the tracker…".clone_into(&mut self.status);
        cx.notify();
        let device = self.device.clone();
        let client = cx.global::<HubHandle>().0.read(cx).client();
        cx.spawn(async move |this, cx| {
            let result = runtime::spawn(async move {
                match client {
                    Some(client) => client
                        .device(device)
                        .reboot_device()
                        .await
                        .map_err(|cause| cause.to_string()),
                    None => Err("Odyssey isn't ready yet".to_owned()),
                }
            })
            .await
            .unwrap_or_else(|cause| Err(cause.to_string()));
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(()) => "Wait for the tracker to reconnect by USB, then check that tracking works again.".clone_into(&mut this.status),
                    Err(cause) => this.error = Some(format!("Couldn't restart the tracker. Turn it off, wait a few seconds, then turn it back on and connect it by USB. ({cause})")),
                }
                this.rebooting = false;
                cx.notify();
            });
        })
        .detach();
    }
}

impl Render for ImageDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = &palette(cx);
        let reason = unavailable(&self.device, self.is_updating);
        let can_stream = reason.is_none();
        let legacy = is_legacy(&self.device);
        let needs_reboot = *self.needs_reboot.read(cx);
        let help = |text: SharedString| div().text_sm().text_color(palette.fg_muted).child(text);
        let labelled = |label: &'static str, control: gpui::AnyElement| {
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(help(label.into()))
                .child(control)
        };

        let toggle = if self.running {
            Button::new("image-stop")
                .label("Stop preview")
                .small()
                .outline()
                .on_click(cx.listener(|this, _, _, cx| this.stop(cx)))
        } else {
            Button::new("image-start")
                .label(if legacy {
                    "Start preview (restart to track again)"
                } else {
                    "Start preview"
                })
                .small()
                .outline()
                .disabled(!can_stream || needs_reboot || self.rebooting)
                .on_click(cx.listener(|this, _, window, cx| this.start(window, cx)))
        };

        let area = div()
            .id("image-dialog")
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|_, event: &KeyDownEvent, window, _| {
                if event.keystroke.key == "escape" {
                    window.remove_window();
                }
            }))
            .size_full()
            .flex()
            .flex_col()
            .gap_4()
            .p_6()
            .bg(palette.surface)
            .text_color(palette.fg)
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_3()
                    .child(
                        div()
                            .text_xl()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child(format!("Camera preview: {}", crate::views::device_label_in(&self.device, &cx.global::<HubHandle>().0.read(cx).devices))),
                    )
                    .child(
                        Button::new("image-close")
                            .label("Close")
                            .small()
                            .outline()
                            .on_click(|_, window, _| window.remove_window()),
                    ),
            )
            .child(help(if legacy {
                "This tracker's camera (PAJ7025) shows pictures 98 pixels wide and 98 pixels tall. Starting the preview stops tracking and motion readings. Before you track again or switch cameras, restart the tracker and wait for it to reconnect by USB. Restarting keeps your saved settings, but you'll lose any unsaved camera settings."
            } else {
                "The preview pauses tracking. The tracker still reports motion and responds to settings changes. To track again, select Stop preview or Close."
            }.into()))
            .children(reason.map(|reason| {
                div().text_sm().text_color(palette.danger_ink).child(reason)
            }))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .flex_wrap()
                    .child(labelled(
                        "Camera",
                        Select::new(&self.camera_select)
                            .small()
                            .w(px(180.0))
                            .disabled(self.running)
                            .into_any_element(),
                    ))
                    .child(labelled(
                        "Frames per second",
                        Select::new(&self.fps_select)
                            .small()
                            .w(px(80.0))
                            .disabled(self.running)
                            .into_any_element(),
                    ))
                    .child(toggle),
            )
            .when(needs_reboot, |this| {
                this.child(
                    div()
                        .text_sm()
                        .text_color(palette.warning_ink)
                        .child("To stop the preview and restart the tracker, select Restart tracker. Wait for it to reconnect by USB before you track or change settings. If Restart tracker is unavailable or doesn't work, turn the tracker off and back on. Unplugging the USB cable can leave it running on battery power.")
                )
                .child(
                    div().child(
                        Button::new("image-reboot")
                            .label("Restart tracker")
                            .small()
                            .outline()
                            .disabled(self.rebooting || !self.device.control)
                            .on_click(cx.listener(|this, _, _, cx| this.reboot(cx))),
                    ),
                )
            })
            .child(help(self.status.clone().into()))
            .children(self.error.clone().map(|message| {
                div().text_sm().text_color(palette.danger_ink).child(message)
            }))
            .child(match &self.latest {
                Some(frame) => frame_view(
                    frame,
                    Instant::now(),
                    self.running && can_stream,
                    palette,
                )
                .into_any_element(),
                None => help("No picture yet".into()).into_any_element(),
            });
        scroll_area("image-dialog-scroll", div().size_full(), area)
    }
}
