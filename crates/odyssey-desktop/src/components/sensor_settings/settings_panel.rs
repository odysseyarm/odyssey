//! The Device Settings disclosure of one device row.
//!
//! [`SensorSettings`] draws the general fields and the sensor panels and runs every load, save and
//! defaults request through one queue, so they happen one at a time.

use futures::StreamExt as _;
use futures::channel::mpsc::{UnboundedSender, unbounded};
use gpui::component::button::{Button, ButtonVariants as _};
use gpui::component::checkbox::Checkbox;
use gpui::component::input::InputState;
use gpui::component::{Disableable as _, Sizable as _};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AsyncWindowContext, Context, Entity, InteractiveElement as _, IntoElement, ParentElement as _,
    Render, SharedString, StatefulInteractiveElement as _, Styled as _, Subscription, Task,
    WeakEntity, Window, div, px,
};
use odyssey_hub_client::client::Client;
use odyssey_hub_common::device::Device;

use super::field_issue::{FieldIssue, visible_issue};
use super::general_config::{IMPACT_THRESHOLD_FIELD, SUPPRESS_FIELD};
use super::number_field::{bind_text, number_row, push_text};
use super::op_status::{rpc_failure, status_line};
use super::pag_sensor_panel::PagPanel;
use super::pag_state::{ExposureGain, pag_live};
use super::paj_sensor_panel::PajPanel;
use super::product_ids::SensorFamily;
use super::settings_form::{LoadTarget, SettingsForm, read_from_device, write_to_device};
use crate::hub::HubHandle;
use crate::runtime;
use crate::theme::{Palette, RADIUS_SM, palette};

#[derive(Clone, Copy)]
enum SettingsOperation {
    Load,
    LoadSensors,
    RefreshExposure,
    SetAutoExposure(bool),
    Write(bool),
    RestoreDefaults,
}

/// The "Device Settings" disclosure of one device row.
pub(crate) struct SensorSettings {
    pub(super) form: SettingsForm,
    target: LoadTarget,
    /// Distinguishes this panel's element ids from other rows'.
    key: String,
    is_open: bool,
    details_open: bool,
    /// Serializes all form operations so a queued reload cannot race a save or
    /// overwrite defaults that the user filled after requesting that reload.
    queue: UnboundedSender<SettingsOperation>,
    impact_threshold: Entity<InputState>,
    suppress_ms: Entity<InputState>,
    paj_near_field: PajPanel,
    paj_wide_field: PajPanel,
    pag: PagPanel,
    live: Option<ExposureGain>,
    /// Whether the tracker's auto exposure is on, or `None` when it can't say.
    auto_exposure: Option<bool>,
    /// Screen groups set exposure and gain, so the tracker settings leave them out.
    groups_own_exposure: bool,
    _subscriptions: Vec<Subscription>,
    _queue_task: Task<()>,
}

fn target_for(device: Device) -> LoadTarget {
    // General settings can use the control plane. Register access needs a live
    // events connection, whether it arrives over USB or Bluetooth.
    let can_tune_sensors = device.events_connected;
    LoadTarget {
        device,
        can_tune_sensors,
    }
}

impl SensorSettings {
    pub(crate) fn new(device: Device, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut subscriptions = Vec::new();
        let (queue, mut operations) = unbounded();
        let queue_task = cx.spawn_in(window, async move |this, cx| {
            while let Some(operation) = operations.next().await {
                if run_operation(&this, operation, cx).await.is_none() {
                    break;
                }
            }
        });
        let this = Self {
            form: SettingsForm::default(),
            key: hex::encode(device.uuid),
            target: target_for(device),
            is_open: false,
            details_open: false,
            queue,
            impact_threshold: bind_text(window, cx, &mut subscriptions, |f| {
                &mut f.impact_threshold
            }),
            suppress_ms: bind_text(window, cx, &mut subscriptions, |f| &mut f.suppress_ms),
            paj_near_field: PajPanel::new(
                "Near-field camera",
                |f| &mut f.paj_near_field,
                window,
                cx,
                &mut subscriptions,
            ),
            paj_wide_field: PajPanel::new(
                "Wide-field camera",
                |f| &mut f.paj_wide_field,
                window,
                cx,
                &mut subscriptions,
            ),
            pag: PagPanel::new(window, cx, &mut subscriptions),
            live: None,
            auto_exposure: None,
            groups_own_exposure: false,
            _subscriptions: subscriptions,
            _queue_task: queue_task,
        };
        // Dropdowns show the form's defaults from the first paint.
        this.push_all(window, cx);
        this
    }

