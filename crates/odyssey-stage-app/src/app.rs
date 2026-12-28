//! Shared server state: the compiled stage, the run clock, and the frame every
//! connected page receives.

use std::ops::Range;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use odyssey_hub_common::config::screens_label;
use odyssey_stage::radio::Radio;
use odyssey_stage::{Binding, Compiled, DeviceKind, LinkReport, Stage};
use serde::Serialize;
use tokio::sync::{broadcast, watch};

use crate::error::ApiError;
use crate::hub::{HubView, uuid_hex};
use crate::sim::SimLink;

pub(crate) const FRAME_INTERVAL: Duration = Duration::from_millis(33);
const SIM_INTERVAL: Duration = Duration::from_millis(50);
/// How far ahead of its clock the simulator is cued, so a pose arrives before
/// the unit has to be there.
pub(crate) const SIM_LEAD: Duration = Duration::from_millis(100);
const CURVE_POINTS: usize = 60;
const CURVE_MAX_M: f64 = 40.0;
/// A hub reading older than this no longer counts as where the device is or aims.
const TRACKING_STALE: Duration = Duration::from_secs(2);

#[derive(Clone, Debug)]
pub(crate) struct Message {
    pub(crate) event: &'static str,
    pub(crate) data: Arc<str>,
}

#[derive(Debug)]
pub(crate) struct Clock {
    pub(crate) playing: bool,
    pub(crate) looping: bool,
    pub(crate) speed: f64,
    pub(crate) t_s: f64,
    last: Instant,
    /// What the run went through since [`Self::take_played`].
    played: Vec<Range<f64>>,
}

impl Clock {
    fn new() -> Self {
        Self {
            playing: false,
            looping: true,
            speed: 1.0,
            t_s: 0.0,
            last: Instant::now(),
            played: Vec::new(),
        }
    }

    fn advance(&mut self, duration_s: f64) {
        let now = Instant::now();
        let elapsed = now.duration_since(self.last).as_secs_f64();
        self.last = now;
        if self.playing {
            self.play(elapsed * self.speed, duration_s);
        }
    }

    /// Moves the run on by `seconds` of its own time.
    fn play(&mut self, seconds: f64, duration_s: f64) {
        let from = self.t_s;
        self.t_s += seconds;
        if self.t_s < duration_s {
            self.played.push(from..self.t_s);
            return;
        }
        // A run that already stood at its end does not play it again.
        if from < duration_s {
            self.played.push(from..duration_s.next_up());
        }
        if self.looping {
            self.t_s = self.t_s.rem_euclid(duration_s);
            self.played.push(0.0..self.t_s);
        } else {
            self.t_s = duration_s;
            self.playing = false;
        }
    }

    /// The stretches the run went through since the last call. Nothing between the
    /// two ends of a scrub counts.
    fn take_played(&mut self) -> Vec<Range<f64>> {
        std::mem::take(&mut self.played)
    }

    pub(crate) fn set(
        &mut self,
        playing: Option<bool>,
        speed: Option<f64>,
        looping: Option<bool>,
        t_s: Option<f64>,
    ) {
        self.last = Instant::now();
        if let Some(playing) = playing {
            self.playing = playing;
        }
        if let Some(speed) = speed {
            self.speed = speed.clamp(0.05, 8.0);
        }
        if let Some(looping) = looping {
            self.looping = looping;
        }
        if let Some(t_s) = t_s {
            self.t_s = t_s.max(0.0);
        }
    }

    /// The stage time `lead` from now if the run carries on as it is.
    fn ahead(&self, lead: Duration, duration_s: f64) -> f64 {
        if !self.playing {
            return self.t_s;
        }
        let t_s = self.t_s + lead.as_secs_f64() * self.speed;
        if t_s < duration_s {
            t_s
        } else if self.looping {
            t_s.rem_euclid(duration_s)
        } else {
            duration_s
        }
    }
}

#[derive(Serialize)]
struct DeviceFrame {
    id: String,
    position_m: [f64; 3],
    /// Unit vector the tracker points along. Absent for dongles.
    forward: Option<[f64; 3]>,
    aim_uv: Option<[f64; 2]>,
    distance_m: Option<f64>,
    /// What the hub's tracker reports for a hub-driven device.
    hub_aim_uv: Option<[f64; 2]>,
    problem: Option<String>,
}

