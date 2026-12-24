//! Calibrating with phone photos: the page the phone opens, and what comes back from it.
//!
//! The page keeps running while the result is reviewed, so that a photo can be taken again.

use std::net::Ipv4Addr;
use std::rc::Rc;
use std::sync::Arc;

use gpui::{Context, RenderImage, SharedString, Task};
use odyssey_autocalib::pattern::Pattern;
use odyssey_autocalib::solve::SolveError;
use odyssey_common::ScreenCalibration;
use odyssey_phone_capture::{Event, Report, Screen, Solved};
use tokio::sync::mpsc;
use tokio_util::task::AbortOnDropHandle;

use super::{CameraList, Stage, Wizard};
use crate::runtime;
use crate::views::calibrate::automatic::kind::SizeOrigin;
use crate::views::calibrate::automatic::method::{Method, Network, networks};
use crate::views::calibrate::automatic::pattern_window::PatternMode;
use crate::views::calibrate::automatic::worker::{PREVIEW_MAX_WIDTH, encode_rgb};

/// The page while it is served, and what the phone did so far.
pub(crate) struct Phone {
    /// Set once the page can be opened.
    pub url: Option<SharedString>,
    pub opened: bool,
    /// The latest photo from the left, the middle and the right.
    pub reports: [Option<Report>; 3],
    /// Why three good photos give no calibration, or why the page can't be served.
    pub problem: Option<SharedString>,
    _events: Task<()>,
}

/// A calibration from phone photos and what the review shows about it.
#[derive(Debug, Clone)]
pub(crate) struct PhoneResult {
    pub calibration: ScreenCalibration<f32>,
    /// The photo from the middle.
    pub image: Arc<RenderImage>,
    pub width: u32,
    pub height: u32,
    pub screen_quad: [[f32; 2]; 4],
    /// The markers' lights in the photo.
    pub markers: [[f32; 2]; 6],
    pub size_m: [f64; 2],
    pub size_origin: Option<SizeOrigin>,
    /// Expected error of the least certain marker, in meters.
    pub error_m: f64,
    /// Typical distance between the photos and the fit, in pixels.
    pub rms_px: f64,
    /// Angle between the left and the right photo, in degrees.
    pub spread_deg: f64,
}

impl PhoneResult {
    fn new(solved: &Solved, size_origin: Option<SizeOrigin>) -> Option<Self> {
        let [_, (photo, report), _] = &solved.photos;
        let screen = report.screen?;
        let [x, y, w, h] = area_of(photo.dimensions(), screen.iter().chain(&report.lights));
        let shown = image::imageops::crop_imm(photo.as_ref(), x, y, w, h).to_image();
        let (image, width, height) = encode_rgb(&shown, PREVIEW_MAX_WIDTH);
        let pixel = |p: &[f64; 2]| [p[0] - f64::from(x), p[1] - f64::from(y)].map(|v| v as f32);
        let markers: Vec<[f32; 2]> = report.lights.iter().map(pixel).collect();
        Some(Self {
            calibration: solved.fit.calibration(),
            image,
            width,
            height,
            screen_quad: screen.each_ref().map(pixel),
            markers: markers.try_into().ok()?,
            size_m: solved.fit.size_m,
            size_origin,
            error_m: solved.fit.error_m,
            rms_px: solved.fit.rms_px,
            spread_deg: solved.fit.spread_deg,
        })
    }
}

/// Left, top, width and height of the part of a photo of `size` around `points`, which leaves out
/// most of the room and makes the markers easier to see.
fn area_of<'a>(size: (u32, u32), points: impl Iterator<Item = &'a [f64; 2]>) -> [u32; 4] {
    /// Room around the points, as a share of the photo's width.
    const MARGIN: f64 = 0.04;
    let margin = MARGIN * f64::from(size.0);
    let mut low = [f64::INFINITY; 2];
    let mut high = [0.0_f64; 2];
    for point in points {
        for axis in 0..2 {
            low[axis] = low[axis].min(point[axis] - margin);
            high[axis] = high[axis].max(point[axis] + margin);
        }
    }
    let [left, top] = low.map(|v| v.max(0.0) as u32);
    let (left, top) = (left.min(size.0 - 1), top.min(size.1 - 1));
    let right = (high[0] as u32).clamp(left + 1, size.0);
    let bottom = (high[1] as u32).clamp(top + 1, size.1);
    [left, top, right - left, bottom - top]
}

