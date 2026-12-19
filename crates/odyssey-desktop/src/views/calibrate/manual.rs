mod hold;

use futures::StreamExt as _;
use gpui::component::input::{Input, InputState};
use gpui::{
    App, AppContext as _, Context, Entity, InteractiveElement as _, IntoElement,
    ParentElement as _, Render, StatefulInteractiveElement as _, Styled as _, Task, Window, div,
    px,
};
use nalgebra::Point2;
use odyssey_autocalib::manual::{self, Fit};
use odyssey_hub_common::config::{self, MonitorKey};
use odyssey_hub_common::device::Device;
use tokio::sync::{mpsc, watch};
use tokio_util::task::AbortOnDropHandle;

use self::hold::{Hold, MAX_GAP};
use crate::components::screen_picker::ScreenPicker;
use crate::components::sight_offset::sight_offset;
use crate::components::ui::{AlertKind, ButtonKind, alert, button, card, card_title, page};
use crate::hub::{Hub, HubHandle};
use crate::runtime;
use crate::theme::{MOTION_FEEDBACK, palette};
use crate::ui_state::UiStateWriter;
use crate::views::calibrate::automatic::pattern_window::{
    self, PatternDisplay, PatternEvent, PatternLoss, PatternMode,
};
use crate::views::calibrate::automatic::screens::{SCREEN_COUNT, screen_label};
use crate::views::device_label_in;
use crate::workspace::{Alignment, Workspace, WorkspaceHandle};

struct Session {
    device: Device,
    display: MonitorKey,
    size_m: [f64; 2],
    index: usize,
    fit: Option<Fit>,
}

pub(crate) struct ManualView {
    hub: Entity<Hub>,
    workspace: Entity<Workspace>,
    picker: Entity<ScreenPicker>,
    width: Entity<InputState>,
    screen_id: u8,
    session: Option<Session>,
    pattern: Option<PatternDisplay>,
    placing: bool,
    saving: bool,
    /// Calibrates only the tracker's sight offset against the display's saved calibration.
    sight_only: bool,
    error: Option<String>,
    marker_light: Option<AbortOnDropHandle<()>>,
    capture: Option<Task<()>>,
    events: Option<Task<()>>,
}

impl ManualView {
    pub(crate) fn new(sight_only: bool, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let hub = cx.global::<HubHandle>().0.clone();
        let workspace = cx.global::<WorkspaceHandle>().0.clone();
        let monitors = workspace.read(cx).monitors.clone();
        let picker =
            cx.new(|cx| ScreenPicker::new(monitors.clone(), |p| card_title(p, "Display"), cx));
        let width = cx.new(|cx| InputState::new(window, cx).placeholder("Width in mm"));
        let screen_id = monitors
            .read(cx)
            .selected_key()
            .and_then(|key| workspace.read(cx).calibrations.get(&key).copied())
            .unwrap_or(0);
        cx.observe(&monitors, |this, monitors, cx| {
            if this.session.is_none() {
                this.screen_id = monitors
                    .read(cx)
                    .selected_key()
                    .and_then(|key| this.workspace.read(cx).calibrations.get(&key).copied())
                    .unwrap_or(0);
                cx.notify();
            }
        })
        .detach();
        cx.observe(&workspace, |_, _, cx| cx.notify()).detach();
        cx.observe(&hub, |_, _, cx| cx.notify()).detach();
        cx.on_release(Self::close_pattern).detach();
        Self {
            hub,
            workspace,
            picker,
            width,
            screen_id,
            session: None,
            pattern: None,
            placing: false,
            saving: false,
            sight_only,
            error: None,
            marker_light: None,
            capture: None,
            events: None,
        }
    }