#[derive(Serialize)]
struct Frame {
    t_s: f64,
    playing: bool,
    looping: bool,
    speed: f64,
    duration_s: f64,
    devices: Vec<DeviceFrame>,
    links: Vec<LinkReport>,
    #[serde(flatten)]
    sim: SimStatus,
}

/// How driving the hub's simulator went last time.
#[derive(Clone, Default, Serialize)]
struct SimStatus {
    sim_error: Option<String>,
    /// Why the hub's tracker may disagree with the staged display.
    sim_note: Option<String>,
}

#[derive(Serialize)]
pub(crate) struct Surface {
    columns: u32,
    rows: u32,
    positions_m: Vec<[f64; 3]>,
}

#[derive(Serialize)]
struct RadioInfo {
    range_m: f64,
    tx_power_dbm: f64,
    sensitivity_dbm: f64,
    curve: Vec<[f64; 2]>,
}

/// Everything the page draws that does not change from frame to frame.
#[derive(Serialize)]
pub(crate) struct Derived {
    width_m: f64,
    height_m: f64,
    surface: Option<Surface>,
    markers: [[f64; 3]; 6],
    max_depth_m: f64,
    radio: RadioInfo,
}

pub(crate) struct App {
    stage: RwLock<Arc<Compiled>>,
    /// Held during an edit, so that each one builds on the one before.
    editing: Mutex<()>,
    clock: Mutex<Clock>,
    pub(crate) sim: tokio::sync::Mutex<SimLink>,
    sim_status: Mutex<SimStatus>,
    hub: watch::Receiver<HubView>,
    pub(crate) messages: broadcast::Sender<Message>,
    save_path: Option<PathBuf>,
    /// Directory the page is served from instead of the embedded copy, so the
    /// front end can change without rebuilding.
    pub(crate) web_dir: Option<PathBuf>,
}

impl App {
    pub(crate) fn new(
        stage: &Stage,
        hub: watch::Receiver<HubView>,
        save_path: Option<PathBuf>,
        web_dir: Option<PathBuf>,
    ) -> Result<Arc<Self>, ApiError> {
        Ok(Arc::new(Self {
            stage: RwLock::new(Arc::new(stage.compile()?)),
            editing: Mutex::new(()),
            clock: Mutex::new(Clock::new()),
            sim: tokio::sync::Mutex::new(SimLink::default()),
            sim_status: Mutex::new(SimStatus::default()),
            hub,
            messages: broadcast::channel(16).0,
            save_path,
            web_dir,
        }))
    }

    pub(crate) fn compiled(&self) -> Arc<Compiled> {
        Arc::clone(
            &self
                .stage
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        )
    }

    pub(crate) fn clock(&self) -> std::sync::MutexGuard<'_, Clock> {
        self.clock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// The hub's state, without the last tracking of devices that are no longer tracked and
    /// without that of devices on a screen the stage doesn't show.
    pub(crate) fn hub_view(&self) -> HubView {
        let mut view = self.hub.borrow().clone();
        for device in &mut view.devices {
            device
                .tracking
                .take_if(|tracking| tracking.at.elapsed() >= TRACKING_STALE);
        }
        view.split_off_other_screens(self.compiled().stage().display.hub_screen());
        view
    }

    /// Changes the stage and saves it. The previous one stays when the new one is invalid.
    pub(crate) fn edit_stage(
        &self,
        edit: impl FnOnce(&mut Stage),
    ) -> Result<Arc<Compiled>, ApiError> {
        let _editing = self
            .editing
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut stage = self.compiled().stage().clone();
        edit(&mut stage);
        let compiled = Arc::new(stage.compile()?);
        if let Some(path) = &self.save_path {
            let json = serde_json::to_vec_pretty(&stage)
                .map_err(|error| ApiError::Internal(error.to_string()))?;
            let temporary = path.with_extension("tmp");
            std::fs::write(&temporary, json)
                .and_then(|()| std::fs::rename(&temporary, path))
                .map_err(|error| {
                    ApiError::Internal(format!("cannot save {}: {error}", path.display()))
                })?;
        }
        *self
            .stage
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Arc::clone(&compiled);
        Ok(compiled)
    }