    /// Follows the device as the hub reports it. Keeps the load target
    /// current, and fills the sensor panels as soon as they appear: they render
    /// empty until something loads them, and a form that was loaded before the
    /// events link came up never asked for them. Only the newly available
    /// sensors are loaded, so unsaved general edits survive.
    pub(crate) fn set_device(&mut self, device: Device, cx: &mut Context<Self>) {
        let target = target_for(device);
        if target == self.target {
            return;
        }
        let panels_appeared = target.can_tune_sensors
            && (!self.target.can_tune_sensors
                || self.target.device.product_id != target.device.product_id);
        self.target = target;
        self.live = None;
        self.auto_exposure = None;
        self.groups_own_exposure = false;
        if panels_appeared && self.is_open {
            self.send(SettingsOperation::LoadSensors);
        }
        cx.notify();
    }

    /// Moves the form's exposure and gain `step` rungs along the brightness scale. Empty or
    /// invalid fields start from the setting a tracker ships with.
    fn step_brightness(&mut self, step: isize, window: &mut Window, cx: &mut Context<Self>) {
        use crate::views::calibrate::manual::brightness::{LADDER, nearest};
        let exposure = self
            .form
            .pag
            .exposure_us
            .trim()
            .parse::<u16>()
            .unwrap_or(4000);
        let gain = self.form.pag.gain.trim().parse::<u8>().unwrap_or(4);
        let next = nearest(exposure, gain)
            .saturating_add_signed(step)
            .min(LADDER.len() - 1);
        let (exposure, gain) = LADDER[next];
        self.form.pag.exposure_us = exposure.to_string();
        self.form.pag.gain = gain.to_string();
        self.form.pag_force_current = true;
        self.pag.push(&self.form.pag, window, cx);
        cx.notify();
    }

    fn send(&self, operation: SettingsOperation) {
        // The queue task lives as long as `self`, so a failed send only means
        // the panel is being torn down.
        let _ = self.queue.unbounded_send(operation);
    }

    /// Shows the form's text in every widget after the form changed underneath
    /// them.
    fn push_all(&self, window: &mut Window, cx: &mut Context<Self>) {
        push_text(
            &self.impact_threshold,
            &self.form.impact_threshold,
            window,
            cx,
        );
        push_text(&self.suppress_ms, &self.form.suppress_ms, window, cx);
        self.paj_near_field
            .push(&self.form.paj_near_field, window, cx);
        self.paj_wide_field
            .push(&self.form.paj_wide_field, window, cx);
        self.pag.push(&self.form.pag, window, cx);
    }

    fn hub_client(cx: &Context<Self>) -> Option<Client> {
        cx.global::<HubHandle>().0.read(cx).client()
    }

    fn render_actions(
        &self,
        busy: bool,
        has_invalid: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let key = &self.key;
        let button = |name: &str, label: &'static str, tip: &'static str| {
            Button::new(SharedString::from(format!("sensor-{name}-{key}")))
                .label(label)
                .tooltip(tip)
                .small()
        };
        div()
            .flex()
            .items_center()
            .gap_2()
            .flex_wrap()
            .child(
                button(
                    "save",
                    "Save tracker settings",
                    "The tracker keeps these settings after you turn it off.",
                )
                .primary()
                .disabled(busy || has_invalid)
                .on_click(cx.listener(|this, _, _, _| {
                    this.send(SettingsOperation::Write(true));
                })),
            )
            .child(
                button(
                    "try",
                    "Try without saving",
                    "The tracker uses these settings until you turn it off.",
                )
                .outline()
                .disabled(busy || has_invalid)
                .on_click(cx.listener(|this, _, _, _| {
                    this.send(SettingsOperation::Write(false));
                })),
            )
            .child(
                button(
                    "reload",
                    "Reload settings",
                    "Discards your changes and shows the settings the tracker is using.",
                )
                .outline()
                .disabled(busy)
                .on_click(cx.listener(|this, _, _, _| this.send(SettingsOperation::Load))),
            )
            .child(
                button(
                    "restore",
                    "Fill in defaults",
                    "Replaces your changes with the default settings. To use them, select Try without saving or Save tracker settings.",
                )
                .outline()
                .disabled(busy)
                .on_click(cx.listener(|this, _, _, _| {
                    this.send(SettingsOperation::RestoreDefaults);
                })),
            )
    }

