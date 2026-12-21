//! The Setup page: display, tracker and aim, each a card with one status and
//! one action.

use chrono::{DateTime, Local};
use gpui::{
    AnyElement, Context, Div, FontWeight, InteractiveElement as _, IntoElement as _,
    ParentElement as _, Rgba, Role, SharedString, StatefulInteractiveElement as _, Styled as _,
    TestSupportExt as _, Toggled, div, px,
};
use odyssey_autocalib::session::Correction;
use odyssey_hub_common::device::{Availability, Device, DeviceGate, DfuMode};

use super::connected_device_row::transport_name;
use super::{HomeEvent, HomeView};
use crate::components::ui::{self, AlertKind, Button, ButtonKind, button};
use crate::theme::{Palette, RADIUS};
use crate::views::calibrate::automatic::screens::{
    correction_diagram, correction_note, date_label, screen_label,
};
use crate::views::device_label::format_address;
use crate::workspace::{Alignment, Workspace};

/// What the tracker list says about one tracker.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TrackerStatus {
    Ready,
    /// Listed by the hub, but its tracking events do not arrive.
    NoEvents,
    /// In its bootloader, or held back by a firmware or protocol gate.
    NeedsAttention,
    /// Selected, but the hub does not list it.
    Offline,
    /// The hub is unreachable, so its last device list may be stale.
    Unknown,
}

impl TrackerStatus {
    fn of(device: Option<&Device>, hub_connected: bool) -> Self {
        if !hub_connected {
            return Self::Unknown;
        }
        let Some(device) = device else {
            return Self::Offline;
        };
        if device.gate != DeviceGate::None
            || device.dfu == DfuMode::Bootloader
            || device.availability.tracking == Availability::Unavailable
        {
            Self::NeedsAttention
        } else if device.events_connected {
            Self::Ready
        } else {
            Self::NoEvents
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Ready => "Ready",
            Self::NoEvents => "No aim data",
            Self::NeedsAttention => "Needs update",
            Self::Offline => "Offline",
            Self::Unknown => "Status unknown",
        }
    }

    fn color(self, p: &Palette) -> Rgba {
        match self {
            Self::Ready => p.success,
            Self::NoEvents | Self::NeedsAttention => p.warning,
            Self::Offline | Self::Unknown => p.fg_faint,
        }
    }
}

/// A coloured dot with the text that says the same thing in words.
fn status(color: Rgba, text: impl Into<SharedString>) -> Div {
    div()
        .flex()
        .items_center()
        .gap_2()
        .text_sm()
        .child(div().flex_shrink_0().size_2().rounded_full().bg(color))
        .child(div().min_w_0().child(text.into()))
}

/// A card's closing row: its status on the left, its action on the right.
fn status_and_action(status: Div, action: Button) -> Div {
    div()
        .flex()
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap_3()
        .child(status.min_w_0().flex_1())
        .child(action)
}

impl HomeView {
    pub(super) fn screen_actions(&self, p: &Palette, cx: &mut Context<Self>) -> AnyElement {
        let column = |card: Div| card.flex_basis(px(380.0)).flex_grow(1.0).min_w_0();
        div()
            .flex()
            .flex_wrap()
            .items_start()
            .gap_4()
            .child(column(self.display_card(p, cx)))
            .child(
                column(div())
                    .flex()
                    .flex_col()
                    .gap_4()
                    .child(self.tracker_card(p, cx))
                    .child(self.zero_card(p, cx)),
            )
            .into_any_element()
    }