    pub(crate) fn derived(compiled: &Compiled) -> Result<Derived, ApiError> {
        let stage = compiled.stage();
        let surface = compiled.screen().calibration.surface.as_ref();
        let max_depth_m = surface.map_or(0.0, |surface| {
            surface
                .positions_m
                .iter()
                .map(|p| p[2].abs())
                .fold(0.0, f64::max)
        });
        let radio: &Radio = &stage.radio;
        Ok(Derived {
            width_m: stage.display.width_m,
            height_m: stage.display.height_m,
            surface: surface.map(|surface| Surface {
                columns: surface.columns,
                rows: surface.rows,
                positions_m: surface.positions_m.clone(),
            }),
            markers: compiled.markers()?,
            max_depth_m,
            radio: RadioInfo {
                range_m: radio.range_m(),
                tx_power_dbm: radio.tx_power_dbm,
                sensitivity_dbm: radio.sensitivity_dbm,
                curve: radio.curve(CURVE_MAX_M, CURVE_POINTS),
            },
        })
    }

    fn frame(&self, hub: &HubView) -> Result<Frame, ApiError> {
        let compiled = self.compiled();
        let stage = compiled.stage();
        let (t_s, playing, looping, speed) = {
            let clock = self.clock();
            (clock.t_s, clock.playing, clock.looping, clock.speed)
        };
        let geometry = compiled.geometry()?;
        let tracked = |uuid: &str| {
            hub.devices
                .iter()
                .find(|device| device.uuid == uuid)
                .and_then(|device| device.tracking.as_ref())
        };
        let untracked = |uuid: &str| {
            let other = hub
                .devices
                .iter()
                .find(|device| device.uuid == uuid)
                .and_then(|device| device.other_screen);
            Some(other.map_or_else(
                || "no tracking from the hub".to_owned(),
                |screen| {
                    format!(
                        "aims at {}, not the one shown here",
                        screens_label(&[screen])
                    )
                },
            ))
        };
        let measured = |device: &odyssey_stage::Device| match &device.binding {
            Binding::Real { uuid } => tracked(uuid).map(|tracking| tracking.position_m),
            _ => None,
        };
        let mut devices = Vec::with_capacity(stage.devices.len());
        for device in &stage.devices {
            let mut frame = DeviceFrame {
                id: device.id.clone(),
                position_m: device.position_m,
                forward: None,
                aim_uv: None,
                distance_m: None,
                hub_aim_uv: None,
                problem: None,
            };
            if let DeviceKind::Tracker(_) = &device.kind {
                match &device.binding {
                    Binding::Real { uuid } => match tracked(uuid) {
                        Some(tracking) => {
                            frame.position_m = tracking.position_m;
                            frame.aim_uv = Some(tracking.aim_uv);
                            frame.distance_m = Some(tracking.distance_m);
                        }
                        None => frame.problem = untracked(uuid),
                    },
                    binding => match compiled.pose(&geometry, device, t_s) {
                        Ok(pose) => {
                            frame.position_m = pose.position_m;
                            frame.aim_uv = Some(pose.aim_uv);
                            frame.distance_m = Some(pose.distance_m);
                            if *binding == Binding::HubSim {
                                let uuid = stage
                                    .hub_devices()
                                    .find(|(_, bound)| bound.id == device.id)
                                    .map_or_default(|(uuid, _)| uuid_hex(uuid));
                                frame.hub_aim_uv = tracked(&uuid).map(|tracking| tracking.aim_uv);
                                if frame.hub_aim_uv.is_none() {
                                    frame.problem = untracked(&uuid);
                                }
                            }
                        }
                        Err(error) => frame.problem = Some(error.to_string()),
                    },
                }
                if let Some(uv) = frame.aim_uv
                    && let Ok(target) = geometry.point_at_uv(uv)
                {
                    let delta: [f64; 3] = std::array::from_fn(|i| target[i] - frame.position_m[i]);
                    let norm = delta.iter().map(|v| v * v).sum::<f64>().sqrt();
                    if norm > 0.0 {
                        frame.forward = Some(delta.map(|v| v / norm));
                    }
                }
            }
            devices.push(frame);
        }
        // Real positions only affect radio links through bound devices.
        let links = compiled.links_with(t_s, measured)?;
        Ok(Frame {
            t_s,
            playing,
            looping,
            speed,
            duration_s: stage.duration_s,
            devices,
            links,
            sim: self
                .sim_status
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone(),
        })
    }