    fn selected<'a>(&self, cx: &'a App) -> Option<&'a Device> {
        let uuid = self.workspace.read(cx).selected_device?;
        self.hub
            .read(cx)
            .devices
            .iter()
            .find(|d| d.uuid == uuid && d.events_connected)
    }

    fn start(&mut self, cx: &mut Context<Self>) {
        cx.notify();
        let Some(device) = self.selected(cx).cloned() else {
            self.error = Some("Select a connected tracker.".into());
            return;
        };
        let Some(client) = self.hub.read(cx).client() else {
            self.error = Some("Reconnect the tracker and try again.".into());
            return;
        };
        let monitors = self.workspace.read(cx).monitors.read(cx);
        let (Some(key), Some(display)) = (monitors.selected_key(), monitors.selected_display(cx))
        else {
            self.error = Some("Select a connected display.".into());
            return;
        };
        let aspect = f64::from(key.width) / f64::from(key.height);
        let size_m = if self.sight_only {
            let Some(&id) = self.workspace.read(cx).calibrations.get(&key) else {
                self.error = Some("Calibrate this display first.".into());
                return;
            };
            self.screen_id = id;
            [0.0; 2]
        } else {
            let width = self.width.read(cx).value().trim().parse::<f64>().ok();
            let Some(width) = width.filter(|w| (100.0..=10_000.0).contains(w)) else {
                self.error = Some(
                    "Enter the visible picture width in millimeters, from 100 to 10,000.".into(),
                );
                return;
            };
            [width * 0.001, width * 0.001 / aspect]
        };
        let (tx, mut rx) = mpsc::unbounded_channel();
        let Some(pattern) = pattern_window::open(
            display,
            (key.width, key.height),
            odyssey_autocalib::pattern::Pattern::new(aspect),
            if self.sight_only {
                PatternMode::ManualAim {
                    index: 0,
                    sight_only: true,
                    status: "Aim at the dot".into(),
                    progress: 0.0,
                }
            } else {
                PatternMode::ManualPlacement
            },
            tx,
            cx,
        ) else {
            self.error = Some("Could not open the target on the selected display.".into());
            return;
        };
        let id = self.screen_id;
        self.marker_light = Some(AbortOnDropHandle::new(runtime::spawn(async move {
            match client.hold_markers(id).await {
                Ok(_hold) => std::future::pending::<()>().await,
                Err(error) => tracing::warn!(%error, "Could not light the marker board"),
            }
        })));
        self.events = Some(cx.spawn(async move |this, cx| {
            while let Some(event) = rx.recv().await {
            if this.update(cx, |this, cx| match event {
                PatternEvent::Capture => this.start_aiming(cx),
                PatternEvent::Lost(loss) => {
                    this.reset(cx);
                    if loss == PatternLoss::WrongMonitor {
                        this.error = Some("The target opened on another display. Check window placement and try again.".into());
                    }
                }
                PatternEvent::Nudge(_) => {}
            }).is_err() {
                break;
            }
            }
        }));
        self.pattern = Some(pattern);
        self.placing = !self.sight_only;
        self.error = None;
        self.session = Some(Session {
            device,
            display: key,
            size_m,
            index: 0,
            fit: None,
        });
        if self.sight_only {
            self.start_aiming(cx);
        }
    }

    fn start_aiming(&mut self, cx: &mut Context<Self>) {
        let Some(pattern) = &self.pattern else { return };
        if self.capture.is_some() {
            return;
        }
        let ticks = if self.sight_only {
            manual::TICKS
        } else if let Some(positions) = pattern.marker_positions(cx) {
            positions
        } else {
            self.error = Some("Check the marker layout on the selected display.".into());
            cx.notify();
            return;
        };
        cx.notify();
        self.error = None;
        self.placing = false;
        let Some(session) = &self.session else { return };
        let Some(client) = self.hub.read(cx).client() else {
            self.reset(cx);
            self.error = Some("Reconnect the tracker and try again.".into());
            return;
        };
        let tracker = client.device(session.device.clone());
        let (sight_only, id, size_m) = (self.sight_only, self.screen_id, session.size_m);
        let (tx, mut rx) = watch::channel((0, "Aim at the dot", 0.0));
        let pending = AbortOnDropHandle::new(runtime::spawn(async move {
            let screen = if sight_only {
                Some(
                    config::screen_calibrations_async()
                        .await
                        .calibrations
                        .into_iter()
                        .find_map(|(saved, screen)| (saved == id).then_some(screen))
                        .ok_or("Calibrate this display first.")?,
                )
            } else {
                None
            };
            let ticks = ticks.map(Point2::from);
            let layout = match &screen {
                Some(screen) => screen.object_points.map(|p| p.xy().cast::<f64>()),
                None => ticks.map(|p| Point2::new(p.x * size_m[0], p.y * size_m[1])),
            };
            let mut frames = tracker.subscribe_aims().await.map_err(|e| e.to_string())?;
            let total = aim(sight_only, 0).total;
            let mut samples = Vec::with_capacity(total);
            let mut hold = Hold::default();
            for index in 0..total {
                let step = aim(sight_only, index);
                loop {
                    let frame = match tokio::time::timeout(MAX_GAP, frames.next()).await {
                        Ok(Some(result)) => result.map_err(|e| e.to_string())?,
                        Ok(None) => {
                            return Err(
                                "Tracker disconnected. Reconnect it and try again.".to_owned()
                            );
                        }
                        Err(_) => None,
                    };
                    let update = hold.observe(&step, &layout, frame, std::time::Instant::now());
                    let state = (index, update.status, update.progress);
                    tx.send_if_modified(|previous| {
                        if *previous == state {
                            return false;
                        }
                        *previous = state;
                        true
                    });
                    if let Some(sample) = update.sample {
                        samples.push(sample);
                        tokio::time::sleep(MOTION_FEEDBACK).await;
                        break;
                    }
                }
            }
            drop(frames);
            drop(tx);
            match screen {
                Some(screen) => manual::solve_sight(&screen, &samples),
                None => manual::solve(size_m, ticks, &samples),
            }
            .map_err(|e| e.to_string())
        }));
        self.capture = Some(cx.spawn(async move |this, cx| {
            while rx.changed().await.is_ok() {
                let (index, status, progress) = *rx.borrow_and_update();
                if this
                    .update(cx, |this, cx| {
                        if let Some(pattern) = &this.pattern {
                            pattern.show(
                                PatternMode::ManualAim {
                                    index,
                                    sight_only,
                                    status: status.into(),
                                    progress,
                                },
                                cx,
                            );
                        }
                        if let Some(session) = &mut this.session
                            && session.index != index
                        {
                            session.index = index;
                            cx.notify();
                        }
                    })
                    .is_err()
                {
                    return;
                }
            }
            let _ = this.update(cx, |this, cx| {
                this.close_pattern(cx);
                cx.notify();
            });
            let result = pending.await.map_err(|e| e.to_string()).and_then(|r| r);
            let _ = this.update(cx, |this, cx| {
                this.capture = None;
                match result {
                    Ok(fit) => {
                        if let Some(session) = &mut this.session {
                            session.fit = Some(fit);
                        }
                    }
                    Err(error) => this.error = Some(error),
                }
                cx.notify();
            });
        }));
    }

    fn close_pattern(&mut self, cx: &mut App) {
        self.events = None;
        self.marker_light = None;
        if let Some(pattern) = self.pattern.take() {
            pattern.close(cx);
        }
    }

    fn reset(&mut self, cx: &mut Context<Self>) {
        self.close_pattern(cx);
        self.capture = None;
        self.session = None;
        self.error = None;
        cx.notify();
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        let Some(session) = &self.session else { return };
        let Some(fit) = &session.fit else { return };
        if self.saving {
            return;
        }
        cx.notify();
        let Some(client) = self.hub.read(cx).client() else {
            self.error = Some("Reconnect the tracker before saving.".into());
            return;
        };
        let uuid = session.device.uuid;
        let tracker = client.device(session.device.clone());
        let key = session.display.clone();
        let screen_id = self.screen_id;
        let writer = cx.global::<UiStateWriter>().clone();
        let fit = fit.clone();
        let sight_only = self.sight_only;
        self.saving = true;
        self.error = None;
        let pending = runtime::spawn(async move {
            if sight_only {
                return tracker.save_sight_offset(screen_id, &fit.zero).await;
            }
            tracker
                .save_aim_calibration(screen_id, &fit.screen, &fit.zero)
                .await?;
            if let Err(error) = writer
                .update(move |state| state.remember_calibration_screen(key, screen_id))
                .await
            {
                tracing::warn!("Could not remember the calibrated display: {error:?}");
            }
            Ok::<_, odyssey_hub_client::client::RpcError>(())
        });
        cx.spawn(async move |this, cx| {
            let result = pending
                .await
                .map_err(|e| e.to_string())
                .and_then(|result| result.map_err(|e| e.to_string()));
            let _ = this.update(cx, |this, cx| {
                this.saving = false;
                match result {
                    Ok(()) => {
                        this.workspace
                            .update(cx, |w, cx| w.set_alignment(uuid, Alignment::Saved, cx));
                        cx.defer(crate::shell::finish_calibration);
                    }
                    Err(error) => this.error = Some(error),
                }
                cx.notify();
            });
        })
        .detach();
    }
}