    fn display_card(&self, p: &Palette, cx: &mut Context<Self>) -> Div {
        let selected = self.selection.read(cx).selected_key();
        let workspace = self.workspace.read(cx);
        let tracker = workspace.selected_device.and_then(|uuid| {
            self.hub
                .read(cx)
                .devices
                .iter()
                .find(|device| device.uuid == uuid)
        });
        let tracking_unavailable =
            tracker.is_some_and(|device| device.availability.tracking == Availability::Unavailable);
        let screen = selected
            .as_ref()
            .and_then(|key| workspace.calibrations.get(key));
        let history = screen.and_then(|id| workspace.corrections.get(id));
        let (color, calibration) = if workspace.calibration_loading {
            (p.fg_faint, "Checking calibration…".to_owned())
        } else if workspace.calibration_error.is_some() {
            (p.warning, "Couldn't read the saved calibration".to_owned())
        } else if let Some(id) = screen {
            (p.success, format!("Calibrated · {}", screen_label(*id)))
        } else if selected.is_some() {
            (p.warning, "This display isn't calibrated yet".to_owned())
        } else {
            (p.fg_faint, "Choose a display".to_owned())
        };
        let needs_calibration = selected.is_some()
            && screen.is_none()
            && !workspace.calibration_loading
            && workspace.calibration_error.is_none()
            && !tracking_unavailable;
        let mut card = ui::card(p)
            .gap_4()
            .child(self.picker.clone())
            .child(status_and_action(
                status(color, calibration),
                button(
                    "open-automatic-calibration",
                    "Automatic calibration",
                    if needs_calibration {
                        ButtonKind::Primary
                    } else {
                        ButtonKind::Secondary
                    },
                    p,
                )
                .disabled(selected.is_none() || tracking_unavailable)
                .on_click(|_, _, cx| {
                    crate::views::calibrate::automatic::open(None, cx);
                }),
            ))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .items_start()
                    .gap_2()
                    .child(
                        div()
                            .w_full()
                            .text_sm()
                            .text_color(p.fg_muted)
                            .child("Automatic requires a special depth camera, usually operated by a technician. Manual uses your tracker."),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap_2()
                            .child(
                                button(
                                    "calibrate-screen",
                                    "Calibrate manually",
                                    ButtonKind::Ghost,
                                    p,
                                )
                                .small()
                                .disabled(selected.is_none() || tracking_unavailable)
                                .on_click(|_, _, cx| {
                                    crate::shell::show_manual_calibration(cx);
                                }),
                            )
                            .child(
                                div()
                                    .px_2()
                                    .rounded(px(crate::theme::RADIUS_SM))
                                    .border_1()
                                    .border_color(p.warning_ink)
                                    .bg(p.warning_soft)
                                    .text_xs()
                                    .text_color(p.warning_ink)
                                    .child("Experimental, low accuracy"),
                            ),
                    ),
            );
        if tracking_unavailable {
            card = card.child(
                div()
                    .text_sm()
                    .text_color(p.warning_ink)
                    .child("Calibration needs marker data this app can read. Choose another tracker or check for updates in Devices."),
            );
        }
        if screen.is_some()
            && !workspace.calibration_loading
            && workspace.calibration_error.is_none()
        {
            let history = history.map_or(&[][..], Vec::as_slice);
            let open = self.correction_details_open;
            card = card.child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .border_t_1()
                    .border_color(p.line)
                    .pt_3()
                    .text_sm()
                    .text_color(p.fg_muted)
                    .child(match history.first() {
                        _ if open => "Calibration history".to_owned(),
                        Some(newest) if newest.moved.is_empty() => {
                            format!("Recalibrated on {}", date_label(newest.at_unix_ms, &Local))
                        }
                        Some(newest) => format!(
                            "Updated automatically on {}",
                            date_label(newest.at_unix_ms, &Local)
                        ),
                        None => "No earlier versions yet".to_owned(),
                    })
                    .child(
                        button(
                            "correction-details",
                            if open {
                                "Hide history"
                            } else {
                                "Calibration history"
                            },
                            ButtonKind::Ghost,
                            p,
                        )
                        .small()
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.correction_details_open = !this.correction_details_open;
                            this.confirming_restore = None;
                            cx.notify();
                        })),
                    ),
            );
            if open {
                card = card.child(if history.is_empty() {
                    div().text_sm().text_color(p.fg_muted).child(
                        "Odyssey keeps earlier versions here when you recalibrate this screen or it moves a marker automatically. None have been kept for this screen yet.",
                    )
                } else {
                    self.correction_details(history, p, cx)
                });
            }
        }
        if let Some(error) = &workspace.calibration_error {
            card = card
                .child(ui::alert(AlertKind::Warning, p, div().child(error.clone())))
                .child(
                    button(
                        "retry-calibrations",
                        "Check again",
                        ButtonKind::Secondary,
                        p,
                    )
                    .small()
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.workspace.update(cx, Workspace::refresh_calibrations);
                    })),
                );
        }
        card
    }

    /// The newest automatic correction in words and a picture, and the versions it replaced.
    fn correction_details(&self, history: &[Correction], p: &Palette, cx: &Context<Self>) -> Div {
        let mut details = div().flex().flex_col().gap_2().child(
            div()
                .text_sm()
                .text_color(p.fg_muted)
                .child(correction_note(&history[0], &Local)),
        );
        details = details.child(
            div()
                .max_w(px(320.0))
                .child(correction_diagram(p, &history[0])),
        );
        details = details.child(
            div()
                .text_sm()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(p.fg)
                .child("Earlier calibrations"),
        );
        for correction in history.iter().take(5) {
            let key = (correction.screen_id, correction.at_unix_ms);
            let Some(at) = i64::try_from(key.1)
                .ok()
                .and_then(DateTime::from_timestamp_millis)
            else {
                continue;
            };
            let before = at
                .with_timezone(&Local)
                .format("%b %-d, %Y at %H:%M:%S")
                .to_string();
            let mut row = div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap_2()
                .text_sm()
                .text_color(p.fg);
            if self.confirming_restore == Some(key) {
                let (id, at_unix_ms) = key;
                row = row
                    .child(div().w_full().child(format!(
                        "Restore the calibration from before {before}? This replaces the current calibration and removes this adjustment and all later ones."
                    )))
                    .child(
                        button("confirm-restore", "Restore calibration", ButtonKind::Danger, p)
                            .small()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.confirming_restore = None;
                                this.correction_details_open = false;
                                this.workspace.update(cx, |workspace, cx| {
                                    workspace.restore_correction(id, at_unix_ms, cx);
                                });
                                cx.notify();
                            })),
                    )
                    .child(
                        button("cancel-restore", "Cancel", ButtonKind::Secondary, p)
                            .small()
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.confirming_restore = None;
                                cx.notify();
                            })),
                    );
            } else {
                row = row
                    .justify_between()
                    .child(format!("Before {before}"))
                    .child(
                        button(
                            ("restore-version", key.1),
                            "Restore",
                            ButtonKind::Secondary,
                            p,
                        )
                        .small()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.confirming_restore = Some(key);
                            cx.notify();
                        })),
                    );
            }
            details = details.child(row);
        }
        details
    }

    /// Every tracker the hub lists, plus the selected one when it has dropped
    /// off that list, so a missing tracker reads as offline instead of vanishing.
    fn tracker_card(&self, p: &Palette, cx: &mut Context<Self>) -> Div {
        let selected = self.workspace.read(cx).selected_device;
        let hub = self.hub.read(cx);
        let hub_connected = hub.client.is_some();
        let selected_offline =
            selected.filter(|uuid| !hub.devices.iter().any(|device| device.uuid == *uuid));

        let mut card = ui::card(p)
            .gap_3()
            .child(ui::card_title(p, "2. Choose a tracker"));
        if hub.devices.is_empty() && selected_offline.is_none() {
            card = card.child(
                div()
                    .text_sm()
                    .text_color(p.fg_muted)
                    .child(if hub_connected {
                        "No trackers found. Connect a tracker to this computer using its USB cable, or select Pair tracker."
                    } else {
                        "Starting Odyssey…"
                    }),
            );
        } else {
            let mut list = div().flex().flex_col().gap_2();
            for device in &hub.devices {
                list = list.child(Self::tracker_row(
                    device.uuid,
                    Some(device),
                    Some(crate::views::device_label_in(device, &hub.devices)),
                    selected == Some(device.uuid),
                    hub_connected,
                    p,
                    cx,
                ));
            }
            if let Some(uuid) = selected_offline {
                list = list.child(Self::tracker_row(
                    uuid,
                    None,
                    None,
                    true,
                    hub_connected,
                    p,
                    cx,
                ));
            }
            card = card.child(list);
        }
        if selected_offline.is_some() && hub_connected {
            card = card.child(div().text_sm().text_color(p.warning_ink).child(
                "The selected tracker is offline. Turn it on or plug it in, or choose another tracker.",
            ));
        }
        let pair_next = hub_connected
            && hub.devices.is_empty()
            && self
                .selection
                .read(cx)
                .selected_key()
                .is_some_and(|key| self.workspace.read(cx).calibrations.contains_key(&key));
        card.child(
            div()
                .flex()
                .flex_wrap()
                .gap_3()
                .child(
                    button(
                        "pair-tracker",
                        "Pair tracker",
                        if pair_next {
                            ButtonKind::Primary
                        } else {
                            ButtonKind::Secondary
                        },
                        p,
                    )
                    .small()
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(HomeEvent::OpenPairing))),
                )
                .child(
                    button("manage-devices", "Manage devices", ButtonKind::Ghost, p)
                        .small()
                        .on_click(cx.listener(|_, _, _, cx| cx.emit(HomeEvent::OpenDevices))),
                ),
        )
    }

    /// One selectable tracker. The radio mark and border say which tracker is
    /// selected; the dot and text say how it is connected.
    fn tracker_row(
        uuid: [u8; 6],
        device: Option<&Device>,
        label: Option<String>,
        selected: bool,
        hub_connected: bool,
        p: &Palette,
        cx: &Context<Self>,
    ) -> AnyElement {
        let tracker_status = TrackerStatus::of(device, hub_connected);
        let label = label.unwrap_or_else(|| format!("Tracker ({})", format_address(uuid)));
        let state = match device {
            Some(device) if tracker_status != TrackerStatus::Unknown => format!(
                "{} · {}",
                transport_name(device.transport),
                tracker_status.label()
            ),
            _ => tracker_status.label().to_owned(),
        };
        let mut mark = div()
            .flex()
            .flex_shrink_0()
            .items_center()
            .justify_center()
            .size_4()
            .rounded_full()
            .border_1()
            .border_color(if selected { p.accent } else { p.line_strong });
        if selected {
            mark = mark.child(div().size_2().rounded_full().bg(p.accent));
        }
        let hover = p.surface_hover;
        let mut row = div()
            .id((
                "select-tracker",
                uuid.iter()
                    .fold(0_u64, |value, byte| (value << 8) | u64::from(*byte)),
            ))
            .test_support()
            .role(Role::RadioButton)
            .aria_label(format!("{label}, {state}"))
            .aria_toggled(if selected {
                Toggled::True
            } else {
                Toggled::False
            })
            .flex()
            .flex_wrap()
            .items_center()
            .gap_3()
            .px_3()
            .py_2()
            .rounded(px(RADIUS))
            .border_1()
            .border_color(if selected { p.accent } else { p.line })
            .bg(p.surface_alt)
            .cursor_pointer()
            .on_click(cx.listener(move |this, _, _, cx| {
                this.workspace
                    .update(cx, |workspace, cx| workspace.select_device(uuid, cx));
            }))
            .child(mark)
            .child(
                div()
                    .min_w_0()
                    .flex_1()
                    .text_sm()
                    .text_color(p.fg)
                    .child(label),
            )
            .child(
                status(tracker_status.color(p), state)
                    .flex_shrink_0()
                    .text_xs()
                    .text_color(p.fg_muted),
            );
        if !selected {
            row = row.hover(move |style| style.bg(hover));
        }
        row.into_any_element()
    }

    fn zero_card(&self, p: &Palette, cx: &mut Context<Self>) -> Div {
        let display = self.selection.read(cx).selected_key();
        let workspace = self.workspace.read(cx);
        let hub = self.hub.read(cx);
        let tracker = workspace
            .selected_device
            .and_then(|uuid| hub.devices.iter().find(|device| device.uuid == uuid));
        let ready = TrackerStatus::of(tracker, hub.client.is_some()) == TrackerStatus::Ready;
        let alignment_unavailable = tracker
            .is_some_and(|device| device.availability.alignment == Availability::Unavailable);
        let calibrated = display
            .as_ref()
            .is_some_and(|key| workspace.calibrations.contains_key(key));
        let (color, zero) = match (&display, workspace.selected_device) {
            (None, _) => (p.fg_faint, "Choose a display first"),
            (_, None) => (p.fg_faint, "Choose a tracker first"),
            (_, Some(uuid)) => match workspace.alignment(uuid) {
                Alignment::NotVerified => (p.fg_faint, "Zero not checked yet"),
                Alignment::Applied => (p.warning, "Zero set but not saved"),
                Alignment::Saved => (p.success, "Zero saved"),
            },
        };
        let mut card = ui::card(p)
            .gap_3()
            .child(ui::card_title(p, "3. Check your aim"))
            .child(status_and_action(
                status(color, zero),
                button(
                    "zero",
                    "Zero tracker",
                    if calibrated && ready {
                        ButtonKind::Primary
                    } else {
                        ButtonKind::Secondary
                    },
                    p,
                )
                .disabled(display.is_none() || alignment_unavailable)
                .on_click(cx.listener(|this, _, _, cx| {
                    if let Some(monitor) = this.selection.read(cx).selected_key() {
                        crate::views::zero::open(monitor, cx);
                    }
                })),
            ))
            .child(
                div()
                    .text_sm()
                    .text_color(p.fg_muted)
                    .child("Zeroing makes the point on the screen match where you aim."),
            );
        if alignment_unavailable {
            card = card.child(
                div()
                    .text_sm()
                    .text_color(p.warning_ink)
                    .child("Zero needs compatible marker and motion data. Choose another tracker or check for updates in Devices."),
            );
        }
        card
    }
}

