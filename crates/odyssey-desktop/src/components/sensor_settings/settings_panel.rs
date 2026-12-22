//! The Device Settings disclosure of one device row.
//!
//! [`SensorSettings`] draws the general fields and the sensor panels and runs every load, save and
//! defaults request through one queue, so they happen one at a time.

use futures::StreamExt as _;
use futures::channel::mpsc::{UnboundedSender, unbounded};
use gpui::component::input::InputState;
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AsyncWindowContext, Context, Div, Entity, EventEmitter, InteractiveElement as _, IntoElement,
    ParentElement as _, Render, SharedString, StatefulInteractiveElement as _, Styled as _,
    Subscription, Task, WeakEntity, Window, div, px,
};
use odyssey_hub_client::client::Client;
use odyssey_hub_common::device::Device;
use odyssey_hub_server_interface::ExposureMode;

use super::field_issue::{FieldIssue, visible_issue};
use super::general_config::{IMPACT_THRESHOLD_FIELD, SUPPRESS_FIELD};
use super::number_field::{bind_text, number_row, push_text, row};
use super::op_status::{OpStatus, rpc_failure, status_line};
use super::pag_sensor_panel::PagPanel;
use super::paj_sensor_panel::PajPanel;
use super::product_ids::SensorFamily;
use super::settings_form::{LoadTarget, SettingsForm, read_from_device, write_to_device};
use super::tracker_exposure::{ExposureGain, ExposureSource, exposure_source, mode_name};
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
    Write(bool),
    RestoreDefaults,
}

/// Asks for the Screens page, which holds the exposure of each screen group.
pub(crate) struct OpenScreens;

impl EventEmitter<OpenScreens> for SensorSettings {}

/// The "Camera and shot detection" disclosure of one device row.
pub(crate) struct SensorSettings {
    pub(super) form: SettingsForm,
    target: LoadTarget,
    /// Distinguishes this panel's element ids from other rows'.
    key: String,
    is_open: bool,
    details_open: bool,
    advanced_open: bool,
    /// Serializes all form operations so a queued reload cannot race a save or
    /// overwrite defaults that the user filled after requesting that reload.
    queue: UnboundedSender<SettingsOperation>,
    impact_threshold: Entity<InputState>,
    suppress_ms: Entity<InputState>,
    paj_near_field: PajPanel,
    paj_wide_field: PajPanel,
    pag: PagPanel,
    source: Option<ExposureSource>,
    source_failed: bool,
    /// Why the last choice of where the exposure comes from didn't apply.
    choice_error: Option<String>,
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
            advanced_open: false,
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
            source: None,
            source_failed: false,
            choice_error: None,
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
        if self.is_open {
            self.send(if panels_appeared {
                SettingsOperation::LoadSensors
            } else {
                SettingsOperation::ReadSource
            });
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
    }

    /// Moves the form's exposure and gain `step` rungs along the brightness scale. Empty or
    /// invalid fields start from the setting a tracker ships with.
    fn step_brightness(&mut self, step: isize, window: &mut Window, cx: &mut Context<Self>) {
        use crate::views::calibrate::manual::brightness::{LADDER, nearest};
        let exposure = self.form.pag.exposure_us.trim().parse::<u16>();
        let gain = self.form.pag.gain.trim().parse::<u8>();
        let next = nearest(exposure.unwrap_or(4000), gain.unwrap_or(4))
            .saturating_add_signed(step)
            .min(LADDER.len() - 1);
        let (exposure_us, gain) = LADDER[next];
        self.fill_exposure(ExposureGain { exposure_us, gain }, window, cx);
    }

    fn fill_exposure(&mut self, values: ExposureGain, window: &mut Window, cx: &mut Context<Self>) {
        self.form.pag.exposure_us = values.exposure_us.to_string();
        self.form.pag.gain = values.gain.to_string();
        self.form.edited = true;
        self.pag.push(&self.form.pag, window, cx);
        cx.notify();
    }

    fn action(&self, name: &str, label: &'static str, kind: ButtonKind, p: &Palette) -> Button {
        button(
            SharedString::from(format!("sensor-{name}-{}", self.key)),
            label,
            kind,
            p,
        )
        .small()
        .disabled(self.form.loading)
    }

