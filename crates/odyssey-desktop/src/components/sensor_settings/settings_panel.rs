//! The exposure of one device, and its camera and shot detection settings.
//!
//! [`SensorSettings`] renders the general fields and the sensor panels, and [`SensorSettings::exposure`]
//! draws the exposure, which shows apart from them. Every load, save and defaults request goes
//! through one queue, so they happen one at a time.

use futures::StreamExt as _;
use futures::channel::mpsc::{UnboundedSender, unbounded};
use gpui::component::input::InputState;
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AsyncWindowContext, Context, Div, Entity, InteractiveElement as _, IntoElement,
    ParentElement as _, Render, SharedString, StatefulInteractiveElement as _, Styled as _,
    Subscription, Task, WeakEntity, Window, div, px,
};
use odyssey_hub_client::client::Client;
use odyssey_hub_common::device::Device;
use odyssey_hub_server_interface::ExposureMode;

use super::exposure_rows::{exposure_preset, exposure_rows};
use super::field_issue::{FieldIssue, visible_issue};
use super::general_config::{IMPACT_THRESHOLD_FIELD, SUPPRESS_FIELD};
use super::number_field::{bind_text, number_row, push_text, row};
use super::op_status::{OpStatus, rpc_failure, status_line};
use super::pag_sensor_panel::PagPanel;
use super::paj_sensor_panel::PajPanel;
use super::product_ids::SensorFamily;
use super::settings_form::{LoadTarget, SettingsForm, read_from_device, write_to_device};
use super::tracker_exposure::{ExposureSource, exposure_source};
use crate::components::ui::{self, Button, ButtonKind, button};
use crate::hub::HubHandle;
use crate::runtime;
use crate::theme::{Palette, RADIUS_SM, palette};

#[derive(Clone, Copy)]
enum SettingsOperation {
    Load,
    LoadSensors,
    /// Finds out where the exposure comes from.
    ReadSource,
    ChooseSource(ExposureMode),
    SaveExposure,
    Write(bool),
    RestoreDefaults,
}