#[cfg(test)]
mod tests {
    use odyssey_hub_common::device::{DeviceAvailability, EventsTransport, Transport};
    use odyssey_hub_common::firmware_version::FirmwareVersion;

    use super::*;

    fn device(gate: DeviceGate, dfu: DfuMode, events_connected: bool) -> Device {
        Device {
            uuid: [0; 6],
            transport: Transport::Usb,
            control: true,
            dfu,
            auto_transport: false,
            availability: DeviceAvailability::default(),
            gate,
            firmware_identity: FirmwareVersion::default(),
            firmware_version: [0; 3],
            events_transport: EventsTransport::Wired,
            events_connected,
            product_id: 0x5210,
            name: Device::name_bytes(""),
            netcore_version: FirmwareVersion::default(),
            netcore_known: false,
            bootloader_version: FirmwareVersion::default(),
        }
    }

    #[test]
    fn tracker_status_separates_offline_unknown_and_degraded() {
        let ready = device(DeviceGate::None, DfuMode::Application, true);
        let silent = device(DeviceGate::None, DfuMode::Application, false);
        let gated = device(DeviceGate::UpdateRequired, DfuMode::Application, true);
        let bootloader = device(DeviceGate::None, DfuMode::Bootloader, true);
        let mut unsupported = ready.clone();
        unsupported.availability.tracking = Availability::Unavailable;
        for (device, hub_connected, want) in [
            (Some(&ready), true, TrackerStatus::Ready),
            (Some(&silent), true, TrackerStatus::NoEvents),
            (Some(&gated), true, TrackerStatus::NeedsAttention),
            (Some(&unsupported), true, TrackerStatus::NeedsAttention),
            (Some(&bootloader), true, TrackerStatus::NeedsAttention),
            (None, true, TrackerStatus::Offline),
            (Some(&ready), false, TrackerStatus::Unknown),
            (None, false, TrackerStatus::Unknown),
        ] {
            assert_eq!(
                TrackerStatus::of(device, hub_connected),
                want,
                "{device:?} hub_connected={hub_connected}"
            );
        }
    }
}