    /// Where the exposure and gain come from. A choice applies and is saved at once, so it needs
    /// none of the buttons that save the fields.
    fn exposure_choice(&self, p: &Palette, cx: &mut Context<Self>) -> Div {
        let note = |text: String| div().text_xs().text_color(p.fg_muted).child(text);
        let Some(source) = &self.source else {
            return div().when(self.source_failed, |choice| {
                choice.child(note(
                    "Couldn't read where the exposure comes from. Select Reload settings to try again."
                        .into(),
                ))
            });
        };
        let choices = source.choices();
        if choices.is_empty() {
            return div();
        }
        let live = format!("{} µs · Gain {}", source.live.exposure_us, source.live.gain);
        let about = match (source.mode, &source.group) {
            (ExposureMode::Group, Some((name, true))) => {
                format!("{name} sets them: {live}.")
            }
            (ExposureMode::Group, Some((name, false))) => {
                format!("No exposure is saved for {name} yet, so the tracker uses its own: {live}.")
            }
            (ExposureMode::Group, None) => {
                format!("The tracker uses its own until it follows a screen group: {live}.")
            }
            (ExposureMode::Auto, _) => {
                format!("The tracker adjusts them itself: {live} when last read.")
            }
            (ExposureMode::Fixed, _) => "The tracker uses the values below.".into(),
        };
        let buttons = choices.iter().map(|&mode| {
            let kind = if mode == source.mode {
                ButtonKind::Selected
            } else {
                ButtonKind::Secondary
            };
            let id = match mode {
                ExposureMode::Group => "exposure-group",
                ExposureMode::Fixed => "exposure-tracker",
                ExposureMode::Auto => "exposure-auto",
            };
            self.action(id, mode_name(mode), kind, p)
                .on_click(cx.listener(move |this, _, _, _| {
                    this.send(SettingsOperation::ChooseSource(mode));
                }))
        });
        let field = div()
            .flex()
            .flex_col()
            .gap_1p5()
            .child(div().flex().flex_wrap().gap_2().children(buttons))
            .children(self.choice_error.clone().map(|error| {
                // Beside the choice, because the panel's status line can be out of view.
                div().text_xs().text_color(p.danger_ink).child(error)
            }))
            .child(note(about))
            .when(source.mode == ExposureMode::Auto, |field| {
                field.child(ui::experimental(
                    p,
                    "Auto exposure can make tracking stutter.",
                ))
            })
            .when(source.mode == ExposureMode::Group, |field| {
                field.child(
                    div().flex().child(
                        self.action("screens", "Open screen groups", ButtonKind::Ghost, p)
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(OpenScreens))),
                    ),
                )
            });
        div().py_1().child(row("Exposure and gain", field, p))
    }

    /// Whether the fields for the tracker's own exposure and gain show.
    fn shows_own_exposure(&self) -> bool {
        self.source
            .as_ref()
            .map_or(self.source_failed, ExposureSource::shows_own)
    }

    /// Quick changes to the exposure and gain.
    fn exposure_tools(&self, p: &Palette, cx: &mut Context<Self>) -> Div {
        let step = |id: &str, label: &'static str, step: isize| {
            self.action(id, label, ButtonKind::Secondary, p).on_click(
                cx.listener(move |this, _, window, cx| this.step_brightness(step, window, cx)),
            )
        };
        div()
            .flex()
            .flex_wrap()
            .gap_2()
            .child(step("dimmer", "Dimmer", -1))
            .child(step("brighter", "Brighter", 1))
    }

    /// Settings that rarely need a change. A bad value opens them, because it blocks saving.
    fn advanced(
        &self,
        name: &str,
        has_issue: bool,
        rows: Vec<gpui::AnyElement>,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let open = self.advanced_open || has_issue;
        let hover = p.accent_ink;
        div()
            .flex()
            .flex_col()
            .gap_1p5()
            .child(
                div()
                    .id(SharedString::from(format!(
                        "sensor-advanced-{name}-{}",
                        self.key
                    )))
                    .py_1()
                    .text_sm()
                    .text_color(p.fg)
                    .cursor_pointer()
                    .hover(move |style| style.text_color(hover))
                    .child(if open {
                        "▾ Hide advanced"
                    } else {
                        "▸ Advanced"
                    })
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.advanced_open = !this.advanced_open;
                        cx.notify();
                    })),
            )
            .when(open, |section| section.children(rows))
            .into_any_element()
    }

    /// Opens the panel for a link from another page.
    pub(crate) fn open(&mut self, cx: &mut Context<Self>) {
        self.is_open = true;
        self.send(SettingsOperation::Load);
        cx.notify();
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
                    |has_issue, rows| self.advanced("near", has_issue, rows, palette, cx),
                    palette,
                ))
                .child(self.paj_wide_field.render(
                    &self.form.paj_wide_field,
                    show_issues,
                    |has_issue, rows| self.advanced("wide", has_issue, rows, palette, cx),
                    palette,
                ))
                .into_any_element(),
            Some(SensorFamily::Pag) => {
                let choice = self.exposure_choice(palette, cx);
                let own_exposure = self
                    .shows_own_exposure()
                    .then(|| self.exposure_tools(palette, cx));
                self.pag
                    .render(
                        &self.form.pag,
                        show_issues,
                        choice,
                        own_exposure,
                        |has_issue, rows| self.advanced("camera", has_issue, rows, palette, cx),
                        palette,
                    )
                    .into_any_element()
            }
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
                // Clicking elsewhere closes the panel, but never throws away what was typed.
                panel.on_mouse_down_out(cx.listener(|this, _, _, cx| {
                    if !this.form.edited {
                        this.is_open = false;
                        cx.notify();
                    }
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
                        .child(self.render_general(&general_issues, show_issues, palette))
                        .child(self.render_tuning(tunable_sensors, show_issues, palette, cx))
                        .child(self.render_actions(busy, has_invalid, palette, cx)),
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
        SettingsOperation::ReadSource => {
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
                if !this.shows_own_exposure() {
                    this.form.discard_own_exposure();
                    this.pag.push(&this.form.pag, window, cx);
                }
                cx.notify();
            })
            .ok()
        }
        SettingsOperation::ChooseSource(mode) => {
            let device = this
                .update(cx, |this, cx| {
                    this.form.loading = true;
                    this.form.status = OpStatus::Busy("Changing the exposure…".into());
                    this.choice_error = None;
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
                this.form.status = match changed {
                    Ok(()) => OpStatus::Done("Exposure choice saved".into()),
                    Err(error) => {
                        tracing::warn!("Could not change where the exposure comes from: {error}");
                        let failure = rpc_failure("change where the exposure comes from", &error);
                        if let OpStatus::Failed { summary, .. } = &failure {
                            this.choice_error = Some(summary.clone());
                        }
                        failure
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
                if !this.shows_own_exposure() {
                    this.form.discard_own_exposure();
                }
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
                    this.choice_error = None;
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