    /// Advances the run clock, then publishes one frame to every page and the
    /// hub's state every tenth frame. Without a page open only the clock runs.
    pub(crate) fn publish(&self, count: u64) {
        self.clock().advance(self.compiled().stage().duration_s);
        if self.messages.receiver_count() == 0 {
            return;
        }
        let hub = self.hub_view();
        match self.frame(&hub).and_then(|frame| {
            serde_json::to_string(&frame).map_err(|e| ApiError::Internal(e.to_string()))
        }) {
            Ok(json) => {
                // `send` fails only when the last page closed since the check above.
                let _ = self.messages.send(Message {
                    event: "frame",
                    data: json.into(),
                });
            }
            Err(error) => tracing::debug!("frame skipped: {error:?}"),
        }
        if count % 10 == 0
            && let Ok(json) = serde_json::to_string(&hub)
        {
            let _ = self.messages.send(Message {
                event: "hub",
                data: json.into(),
            });
        }
    }

    /// Feeds the hub's simulator from the stage devices bound to it.
    pub(crate) async fn drive_sim(&self) {
        let compiled = self.compiled();
        let (t_s, cue_t_s, played) = {
            let mut clock = self.clock();
            (
                clock.t_s,
                clock.ahead(SIM_LEAD, compiled.stage().duration_s),
                clock.take_played(),
            )
        };
        let status = {
            let mut link = self.sim.lock().await;
            let outcome = link.drive(&compiled, t_s, &played, cue_t_s).await;
            SimStatus {
                sim_error: outcome.err(),
                sim_note: link.note.clone(),
            }
        };
        *self
            .sim_status
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = status;
    }
}

pub(crate) const fn sim_interval() -> Duration {
    SIM_INTERVAL
}

#[cfg(test)]
mod tests {
    use odyssey_common::ScreenId;
    use odyssey_stage::display::Imported;

    use super::*;
    use crate::hub::{HubDevice, HubScreen, Tracking};

    #[test]
    fn a_device_that_is_no_longer_tracked_loses_its_tracking() {
        let device = |uuid: &str, at| HubDevice {
            uuid: uuid.to_owned(),
            name: String::new(),
            simulated: false,
            product_id: 0,
            firmware: [0; 3],
            events_connected: true,
            tracking: Some(Tracking {
                aim_uv: [0.5, 0.5],
                position_m: [0.0, 0.0, -2.0],
                distance_m: 2.0,
                screen_id: 0.into(),
                at,
            }),
            other_screen: None,
        };
        let now = Instant::now();
        let (_hub, view) = watch::channel(HubView {
            devices: vec![
                device("tracked", now + Duration::from_secs(60)),
                device("lost", now.checked_sub(TRACKING_STALE).unwrap()),
            ],
            ..HubView::default()
        });
        let app = App::new(&Stage::default(), view, None, None).unwrap();
        let mut page = app.messages.subscribe();
        app.publish(0);
        assert_eq!(page.try_recv().unwrap().event, "frame");
        let hub: serde_json::Value = serde_json::from_str(&page.try_recv().unwrap().data).unwrap();
        assert!(hub["devices"][0]["tracking"].is_object());
        assert!(hub["devices"][1]["tracking"].is_null());
    }

    #[test]
    fn an_edit_waits_for_the_one_before_it() {
        let (_hub, view) = watch::channel(HubView::default());
        let app = App::new(&Stage::default(), view, None, None).unwrap();
        let display = odyssey_stage::display_preset("tv-55").unwrap();
        std::thread::scope(|scope| {
            // While one request imports a display, the page sends a new name.
            app.edit_stage(|stage| {
                let (renamed, done) = std::sync::mpsc::channel();
                scope.spawn({
                    let app = &app;
                    move || {
                        app.edit_stage(|stage| "renamed".clone_into(&mut stage.name))
                            .unwrap();
                        let _ = renamed.send(());
                    }
                });
                // Time for the name to get ahead, if nothing holds it back.
                let early = done.recv_timeout(Duration::from_millis(100));
                assert!(early.is_err(), "both edits ran at once");
                stage.display = display.clone();
            })
            .unwrap();
        });
        let stage = app.compiled().stage().clone();
        assert_eq!((stage.name.as_str(), stage.display), ("renamed", display));
    }