    fn render_general(
        &self,
        issues: &[FieldIssue],
        show_issues: bool,
        palette: &Palette,
    ) -> impl IntoElement {
        let issue = |field: &str| visible_issue(issues, field, show_issues);
        div().flex().flex_col().gap_3().child(section(
            "Impact detection",
            palette,
            [
                number_row(
                    IMPACT_THRESHOLD_FIELD,
                    &self.impact_threshold,
                    None,
                    issue(IMPACT_THRESHOLD_FIELD),
                    palette,
                )
                .into_any_element(),
                number_row(
                    SUPPRESS_FIELD,
                    &self.suppress_ms,
                    Some("milliseconds".into()),
                    issue(SUPPRESS_FIELD),
                    palette,
                )
                .into_any_element(),
            ],
        ))
    }

    /// The per-sensor panels, or a pointer to USB when register access is down.
    fn render_tuning(
        &self,
        sensors: Option<SensorFamily>,
        show_issues: bool,
        palette: &Palette,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        match sensors {
            Some(SensorFamily::Paj) => div()
                .flex()
                .flex_col()
                .gap_3()
                .child(
                    self.paj_near_field
                        .render(&self.form.paj_near_field, show_issues, palette),
                )
                .child(
                    self.paj_wide_field
                        .render(&self.form.paj_wide_field, show_issues, palette),
                )
                .into_any_element(),
            Some(SensorFamily::Pag) => {
                let label = self.live.map_or_else(
                    || "Live exposure and gain unavailable".to_owned(),
                    |live| {
                        format!(
                            "Last reading: {:.1} ms · Gain {} ({}×)",
                            f32::from(live.exposure_us) / 1000.0,
                            live.gain,
                            u16::from(live.gain) * 4
                        )
                    },
                );
                let own = self.groups_own_exposure;
                div().flex().flex_col().gap_2()
                    .when(self.auto_exposure.is_none() && !self.form.loading, |panel| {
                        panel.child("Auto exposure is unavailable on this tracker or could not be read.")
                    })
                    .children(self.auto_exposure.map(|enabled| {
                        div().flex().flex_col().gap_2()
                            .child(Checkbox::new(SharedString::from(format!("sensor-auto-exposure-{}", self.key)))
                                .label("Auto exposure")
                                .checked(enabled)
                                .disabled(self.form.loading)
                                .on_click(cx.listener(|this, checked, _, _| {
                                    this.send(SettingsOperation::SetAutoExposure(*checked));
                                })))
                            .child(crate::components::ui::experimental(
                                palette,
                                "Auto exposure can make tracking stutter. Turning it on releases the active screen group. Each tracker saves this choice. To switch back, select From group under Exposure on the Screens page.",
                            ))
                    }))
                    .child(self.pag.render(&self.form.pag, show_issues, own, palette))
                    .when(!own, |panel| panel.child(div().flex().items_center().flex_wrap().gap_2().text_sm()
                        .child(label)
                        .child(Button::new(SharedString::from(format!("sensor-refresh-{}", self.key)))
                            .label("Refresh reading")
                            .small().outline().disabled(self.form.loading)
                            .on_click(cx.listener(|this, _, _, _| this.send(SettingsOperation::RefreshExposure))))
                        .child(Button::new(SharedString::from(format!("sensor-dimmer-{}", self.key)))
                            .label("Dimmer")
                            .tooltip("Step exposure and gain along one brightness scale. Try or save them when you're ready.")
                            .small().outline().disabled(self.form.loading)
                            .on_click(cx.listener(|this, _, window, cx| this.step_brightness(-1, window, cx))))
                        .child(Button::new(SharedString::from(format!("sensor-brighter-{}", self.key)))
                            .label("Brighter")
                            .tooltip("Step exposure and gain along one brightness scale. Try or save them when you're ready.")
                            .small().outline().disabled(self.form.loading)
                            .on_click(cx.listener(|this, _, window, cx| this.step_brightness(1, window, cx))))
                        .child(Button::new(SharedString::from(format!("sensor-use-current-{}", self.key)))
                            .label("Use current values")
                            .tooltip("Copy exposure and gain into the fields. Try or save them when you're ready.")
                            .small().outline().disabled(self.form.loading || self.live.is_none())
                            .on_click(cx.listener(|this, _, window, cx| {
                                let Some(live) = this.live else { return };
                                this.form.pag.exposure_us = live.exposure_us.to_string();
                                this.form.pag.gain = live.gain.to_string();
                                this.form.pag_force_current = true;
                                this.pag.push(&this.form.pag, window, cx);
                                cx.notify();
                            })))))
                    .into_any_element()
            }
            None => div()
                .flex()
                .flex_col()
                .gap_1()
                .border_t_1()
                .border_color(palette.line)
                .pt_2()
                .child(heading("Camera settings", palette))
                .child(div().text_xs().text_color(palette.fg_muted).child(
                    "Connect the tracker by USB or Bluetooth to change camera settings. \
                     Then press Reload settings.",
                ))
                .into_any_element(),
        }
    }
}

