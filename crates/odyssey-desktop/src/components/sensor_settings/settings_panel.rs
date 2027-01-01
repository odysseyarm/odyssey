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
    AnyElement, AsyncWindowContext, Context, Div, Entity, InteractiveElement as _, IntoElement,
    ParentElement as _, Render, SharedString, StatefulInteractiveElement as _, Styled as _,
    Subscription, Task, WeakEntity, Window, div, px,
};
use odyssey_hub_common::config::ExposureMode;
use odyssey_hub_common::device::Device;
use odyssey_hub_server::HubService;
use odyssey_protocol::v1::ShotDetectionMode;

use super::exposure_sliders::ExposureSliders;
use super::field_issue::{FieldIssue, visible_issue};
use super::general_config::{IMPACT_THRESHOLD_FIELD, SUPPRESS_FIELD, uses_threshold};
use super::number_field::{bind_text, limited_row, push_text, row};
use super::op_status::{NoHub, OpStatus, hub_failure, status_line};
use super::pag_sensor_panel::PagPanel;
use super::paj_sensor_panel::PajPanel;
use super::product_ids::SensorFamily;
use super::settings_form::{LoadTarget, SettingsForm, read_from_device, write_to_device};
use super::tracker_exposure::{ExposureSource, exposure_source};
use crate::components::ui::{self, Button, ButtonKind, button};
use crate::hub::HubHandle;
use crate::runtime;
use crate::theme::{PALETTE, Palette};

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
    exposure: ExposureSliders,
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
            exposure: ExposureSliders::new(cx),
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

    /// The rows for where the exposure comes from and what it is. They save on their own, because
    /// every tracker on the screen can share them. Empty for a device whose cameras have an
    /// exposure each, which are with their other settings.
    pub(crate) fn exposure(&self, p: &Palette, cx: &mut Context<Self>) -> Vec<AnyElement> {
        const TITLE: &str = "Exposure";
        let family = SensorFamily::for_product(self.target.device.product_id);
        if family != Some(SensorFamily::Pag) {
            return Vec::new();
        }
        let only = |note: &'static str, control: Div| {
            vec![ui::row(p, TITLE, Some(note.into()), control).into_any_element()]
        };
        if self.target.tunable_sensors().is_none() {
            return only(
                "Connect the tracker by USB or Bluetooth to change its exposure.",
                div(),
            );
        }
        let Some(source) = &self.source else {
            if !self.source_failed {
                return only("Reading…", div());
            }
            let again = self
                .action("exposure-reread", "Try again", ButtonKind::Secondary, p)
                .on_click(cx.listener(|this, _, _, _| this.reread_exposure()));
            return only("Couldn't read the exposure.", div().child(again));
        };
        let auto = source.mode == ExposureMode::Auto;
        let options: Vec<Button> = source
            .choices()
            .iter()
            .map(|&mode| {
                let (id, label) = match mode {
                    ExposureMode::Group => ("exposure-group", "Shared"),
                    ExposureMode::Fixed => ("exposure-tracker", "Custom"),
                    ExposureMode::Auto => ("exposure-auto", "Auto"),
                };
                self.action(id, label, ButtonKind::choice(mode == source.mode), p)
                    .on_click(cx.listener(move |this, _, _, _| {
                        this.send(SettingsOperation::ChooseSource(mode));
                    }))
            })
            .collect();
        let note = match (source.mode, source.shared_with(), source.unset_group()) {
            (_, _, Some(group)) => format!(
                "{} has no shared exposure yet. This tracker keeps its last one until you save one.",
                group.name
            ),
            (_, Some(group), None) => format!("Every tracker on {} uses it.", group.name),
            (ExposureMode::Auto, ..) => {
                "The camera adjusts itself. This can make tracking stutter.".into()
            }
            _ => "Only this tracker uses it.".into(),
        };
        let choice = if options.is_empty() {
            div()
        } else {
            ui::choices(p, options)
        };
        let mut rows = vec![ui::row(p, TITLE, Some(note.into()), choice).into_any_element()];
        rows.extend(self.exposure.rows(auto || self.form.loading, p, cx));

        let edited = !auto && self.exposure.edited(cx);
        // Values that nobody saved for the screen yet can be saved as they are.
        let can_save = edited || source.unset_group().is_some();
        if can_save || self.exposure_status != OpStatus::Idle {
            let save = source.shared_with().map_or_else(
                || "Save for this tracker".to_owned(),
                |group| format!("Save for every tracker on {}", group.name),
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
            let buttons = can_save.then(|| {
                div()
                    .flex()
                    .gap_2()
                    .children(edited.then(|| {
                        self.action("exposure-cancel", "Cancel", ButtonKind::Ghost, p)
                            .on_click(cx.listener(|this, _, _, _| this.show_exposure()))
                    }))
                    .child(
                        self.action("exposure-save", save, ButtonKind::Primary, p)
                            .on_click(cx.listener(|this, _, _, _| {
                                this.send(SettingsOperation::SaveExposure);
                            })),
                    )
            });
            rows.push(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap_3()
                    .px_5()
                    .py_3()
                    .child(div().flex_1().min_w(px(120.0)).child(status))
                    .children(buttons)
                    .into_any_element(),
            );
        }
        rows
    }

    /// Reads the exposure, each time the device's settings open. Values that were typed and not
    /// saved are gone then.
    pub(crate) fn show_exposure(&mut self) {
        self.exposure_shown = true;
        self.exposure_status = OpStatus::Idle;
        self.exposure.forget();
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
        rows: Vec<AnyElement>,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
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

    fn hub_service(cx: &Context<Self>) -> Option<HubService> {
        cx.global::<HubHandle>().0.read(cx).service()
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

    /// Chooses the shot detection mode. It takes effect with the other fields.
    fn shot_detection_mode(&self, p: &Palette, cx: &mut Context<Self>) -> impl IntoElement {
        let modes = self.form.shot_detection.as_ref();
        let selected = modes.map(|modes| modes.selected);
        let has = |mode| modes.is_some_and(|modes| modes.available.contains(&mode));
        let note = match selected {
            Some(ShotDetectionMode::Unknown(_)) => {
                "This tracker uses a mode that needs a newer Odyssey app."
            }
            Some(_) if !has(ShotDetectionMode::Smart) => "Smart needs newer tracker firmware.",
            _ => {
                "Smart is experimental. The tracker tells shots from other movement by itself and doesn't use the two values below. Try it with your gun before you rely on it."
            }
        };
        let buttons = [
            (ShotDetectionMode::Threshold, "shots-threshold", "Threshold"),
            (ShotDetectionMode::Smart, "shots-smart", "Smart"),
        ]
        .map(|(mode, id, label)| {
            let kind = ButtonKind::choice(selected == Some(mode));
            self.action(id, label, kind, p)
                .disabled(self.form.loading || !has(mode))
                .on_click(cx.listener(move |this, _, _, cx| {
                    if let Some(modes) = &mut this.form.shot_detection {
                        modes.selected = mode;
                        cx.notify();
                    }
                }))
        });
        let field = div()
            .flex()
            .flex_col()
            .gap_1()
            .child(ui::choices(p, buttons))
            .child(div().text_xs().text_color(p.fg_muted).child(note));
        row("Shot detection mode", field, p)
    }

    fn render_general(
        &self,
        issues: &[FieldIssue],
        show_issues: bool,
        palette: &Palette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let issue = |field: &str| visible_issue(issues, field, show_issues);
        let ignored = !uses_threshold(self.form.shot_detection.as_ref());
        div().flex().flex_col().gap_3().child(section(
            "Shot detection",
            palette,
            [
                self.shot_detection_mode(palette, cx).into_any_element(),
                limited_row(
                    IMPACT_THRESHOLD_FIELD,
                    &self.impact_threshold,
                    None,
                    issue(IMPACT_THRESHOLD_FIELD),
                    ignored,
                    palette,
                )
                .into_any_element(),
                limited_row(
                    SUPPRESS_FIELD,
                    &self.suppress_ms,
                    Some("milliseconds between shots".into()),
                    issue(SUPPRESS_FIELD),
                    ignored,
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
    ) -> AnyElement {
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
    rows: impl IntoIterator<Item = AnyElement>,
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
        let palette = &PALETTE;
        let tunable_sensors = self.target.tunable_sensors();
        let general_issues = self.form.general_issues();
        let has_invalid = self.form.has_invalid_input(tunable_sensors);
        let busy = self.form.loading;
        // Writes stay blocked on invalid input either way. Only the inline
        // markers wait for the first load.
        let show_issues = self.form.hydrated;

        ui::card(palette)
            .child(self.render_general(&general_issues, show_issues, palette, cx))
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
            let connected = this
                .update(cx, |this, cx| {
                    if !this.exposure_shown
                        || this.target.tunable_sensors() != Some(SensorFamily::Pag)
                    {
                        return None;
                    }
                    Some((SensorSettings::hub_service(cx)?, this.target.device.clone()))
                })
                .ok()?;
            let Some((service, device)) = connected else {
                return Some(());
            };
            let source =
                runtime::spawn(async move { exposure_source(&service, device).await }).await;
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
                    && (auto || !this.exposure.edited(cx))
                {
                    this.exposure.show(source.values(), window, cx);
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
                    Some(SensorSettings::hub_service(cx)?.device(this.target.device.uuid))
                })
                .ok()?;
            let changed = match device {
                Some(device) => runtime::spawn(async move { device.set_exposure_mode(mode).await })
                    .await
                    .map_err(eros::ErrorUnion::from)
                    .and_then(|changed| Ok(changed?)),
                None => Err(NoHub.into()),
            };
            this.update(cx, |this, cx| {
                this.form.loading = false;
                this.exposure_status = match changed {
                    Ok(()) => {
                        // Typed values can still become the tracker's own. Next to the shared
                        // ones, they would look like what every tracker uses.
                        if mode == ExposureMode::Group {
                            this.exposure.forget();
                        }
                        OpStatus::Done("Exposure choice saved".into())
                    }
                    Err(error) => {
                        tracing::warn!("Could not change where the exposure comes from: {error}");
                        hub_failure("change where the exposure comes from", &error)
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
                    let chosen = this.exposure.values(cx);
                    this.form.loading = true;
                    this.exposure_status = OpStatus::Busy("Saving the exposure…".into());
                    cx.notify();
                    let service = SensorSettings::hub_service(cx);
                    Some((service, this.target.device.clone(), source, chosen))
                })
                .ok()?;
            let Some((service, device, source, chosen)) = job else {
                return Some(());
            };
            let saved = match service {
                Some(service) => runtime::spawn(async move {
                    match source.shared_with() {
                        Some(group) => service
                            .set_group_exposure(group.id, chosen.into())
                            .await
                            .map_err(|error| error.to_string()),
                        None => source
                            .save_own(&service.device(device.uuid), chosen)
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
                        this.exposure.forget();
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
                    let service = SensorSettings::hub_service(cx);
                    let target = this.target.clone();
                    let job = this.form.start_load(&target, service, sensors_only);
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
                            .finish_write(hub_failure("read the settings", &error.into()));
                    }
                }
                cx.notify();
            })
            .ok()
        }
        SettingsOperation::Write(persist) => {
            let job = this
                .update_in(cx, |this, _, cx| {
                    let service = SensorSettings::hub_service(cx);
                    let target = this.target.clone();
                    let job = this.form.start_write(&target, service, persist);
                    cx.notify();
                    job
                })
                .ok()?;
            let Some(job) = job else {
                return Some(());
            };
            let status = runtime::spawn(write_to_device(job))
                .await
                .unwrap_or_else(|error| {
                    tracing::error!("writing settings task failed: {error}");
                    hub_failure("change the settings", &error.into())
                });
            this.update_in(cx, |this, _, cx| {
                this.form.finish_write(status);
                cx.notify();
            })
            .ok()
        }
    }
}

#[cfg(test)]
mod tests {
    use gpui::test::TestWindowExt as _;
    use gpui::{AppContext as _, TestAppContext, point};
    use odyssey_protocol::v1::ShotDetectionModes;

    use super::*;

    #[gpui::test]
    fn only_a_shot_detection_mode_that_the_tracker_has_can_be_chosen(cx: &mut TestAppContext) {
        const THRESHOLD: ShotDetectionMode = ShotDetectionMode::Threshold;
        const SMART: ShotDetectionMode = ShotDetectionMode::Smart;
        const LATER: ShotDetectionMode = ShotDetectionMode::Unknown(2);
        crate::test_app::start(cx);
        let device = crate::test_app::tracker([1; 6]);
        let panel = cx.add_window(|window, cx| SensorSettings::new(device, window, cx));
        let both = |selected: ShotDetectionMode| {
            ShotDetectionModes::from_saved(Some(selected.code()), [THRESHOLD, SMART])
        };
        let only = ShotDetectionModes::from_saved(None, [THRESHOLD]);
        let newer = ShotDetectionModes::from_saved(Some(2), [THRESHOLD, LATER]);
        for (before, loading, button, after) in [
            (Some(both(THRESHOLD)), false, "smart", Some(SMART)),
            (Some(both(SMART)), false, "threshold", Some(THRESHOLD)),
            (Some(both(THRESHOLD)), true, "smart", Some(THRESHOLD)),
            (Some(only), false, "smart", Some(THRESHOLD)),
            (Some(newer.clone()), false, "smart", Some(LATER)),
            (Some(newer), false, "threshold", Some(THRESHOLD)),
            (None, false, "smart", None),
        ] {
            panel
                .update(cx, |panel, _, cx| {
                    panel.form.shot_detection = before.clone();
                    panel.form.loading = loading;
                    cx.notify();
                })
                .expect("test window open");
            cx.update_window(panel.into(), |_, window, cx| {
                window.render_frame(cx);
                let id = SharedString::from(format!("sensor-shots-{button}-010101010101"));
                window.click_at(id, point(px(10.0), px(10.0)), cx);
            })
            .expect("test window open");
            cx.run_until_parked();
            let selected = panel
                .update(cx, |panel, _, _| {
                    let modes = panel.form.shot_detection.as_ref();
                    modes.map(|modes| modes.selected)
                })
                .expect("test window open");
            assert_eq!(selected, after, "{before:?}, loading: {loading}, {button}");
        }
    }
}