    #[test]
    fn a_tracker_on_another_screen_gets_a_note_instead_of_an_aim() {
        let uuid = "010203040506".to_owned();
        let mut stage = Stage::default();
        let tracker = stage
            .devices
            .iter_mut()
            .find(|device| matches!(device.kind, DeviceKind::Tracker(_)))
            .unwrap();
        tracker.binding = Binding::Real { uuid: uuid.clone() };
        let id = tracker.id.clone();
        let screen = HubScreen {
            width_m: 1.0,
            height_m: 0.6,
            origin_m: [0.0, 0.0],
        };
        let bigger = HubScreen {
            width_m: 2.0,
            ..screen
        };
        let (first, second) = (ScreenId::new(1), ScreenId::new(2));
        let own_display = stage.display.clone();
        let mut hub_display = own_display.clone();
        let calibration = stage.compile().unwrap().screen().calibration.clone();
        hub_display.imported = Some(Imported {
            calibration,
            rotation_xyzw: [0.0, 0.0, 0.0, 1.0],
            origin_m: [0.0, 0.0],
            hub_screen: Some(second),
        });
        // A display of the stage's own stands for the hub's first screen, whatever its number.
        for (display, screen_id, note) in [
            (&own_display, first, None),
            (
                &own_display,
                second,
                Some("aims at Screen 3, not the one shown here"),
            ),
            (&hub_display, second, None),
            (
                &hub_display,
                first,
                Some("aims at Screen 2, not the one shown here"),
            ),
        ] {
            stage.display = display.clone();
            let (_hub, view) = watch::channel(HubView {
                devices: vec![HubDevice {
                    uuid: uuid.clone(),
                    name: String::new(),
                    simulated: false,
                    product_id: 0,
                    firmware: [0; 3],
                    events_connected: true,
                    tracking: Some(Tracking {
                        aim_uv: [0.5, 0.5],
                        position_m: [0.0, 0.0, -2.0],
                        distance_m: 2.0,
                        screen_id,
                        at: Instant::now() + Duration::from_secs(60),
                    }),
                    other_screen: None,
                }],
                screens: [(first, screen), (second, bigger)].into(),
                ..HubView::default()
            });
            let app = App::new(&stage, view, None, None).unwrap();
            let hub = app.hub_view();
            let page = serde_json::to_value(&hub).unwrap();
            assert_eq!(page["screen"]["width_m"], 1.0);
            assert_eq!(hub.devices[0].other_screen, note.map(|_| screen_id));
            let frame = app.frame(&hub).unwrap();
            let shown = frame.devices.iter().find(|shown| shown.id == id).unwrap();
            assert_eq!(shown.problem.as_deref(), note);
            assert_eq!(shown.aim_uv.is_some(), note.is_none());
        }
    }

    #[test]
    fn the_clock_reports_what_was_played_across_loops_and_scrubs() {
        let mut clock = Clock::new();
        clock.set(Some(true), None, None, None);
        clock.play(4.0, 10.0);
        clock.set(None, None, None, Some(9.0));
        clock.play(1.5, 10.0);
        assert_eq!(clock.t_s, 0.5);
        assert_eq!(
            clock.take_played(),
            [0.0..4.0, 9.0..10.0_f64.next_up(), 0.0..0.5]
        );
        clock.set(None, None, Some(false), Some(9.0));
        clock.play(2.0, 10.0);
        assert!(!clock.playing);
        assert_eq!(clock.take_played(), [9.0..10.0_f64.next_up()]);
        // Play pressed at the end.
        clock.play(1.0, 10.0);
        assert_eq!((clock.t_s, clock.take_played()), (10.0, vec![]));
    }
}