fn heading(text: &'static str, palette: &Palette) -> impl IntoElement {
    div()
        .text_sm()
        .font_weight(gpui::FontWeight::SEMIBOLD)
        .text_color(palette.fg_strong)
        .child(text)
}

fn section(
    title: &'static str,
    palette: &Palette,
    rows: impl IntoIterator<Item = gpui::AnyElement>,
) -> impl IntoElement {
    div()
        .flex()
        .flex_col()
        .gap_2()
        .child(heading(title, palette))
        .child(div().flex().flex_col().gap_1p5().children(rows))
}

impl Render for SensorSettings {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let device = &self.target.device;
        let has_control = device.control;
        let has_events = device.events_connected;
        let family = SensorFamily::for_product(device.product_id);
        if family.is_none() || !(has_control || has_events) {
            return div();
        }
        let palette = &palette(cx);
        let tunable_sensors = self.target.tunable_sensors();
        let general_issues = self.form.general_issues();
        let has_invalid = self.form.has_invalid_input(tunable_sensors);
        let busy = self.form.loading;
        // Writes stay blocked on invalid input either way. Only the inline
        // markers wait for the first load.
        let show_issues = self.form.hydrated;

        let summary = div()
            .id(SharedString::from(format!(
                "sensor-settings-toggle-{}",
                self.key
            )))
            .text_sm()
            .font_weight(gpui::FontWeight::MEDIUM)
            .text_color(palette.fg)
            .cursor_pointer()
            .hover(|style| style.text_color(palette.accent_ink))
            .child(if self.is_open {
                "▾ Hide camera and shot detection"
            } else {
                "▸ Camera and shot detection"
            })
            .on_click(cx.listener(|this, _, _, cx| {
                this.is_open = !this.is_open;
                if this.is_open {
                    this.send(SettingsOperation::Load);
                }
                cx.notify();
            }));

        div()
            .when(self.is_open, |panel| {
                panel.on_mouse_down_out(cx.listener(|this, _, _, cx| {
                    this.is_open = false;
                    cx.notify();
                }))
            })
            .mt_2()
            .child(summary)
            .when(self.is_open, |this| {
                this.child(
                    div()
                        .mt_2()
                        .p_3()
                        .flex()
                        .flex_col()
                        .gap_3()
                        .bg(palette.surface_alt)
                        .rounded(px(RADIUS_SM))
                        .child(self.render_actions(busy, has_invalid, cx))
                        .child(self.render_general(&general_issues, show_issues, palette))
                        .child(self.render_tuning(tunable_sensors, show_issues, palette, cx)),
                )
            })
            .child(status_line(
                &self.form.status,
                format!("sensor-details-{}", self.key),
                self.details_open,
                cx.listener(|this, _, _, cx| {
                    this.details_open = !this.details_open;
                    cx.notify();
                }),
                palette,
            ))
    }
}