impl Render for ManualView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = &palette(cx);
        let mut body = div().flex().flex_col().gap_4();
        if let Some(session) = &self.session {
            let name = format!(
                "{} · {}",
                screen_label(self.screen_id),
                device_label_in(&session.device, &self.hub.read(cx).devices)
            );
            let mut panel = card(p).gap_3().child(card_title(p, name));
            if self.pattern.is_some() {
                let index = session.index;
                let step = aim(self.sight_only, index);
                panel = panel.child(if self.placing {
                    "Match the six guides on the display. Turn off other markers.".to_owned()
                } else {
                    format!(
                        "Aim {} of {} · {} · {}",
                        index + 1,
                        step.total,
                        step.distance,
                        step.position
                    )
                });
                if self.placing {
                    panel = panel.child(
                        button(
                            "manual-start-aiming",
                            "Start aiming",
                            ButtonKind::Primary,
                            p,
                        )
                        .on_click(cx.listener(|this, _, _, cx| this.start_aiming(cx))),
                    );
                }
            } else if let Some(fit) = &session.fit {
                let origin = fit.zero.translation.vector;
                let (check, note, accept) = if self.sight_only {
                    (
                        format!("Check aim: {:.1} mm off target", fit.validation_mm),
                        "Saving replaces this tracker's sight offset and zero. The screen calibration stays the same.",
                        "Save sight offset",
                    )
                } else {
                    (
                        format!("Check error across three aims: {:.1} mm", fit.validation_mm),
                        "Saving replaces this screen for all trackers and the zero for this tracker only. Other trackers may need to be zeroed again.",
                        "Save screen and zero",
                    )
                };
                panel = panel
                    .child(check)
                    .child(sight_offset(p, Some([origin.x, origin.y])))
                    .child(note)
                    .child(
                        button(
                            "manual-accept",
                            if self.saving { "Saving…" } else { accept },
                            ButtonKind::Primary,
                            p,
                        )
                        .disabled(self.saving)
                        .on_click(cx.listener(|this, _, _, cx| this.save(cx))),
                    );
            } else if self.capture.is_some() {
                panel = panel.child("Checking your aims…");
            }
            body = body.child(panel).child(
                button("manual-retry", "Start over", ButtonKind::Secondary, p)
                    .disabled(self.saving)
                    .on_click(cx.listener(|this, _, _, cx| this.reset(cx))),
            );
        } else {
            let screens = (0..SCREEN_COUNT).map(|i| {
                let id = i as u8;
                button(
                    ("manual-screen", i),
                    screen_label(id),
                    if self.screen_id == id {
                        ButtonKind::Selected
                    } else {
                        ButtonKind::Secondary
                    },
                    p,
                )
                .small()
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.screen_id = id;
                    cx.notify();
                }))
            });
            let selected = self.workspace.read(cx).selected_device;
            let mut trackers = card(p).gap_2().child(card_title(p, "Tracker"));
            let mut found = false;
            for (i, device) in self
                .hub
                .read(cx)
                .devices
                .iter()
                .filter(|d| d.events_connected)
                .enumerate()
            {
                found = true;
                let uuid = device.uuid;
                trackers = trackers.child(
                    button(
                        ("manual-device", i),
                        device_label_in(device, &self.hub.read(cx).devices),
                        if selected == Some(uuid) {
                            ButtonKind::Selected
                        } else {
                            ButtonKind::Secondary
                        },
                        p,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.workspace.update(cx, |w, cx| w.select_device(uuid, cx));
                    })),
                );
            }
            if !found {
                trackers = trackers.child("Connect an ATS tracker to start.");
            }
            body = body.child(self.picker.clone());
            if !self.sight_only {
                body = body.child(card(p).gap_3()
                    .child(card_title(p, "Screen and visible width"))
                    .child(div().flex().flex_wrap().gap_2().children(screens))
                    .child("Measure the lit picture from left to right, excluding the bezel. Use a flat, upright display.")
                    .child(div().w(px(200.)).child(Input::new(&self.width))));
            }
            let workspace = self.workspace.read(cx);
            let calibrated = workspace
                .monitors
                .read(cx)
                .selected_key()
                .is_some_and(|key| workspace.calibrations.contains_key(&key));
            let (steps, start) = if self.sight_only {
                (
                    "Aim at the center from five positions. Hold steady until the ring fills. No shots needed.",
                    "Start aiming",
                )
            } else {
                (
                    "Place six markers, then follow 15 targets. Hold steady until each ring fills. No shots needed.",
                    "Show marker positions",
                )
            };
            body = body.child(trackers).child(steps).child(
                button("manual-start", start, ButtonKind::Primary, p)
                    .disabled(self.selected(cx).is_none() || (self.sight_only && !calibrated))
                    .on_click(cx.listener(|this, _, _, cx| this.start(cx))),
            );
            if self.sight_only && !calibrated {
                body = body.child("Calibrate this display before calibrating the sight offset.");
            }
        }
        if let Some(error) = &self.error {
            body = body.child(alert(AlertKind::Danger, p, error.clone()));
        }
        body = body.child(
            button("manual-cancel", "Cancel", ButtonKind::Ghost, p)
                .disabled(self.saving)
                .on_click(|_, _, cx| cx.defer(crate::shell::finish_calibration)),
        );
        div()
            .id("calibrate-manual")
            .size_full()
            .overflow_y_scroll()
            .text_color(p.fg)
            .child(page(
                p,
                if self.sight_only {
                    "Calibrate sight offset"
                } else {
                    "Manual screen calibration"
                },
                Some(if self.sight_only {
                    "Measure where the tracker sits relative to your sights on a calibrated display.".into()
                } else {
                    "Calibrate the display and zero one tracker without a depth camera.".into()
                }),
                [body.into_any_element()],
            ))
    }
}