/// The exposure, camera and shot detection settings of one device row.
pub(crate) struct SensorSettings {
    pub(super) form: SettingsForm,
    target: LoadTarget,
    /// Distinguishes this panel's element ids from other rows'.
    key: String,
    /// The device's settings show, so its exposure has to be known.
    exposure_shown: bool,
    /// The camera and shot detection fields show.
    is_open: bool,
    details_open: bool,
    detection_open: bool,
    /// Serializes all form operations so a queued reload cannot race a save or
    /// overwrite defaults that the user filled after requesting that reload.
    queue: UnboundedSender<SettingsOperation>,
    impact_threshold: Entity<InputState>,
    suppress_ms: Entity<InputState>,
    paj_near_field: PajPanel,
    paj_wide_field: PajPanel,
    pag: PagPanel,
    exposure: Entity<InputState>,
    gain: Entity<InputState>,
    source: Option<ExposureSource>,
    source_failed: bool,
    /// How the last change to the exposure or where it comes from went.
    exposure_status: OpStatus,
    exposure_details_open: bool,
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
            exposure_shown: false,
            is_open: false,
            details_open: false,
            detection_open: false,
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
            exposure: bind_text(window, cx, &mut subscriptions, |f| &mut f.exposure_us),
            gain: bind_text(window, cx, &mut subscriptions, |f| &mut f.gain),
            source: None,
            source_failed: false,
            exposure_status: OpStatus::Idle,
            exposure_details_open: false,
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
        if panels_appeared {
            self.source = None;
        }
        if self.is_open && panels_appeared {
            self.send(SettingsOperation::LoadSensors);
        } else if self.exposure_shown {
            self.send(SettingsOperation::ReadSource);
        }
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
        self.push_exposure(window, cx);
    }

    /// Moves the form's exposure and gain `step` rungs along the brightness scale. Empty or
    /// invalid fields start from the setting a tracker ships with.
    fn step_brightness(&mut self, step: isize, window: &mut Window, cx: &mut Context<Self>) {
        use crate::views::calibrate::manual::brightness::{LADDER, nearest};
        let exposure = self.form.exposure_us.trim().parse::<u16>();
        let gain = self.form.gain.trim().parse::<u8>();
        let next = nearest(exposure.unwrap_or(4000), gain.unwrap_or(4))
            .saturating_add_signed(step)
            .min(LADDER.len() - 1);
        let (exposure_us, gain) = LADDER[next];
        self.form.exposure_us = exposure_us.to_string();
        self.form.gain = gain.to_string();
        self.push_exposure(window, cx);
        cx.notify();
    }

    fn push_exposure(&self, window: &mut Window, cx: &mut Context<Self>) {
        push_text(&self.exposure, &self.form.exposure_us, window, cx);
        push_text(&self.gain, &self.form.gain, window, cx);
    }

    fn action(
        &self,
        name: &str,
        label: impl Into<SharedString>,
        kind: ButtonKind,
        p: &Palette,
    ) -> Button {
        button(
            SharedString::from(format!("sensor-{name}-{}", self.key)),
            label,
            kind,
            p,
        )
        .small()
        .disabled(self.form.loading)
    }

    /// Where the exposure and gain come from, and their values. Both have their own buttons,
    /// because every tracker on the screen can share them. `None` for a device whose cameras have
    /// an exposure each, which are with their other settings.
    pub(crate) fn exposure(&self, p: &Palette, cx: &mut Context<Self>) -> Option<Div> {
        let family = SensorFamily::for_product(self.target.device.product_id);
        if family != Some(SensorFamily::Pag) {
            return None;
        }
        let hint = |text: &'static str| div().text_xs().text_color(p.fg_muted).child(text);
        if self.target.tunable_sensors().is_none() {
            return Some(hint(
                "Connect the tracker by USB or Bluetooth to change its exposure.",
            ));
        }
        let Some(source) = &self.source else {
            return self.source_failed.then(|| {
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .child(hint("Couldn't read the exposure."))
                    .child(
                        self.action("exposure-reread", "Try again", ButtonKind::Secondary, p)
                            .on_click(cx.listener(|this, _, _, _| this.reread_exposure())),
                    )
            });
        };
        let auto = source.mode == ExposureMode::Auto;
        let choices: Vec<Button> = source
            .choices()
            .iter()
            .map(|&mode| {
                let kind = if mode == source.mode {
                    ButtonKind::Selected
                } else {
                    ButtonKind::Secondary
                };
                let (id, label) = match mode {
                    ExposureMode::Group => ("exposure-group", "Shared"),
                    ExposureMode::Fixed => ("exposure-tracker", "Custom"),
                    ExposureMode::Auto => ("exposure-auto", "Auto"),
                };
                self.action(id, label, kind, p)
                    .on_click(cx.listener(move |this, _, _, _| {
                        this.send(SettingsOperation::ChooseSource(mode));
                    }))
            })
            .collect();
        let choice = div()
            .flex()
            .flex_col()
            .gap_1p5()
            .child(div().flex().flex_wrap().gap_2().children(choices))
            .when(auto, |field| {
                field.child(ui::experimental(
                    p,
                    "Auto exposure can make tracking stutter.",
                ))
            });
        let step = |id: &str, label: &'static str, step: isize| {
            self.action(id, label, ButtonKind::Secondary, p).on_click(
                cx.listener(move |this, _, window, cx| this.step_brightness(step, window, cx)),
            )
        };
        let save = source.shared_with().map_or_else(
            || "Save for this tracker".to_owned(),
            |group| format!("Save for every tracker on {}", group.name),
        );
        let valid = exposure_preset(&self.form.exposure_us, &self.form.gain).is_ok();
        let tools = div()
            .flex()
            .flex_wrap()
            .gap_2()
            .child(step("dimmer", "Dimmer", -1))
            .child(step("brighter", "Brighter", 1))
            .child(
                self.action("exposure-save", save, ButtonKind::Secondary, p)
                    .disabled(self.form.loading || !valid)
                    .on_click(
                        cx.listener(|this, _, _, _| this.send(SettingsOperation::SaveExposure)),
                    ),
            );
        let status = status_line(
            &self.exposure_status,
            format!("exposure-details-{}", self.key),
            self.exposure_details_open,
            cx.listener(|this, _, _, cx| {
                this.exposure_details_open = !this.exposure_details_open;
                cx.notify();
            }),
            p,
        );
        let field = div()
            .flex()
            .flex_col()
            .gap_1p5()
            .when(!source.choices().is_empty(), |field| {
                field.child(row("Exposure mode", choice, p))
            })
            .child(exposure_rows(&self.exposure, &self.gain, true, auto, p, cx))
            .children(source.unset_group().map(|group| {
                let text = format!(
                    "{} has no shared exposure yet. This tracker keeps its last one until you save one.",
                    group.name
                );
                row("", div().text_xs().text_color(p.fg_muted).child(text), p)
            }))
            .when(!auto, |field| field.child(row("", tools, p)))
            .when(self.exposure_status != OpStatus::Idle, |field| {
                field.child(row("", status, p))
            });
        Some(field)
    }

    /// Reads the exposure, each time the device's settings open. Values that were typed and not
    /// saved are gone then.
    pub(crate) fn show_exposure(&mut self) {
        self.exposure_shown = true;
        self.exposure_status = OpStatus::Idle;
        self.form.forget_exposure();
        self.reread_exposure();
    }

    /// Reads the exposure again after the tracker moved.
    pub(crate) fn reread_exposure(&self) {
        self.send(SettingsOperation::ReadSource);
    }

    /// What counts as a marker, which rarely needs a change. A bad value opens it, because it
    /// blocks saving.
    fn detection(
        &self,
        name: &str,
        has_issue: bool,
        rows: Vec<gpui::AnyElement>,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let open = self.detection_open || has_issue;
        let hover = p.accent_ink;
        div()
            .flex()
            .flex_col()
            .gap_1p5()
            .child(
                div()
                    .id(SharedString::from(format!(
                        "sensor-detection-{name}-{}",
                        self.key
                    )))
                    .py_1()
                    .text_sm()
                    .text_color(p.fg)
                    .cursor_pointer()
                    .hover(move |style| style.text_color(hover))
                    .child(if open {
                        "▾ Marker detection"
                    } else {
                        "▸ Marker detection"
                    })
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.detection_open = !this.detection_open;
                        cx.notify();
                    })),
            )
            .when(open, |section| section.children(rows))
            .into_any_element()
    }

    /// Reads the camera and shot detection settings when they start to show.
    pub(crate) fn set_open(&mut self, open: bool) {
        self.is_open = open;
        if open {
            self.send(SettingsOperation::Load);
        }
    }

    fn hub_client(cx: &Context<Self>) -> Option<Client> {
        cx.global::<HubHandle>().0.read(cx).client()
    }

    /// Saving and trying come after the fields they send.
    fn render_actions(
        &self,
        busy: bool,
        has_invalid: bool,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let key = &self.key;
        let action = |name: &str,
                      label: &'static str,
                      kind: ButtonKind,
                      disabled: bool,
                      operation: SettingsOperation| {
            button(
                SharedString::from(format!("sensor-{name}-{key}")),
                label,
                kind,
                p,
            )
            .small()
            .disabled(disabled)
            .on_click(cx.listener(move |this, _, _, _| this.send(operation)))
        };
        div()
            .flex()
            .flex_col()
            .gap_2()
            .border_t_1()
            .border_color(p.line)
            .pt_3()
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .child(action(
                        "save",
                        "Save tracker settings",
                        ButtonKind::Primary,
                        busy || has_invalid,
                        SettingsOperation::Write(true),
                    ))
                    .child(action(
                        "try",
                        "Try without saving",
                        ButtonKind::Secondary,
                        busy || has_invalid,
                        SettingsOperation::Write(false),
                    ))
                    .child(action(
                        "reload",
                        "Reload settings",
                        ButtonKind::Secondary,
                        busy,
                        SettingsOperation::Load,
                    ))
                    .child(action(
                        "restore",
                        "Fill in defaults",
                        ButtonKind::Secondary,
                        busy,
                        SettingsOperation::RestoreDefaults,
                    )),
            )
            .child(div().text_xs().text_color(p.fg_muted).child(
                "Settings you try last until you turn the tracker off. Reload settings discards your changes and shows what the tracker is using.",
            ))
    }

    fn render_general(
        &self,
        issues: &[FieldIssue],
        show_issues: bool,
        palette: &Palette,
    ) -> impl IntoElement {
        let issue = |field: &str| visible_issue(issues, field, show_issues);
        div().flex().flex_col().gap_3().child(section(
            "Shot detection",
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
                .child(self.paj_near_field.render(
                    &self.form.paj_near_field,
                    show_issues,
                    |has_issue, rows| self.detection("near", has_issue, rows, palette, cx),
                    palette,
                ))
                .child(self.paj_wide_field.render(
                    &self.form.paj_wide_field,
                    show_issues,
                    |has_issue, rows| self.detection("wide", has_issue, rows, palette, cx),
                    palette,
                ))
                .into_any_element(),
            Some(SensorFamily::Pag) => self
                .pag
                .render(
                    &self.form.pag,
                    show_issues,
                    |has_issue, rows| self.detection("camera", has_issue, rows, palette, cx),
                    palette,
                )
                .into_any_element(),
            None => div()
                .flex()
                .flex_col()
                .gap_1()
                .border_t_1()
                .border_color(palette.line)
                .pt_2()
                .child(heading("Camera", palette))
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

        div()
            .p_3()
            .flex()
            .flex_col()
            .gap_3()
            .bg(palette.surface_alt)
            .rounded(px(RADIUS_SM))
            .child(self.render_general(&general_issues, show_issues, palette))
            .child(self.render_tuning(tunable_sensors, show_issues, palette, cx))
            .child(self.render_actions(busy, has_invalid, palette, cx))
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
        SettingsOperation::ReadSource => {
            let device = this
                .update(cx, |this, cx| {
                    if !this.exposure_shown
                        || this.target.tunable_sensors() != Some(SensorFamily::Pag)
                    {
                        return None;
                    }
                    Some(SensorSettings::hub_client(cx)?.device(this.target.device.clone()))
                })
                .ok()?;
            let Some(device) = device else {
                return Some(());
            };
            let source = runtime::spawn(async move { exposure_source(&device).await }).await;
            this.update_in(cx, |this, window, cx| {
                this.source = match source {
                    Ok(Ok(source)) => Some(source),
                    Ok(Err(error)) => {
                        tracing::warn!("Could not read where the exposure comes from: {error:#}");
                        None
                    }
                    Err(error) => {
                        tracing::error!("Reading where the exposure comes from failed: {error}");
                        None
                    }
                };
                this.source_failed = this.source.is_none();
                let auto = this
                    .source
                    .as_ref()
                    .is_some_and(|source| source.mode == ExposureMode::Auto);
                if let Some(source) = &this.source
                    && (auto || !this.form.exposure_edited())
                {
                    this.form.show_exposure(source.values());
                    this.push_exposure(window, cx);
                }
                cx.notify();
            })
            .ok()
        }
        SettingsOperation::ChooseSource(mode) => {
            let device = this
                .update(cx, |this, cx| {
                    this.form.loading = true;
                    this.exposure_status = OpStatus::Busy("Changing the exposure…".into());
                    cx.notify();
                    Some(SensorSettings::hub_client(cx)?.device(this.target.device.clone()))
                })
                .ok()?;
            let changed = match device {
                Some(device) => runtime::spawn(async move { device.set_exposure_mode(mode).await })
                    .await
                    .map_err(|error| error.to_string())
                    .and_then(|changed| changed.map_err(|error| error.to_string())),
                None => Err("not connected to the hub".into()),
            };
            this.update(cx, |this, cx| {
                this.form.loading = false;
                this.exposure_status = match changed {
                    Ok(()) => {
                        // Typed values can still become the tracker's own. Next to the shared
                        // ones, they would look like what every tracker uses.
                        if mode == ExposureMode::Group {
                            this.form.forget_exposure();
                        }
                        OpStatus::Done("Exposure choice saved".into())
                    }
                    Err(error) => {
                        tracing::warn!("Could not change where the exposure comes from: {error}");
                        rpc_failure("change where the exposure comes from", &error)
                    }
                };
                this.send(SettingsOperation::ReadSource);
                cx.notify();
            })
            .ok()
        }
        SettingsOperation::SaveExposure => {
            let job = this
                .update(cx, |this, cx| {
                    let source = this.source.clone()?;
                    let preset = exposure_preset(&this.form.exposure_us, &this.form.gain).ok()?;
                    this.form.loading = true;
                    this.exposure_status = OpStatus::Busy("Saving the exposure…".into());
                    cx.notify();
                    let client = SensorSettings::hub_client(cx);
                    Some((client, this.target.device.clone(), source, preset))
                })
                .ok()?;
            let Some((client, device, source, preset)) = job else {
                return Some(());
            };
            let saved = match client {
                Some(client) => runtime::spawn(async move {
                    match source.shared_with() {
                        Some(group) => client
                            .set_group_exposure(group.id, preset)
                            .await
                            .map_err(|error| error.to_string()),
                        None => source
                            .save_own(&client.device(device), preset)
                            .await
                            .map_err(|error| error.to_string()),
                    }
                })
                .await
                .unwrap_or_else(|error| Err(error.to_string())),
                None => Err("Odyssey isn't ready yet. Wait a moment and try again.".into()),
            };
            this.update(cx, |this, cx| {
                this.form.loading = false;
                this.exposure_status = match saved {
                    Ok(()) => {
                        this.form.forget_exposure();
                        OpStatus::Done("Exposure saved".into())
                    }
                    Err(error) => {
                        tracing::warn!("Could not save the exposure: {error}");
                        OpStatus::Failed {
                            summary: "Couldn't save the exposure.".into(),
                            detail: Some(error),
                        }
                    }
                };
                this.send(SettingsOperation::ReadSource);
                cx.notify();
            })
            .ok()
        }
        SettingsOperation::RestoreDefaults => this
            .update_in(cx, |this, window, cx| {
                this.form.restore_defaults(this.target.tunable_sensors());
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
                        this.send(SettingsOperation::ReadSource);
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
                cx.notify();
            })
            .ok()
        }
    }
}