/// Runs one queued operation to completion. `None` when the panel is gone.
async fn run_operation(
    this: &WeakEntity<SensorSettings>,
    operation: SettingsOperation,
    cx: &mut AsyncWindowContext,
) -> Option<()> {
    match operation {
        SettingsOperation::SetAutoExposure(enabled) => {
            let client = this
                .update(cx, |this, cx| {
                    SensorSettings::hub_client(cx)
                        .map(|client| client.device(this.target.device.clone()))
                })
                .ok()?;
            let Some(client) = client else {
                return Some(());
            };
            let result =
                runtime::spawn(async move { client.set_auto_exposure(enabled).await }).await;
            this.update(cx, |this, cx| {
                this.form.status = match result {
                    Ok(Ok(())) => {
                        this.auto_exposure = Some(enabled);
                        this.send(SettingsOperation::RefreshExposure);
                        super::op_status::OpStatus::Done(
                            "Select Save tracker settings to keep this change.".into(),
                        )
                    }
                    Ok(Err(error)) => rpc_failure("change auto exposure", &error),
                    Err(error) => rpc_failure("change auto exposure", &error),
                };
                cx.notify();
            })
            .ok()
        }
        SettingsOperation::RefreshExposure => {
            let device = this
                .update(cx, |this, cx| {
                    if !this.is_open || this.target.tunable_sensors() != Some(SensorFamily::Pag) {
                        return None;
                    }
                    Some(SensorSettings::hub_client(cx)?.device(this.target.device.clone()))
                })
                .ok()?;
            let Some(device) = device else {
                return Some(());
            };
            let (own, live, auto) = runtime::spawn(async move {
                let (own, auto) =
                    tokio::join!(groups_own_exposure(&device), device.auto_exposure());
                let live = if own {
                    None
                } else {
                    pag_live(&device).await.ok()
                };
                (own, live, auto.ok())
            })
            .await
            .unwrap_or_default();
            this.update(cx, |this, cx| {
                this.groups_own_exposure = own;
                this.live = live;
                this.auto_exposure = auto;
                cx.notify();
            })
            .ok()
        }
        SettingsOperation::RestoreDefaults => this
            .update_in(cx, |this, window, cx| {
                this.form
                    .restore_defaults(this.target.tunable_sensors(), this.groups_own_exposure);
                this.push_all(window, cx);
                cx.notify();
            })
            .ok(),
        SettingsOperation::Load | SettingsOperation::LoadSensors => {
            let sensors_only = matches!(operation, SettingsOperation::LoadSensors);
            let job = this
                .update_in(cx, |this, _, cx| {
                    let client = SensorSettings::hub_client(cx);
                    let target = this.target.clone();
                    let job = this.form.start_load(&target, client, sensors_only);
                    cx.notify();
                    job
                })
                .ok()?;
            let outcome = runtime::spawn(read_from_device(job)).await;
            this.update_in(cx, |this, window, cx| {
                match outcome {
                    Ok(outcome) => {
                        this.form.finish_load(outcome);
                        this.push_all(window, cx);
                        this.send(SettingsOperation::RefreshExposure);
                    }
                    Err(error) => {
                        tracing::error!("reading settings task failed: {error}");
                        this.form
                            .finish_write(rpc_failure("read the settings", &error), None);
                    }
                }
                cx.notify();
            })
            .ok()
        }
        SettingsOperation::Write(persist) => {
            let job = this
                .update_in(cx, |this, _, cx| {
                    let client = SensorSettings::hub_client(cx);
                    let target = this.target.clone();
                    let job = this.form.start_write(&target, client, persist);
                    cx.notify();
                    job
                })
                .ok()?;
            let Some(job) = job else {
                return Some(());
            };
            let written = job.pag_values();
            let status = runtime::spawn(write_to_device(job))
                .await
                .unwrap_or_else(|error| {
                    tracing::error!("writing settings task failed: {error}");
                    rpc_failure("change the settings", &error)
                });
            this.update_in(cx, |this, _, cx| {
                this.form.finish_write(status, written);
                if written.is_some() {
                    this.send(SettingsOperation::RefreshExposure);
                }
                cx.notify();
            })
            .ok()
        }
    }
}

/// Whether screen groups set this tracker's exposure and gain: it supports them and one is in use.
/// A tracker that can't say, such as one on old firmware, keeps its own exposure fields.
async fn groups_own_exposure(device: &odyssey_hub_client::client::DeviceClient) -> bool {
    let Ok(mut updates) = device.subscribe_screen_groups().await else {
        return false;
    };
    matches!(
        tokio::time::timeout(std::time::Duration::from_secs(2), updates.next()).await,
        Ok(Some(Ok(reply)))
            if reply.presets_supported
                && reply.exposure_mode == odyssey_hub_server_interface::ExposureMode::Group as i32
                && reply
                    .groups
                    .iter()
                    .any(|group| Some(group.id) == reply.active_group && group.preset.is_some())
    )
}