pub(crate) struct Aim {
    pub(crate) target: [f64; 2],
    pub(crate) distance: &'static str,
    pub(crate) position: &'static str,
    pub(crate) tilt: i8,
    pub(crate) total: usize,
    pub(crate) check: bool,
}

pub(crate) fn aim(sight_only: bool, index: usize) -> Aim {
    const SIGHT: [(&str, &str, i8); manual::SIGHT_AIMS] = [
        ("Near", "Eye level", 0),
        ("Far", "Eye level", 0),
        ("Midway", "Eye level", -25),
        ("Midway", "Eye level", 25),
        ("Midway", "Eye level", 0),
    ];
    const SCREEN: [(&str, &str, i8); manual::TARGETS.len()] = [
        ("Near", "Low on the left", -25),
        ("Midway", "Eye level", 25),
        ("Far", "Raise the tracker", 0),
        ("Far", "Low on the right", 25),
        ("Near", "Eye level", -25),
        ("Midway", "Raise the tracker", 25),
        ("Near", "High on the right", 0),
        ("Far", "Eye level", -25),
        ("Midway", "Lower the tracker", 0),
        ("Far", "Raise the tracker", -25),
        ("Near", "Low on the left", 25),
        ("Midway", "Eye level", -25),
        ("Far", "Lower the tracker", 25),
        ("Near", "Raise the tracker", -25),
        ("Midway", "Eye level", 0),
    ];
    let (target, (distance, position, tilt), total, check) = if sight_only {
        (
            [0.5, 0.5],
            SIGHT[index],
            SIGHT.len(),
            index == SIGHT.len() - 1,
        )
    } else {
        (
            manual::TARGETS[index],
            SCREEN[index],
            SCREEN.len(),
            index >= SCREEN.len() - 3,
        )
    };
    Aim {
        target,
        distance,
        position,
        tilt,
        total,
        check,
    }
}