impl Wizard {
    /// What Setup shows as chosen: the picked method, else the depth camera if one is plugged
    /// in, else a phone.
    pub(crate) fn method(&self) -> Method {
        self.method_choice.unwrap_or_else(|| {
            let has_camera = matches!(&self.cameras, CameraList::Found(list) if !list.is_empty());
            if has_camera || self.camera_choice.is_some() {
                Method::DepthCamera
            } else {
                Method::Phone
            }
        })
    }

    pub(crate) fn set_method(&mut self, method: Method, cx: &mut Context<Self>) {
        self.method_choice = Some(method);
        cx.notify();
    }

    /// The network Setup shows as chosen: the picked one if it is still there, else the first.
    pub(crate) fn network(&self) -> Option<&Network> {
        let chosen = self
            .networks
            .iter()
            .find(|n| Some(n.ip) == self.network_choice);
        chosen.or_else(|| self.networks.first())
    }

    pub(crate) fn set_network(&mut self, ip: Ipv4Addr, cx: &mut Context<Self>) {
        self.network_choice = Some(ip);
        cx.notify();
    }

    /// Looks up the networks again, off the UI thread.
    pub(super) fn refresh_networks(cx: &mut Context<Self>) {
        let read = runtime::spawn(async { tokio::task::spawn_blocking(networks).await });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(found)) = read.await else { return };
            let _ = this.update(cx, |this, cx| {
                if this.networks != found {
                    this.networks = found;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Width and height of the picture in meters, or `None` while Setup doesn't know them.
    /// Photos have no scale of their own, so the phone can't measure the size.
    ///
    /// # Errors
    ///
    /// Returns the solver's error if the size doesn't have the picture's shape.
    pub(crate) fn picture_size(&self) -> Result<Option<[f64; 2]>, SolveError> {
        let known = self.size_plan().and_then(|plan| plan.known_size);
        let (Some(known), Some(aspect)) = (known, self.aspect()) else {
            return Ok(None);
        };
        known.size_for_aspect(aspect).map(Some)
    }

    /// Serves the page and shows its address on the screen that is calibrated.
    pub(crate) fn begin_phone(&mut self, cx: &mut Context<Self>) {
        let (Some(aspect), Some(plan), Ok(Some(size_m)), Some(network)) = (
            self.aspect(),
            self.size_plan(),
            self.picture_size(),
            self.network().cloned(),
        ) else {
            return;
        };
        self.cancel_flow();
        self.close_pattern(cx);
        self.notes.clear();
        // The list of cameras can still arrive, and must not change the steps.
        self.method_choice = Some(Method::Phone);
        self.phone_result = None;
        self.save_error = None;
        self.undone = None;
        self.session += 1;
        self.same_monitor = self.pattern_covers_host(cx);

        let screen = Screen {
            size_m,
            pattern: Pattern::with_code(aspect),
            whole_picture: plan.require_visible_edges,
        };
        let (events, mut received) = mpsc::channel(16);
        let server = AbortOnDropHandle::new(runtime::spawn(odyssey_phone_capture::run(
            network.ip, screen, events,
        )));
        let session = self.session;
        let events = cx.spawn(async move |this, cx| {
            while let Some(event) = received.recv().await {
                let updated = this.update(cx, |this, cx| {
                    if this.session == session {
                        this.on_phone_event(event, cx);
                    }
                });
                if updated.is_err() {
                    return;
                }
            }
            let problem = match server.await {
                Ok(Err(problem)) => problem,
                _ => "The page for your phone stopped. Try again.".into(),
            };
            let _ = this.update(cx, |this, cx| {
                if this.session == session {
                    this.on_phone_stopped(problem, cx);
                }
            });
        });
        self.phone = Some(Phone {
            url: None,
            opened: false,
            reports: [None, None, None],
            problem: None,
            _events: events,
        });
        self.set_stage(Stage::Phone, cx);
    }

    /// From the review, to take one or more of the photos again. The page on the phone is still
    /// open, so nothing has to be scanned again.
    pub(crate) fn retake_photos(&mut self, cx: &mut Context<Self>) {
        let Some(url) = self.phone.as_ref().and_then(|phone| phone.url.clone()) else {
            self.begin_phone(cx);
            return;
        };
        self.save_error = None;
        self.undone = None;
        if self.pattern.is_none() {
            self.show_phone_pattern(url, cx);
        }
        if self.phone.is_some() {
            self.set_stage(Stage::Phone, cx);
        }
    }

    /// Leaves the photos: for the result there already is, else for Setup.
    pub(crate) fn leave_photos(&mut self, cx: &mut Context<Self>) {
        if self.phone_result.is_none() {
            self.back_to_setup(cx);
            return;
        }
        self.show_phone_result(cx);
    }

    fn show_phone_result(&mut self, cx: &mut Context<Self>) {
        self.restore_window(cx);
        if self.same_monitor {
            // It would cover the review.
            self.close_pattern(cx);
        }
        self.set_stage(Stage::Review, cx);
    }

    fn show_phone_pattern(&mut self, url: SharedString, cx: &mut Context<Self>) {
        if self.open_pattern(PatternMode::Phone { url }, cx) {
            self.hidden = self.same_monitor;
            return;
        }
        self.back_to_setup(cx);
        self.note(
            "Couldn't open the pattern on the chosen display. Check the display below, then try again.".into(),
            cx,
        );
    }

    /// Ends the page and takes the pattern down, once the calibration is saved.
    pub(super) fn end_phone(&mut self, cx: &mut Context<Self>) {
        if self.phone.take().is_some() {
            self.close_pattern(cx);
        }
    }

    fn on_phone_event(&mut self, event: Event, cx: &mut Context<Self>) {
        let Some(phone) = self.phone.as_mut() else {
            return;
        };
        match event {
            Event::Ready { url } => {
                let url: SharedString = url.into();
                phone.url = Some(url.clone());
                self.show_phone_pattern(url, cx);
            }
            Event::Opened => phone.opened = true,
            Event::Photo(report) => {
                phone.problem = None;
                let place = report.place as usize;
                phone.reports[place] = Some(report);
            }
            Event::Refused(problem) => phone.problem = Some(problem.into()),
            Event::Solved(solved) => {
                // A result that is being saved, or was saved, stays as it is.
                if self.saving || self.stage == Stage::Saved {
                    return;
                }
                let origin = self.size_plan().and_then(|plan| plan.origin);
                self.phone_result = PhoneResult::new(&solved, origin).map(Rc::new);
                self.save_error = None;
                self.undone = None;
                self.show_phone_result(cx);
            }
        }
        cx.notify();
    }

    /// The page can't be served any more.
    fn on_phone_stopped(&mut self, problem: String, cx: &mut Context<Self>) {
        tracing::warn!("the phone page stopped: {problem}");
        if self.stage != Stage::Phone {
            return;
        }
        self.close_pattern(cx);
        self.restore_window(cx);
        if let Some(phone) = self.phone.as_mut() {
            phone.problem = Some(problem.into());
            phone.url = None;
        }
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::area_of;

    #[test]
    fn the_review_shows_the_screen_and_stays_inside_the_photo() {
        let screen = [[300.0, 200.0], [700.0, 500.0]];
        assert_eq!(area_of((1000, 800), screen.iter()), [260, 160, 480, 380]);
        let edge = [[5.0, 10.0], [995.0, 790.0]];
        assert_eq!(area_of((1000, 800), edge.iter()), [0, 0, 1000, 800]);
    }
}
