//! Calibrating with a phone: the page it opens, and what comes back from it. Or the photos from
//! its camera app, once they are on this computer.
//!
//! The phone can connect until the result is saved, so that a photo can be taken again.

use std::net::Ipv4Addr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use gpui::{Context, RenderImage, SharedString, Task};
use odyssey_autocalib::pattern::{Pattern, Picture};
use odyssey_autocalib::solve::SolveError;
use odyssey_common::ScreenCalibration;
use odyssey_hub_server::policy;
use odyssey_phone_capture::code::CodeError;
use odyssey_phone_capture::{
    Accuracy, Checked, Chosen, Event, Lights, Reach, Report, Screen, Solved, Target, Unusable,
};
use tokio::sync::{mpsc, watch};
use tokio_util::task::AbortOnDropHandle;

use super::{CameraList, Found, Review, Stage, Wizard};
use crate::components::screen_picker::MonitorInfo;
use crate::runtime;
use crate::views::calibrate::automatic::choose_markers::Chooser;
use crate::views::calibrate::automatic::kind::{DisplayKind, SizeOrigin};
use crate::views::calibrate::automatic::method::{Method, Network, networks};
use crate::views::calibrate::automatic::pattern_window::PatternMode;
use crate::views::calibrate::automatic::quality::{Verdict, grade_markers};
use crate::views::calibrate::automatic::worker::{PREVIEW_MAX_WIDTH, encode_rgb};

/// The connection to the phone, and what it did so far.
pub(crate) struct Phone {
    /// Set once phones can connect.
    pub pages: Option<Pages>,
    pub target: Target,
    pub opened: bool,
    /// The latest photo from the left, the middle and the right.
    pub reports: [Option<Report>; 3],
    /// Why three good photos give no calibration, or why no phone can connect.
    pub problem: Option<SharedString>,
    pub files: Files,
    /// The files from the last choice that can't be used.
    pub unusable: Vec<Unusable>,
    /// Why three good photos from this computer give no calibration.
    pub files_problem: Option<SharedString>,
    /// What to choose the markers from, once three photos from this computer are good.
    pub lights: Option<Lights>,
    /// Open while the person chooses the markers.
    pub(in crate::views::calibrate::automatic) chooser: Option<Chooser>,
    chosen: mpsc::Sender<Chosen>,
    _events: Task<()>,
}

/// Where a phone finds the page that takes the photos.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Pages {
    /// The page on the website. `None` if this computer has to stay offline, because then nobody
    /// should be sent to the internet.
    pub website: Option<SharedString>,
    /// The page on this computer. One address for each network.
    pub local: Vec<SharedString>,
}

impl Pages {
    fn new(website: String, local: Vec<String>, offline: bool) -> Self {
        Self {
            website: (!offline).then(|| website.into()),
            local: local.into_iter().map(Into::into).collect(),
        }
    }

    /// The page for the QR code between the dots. `None` if no phone can open one.
    fn between_dots(&self) -> Option<SharedString> {
        self.website.as_ref().or(self.local.first()).cloned()
    }
}

/// What happens with photos that are on this computer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Files {
    Idle,
    /// The system's dialog is open.
    Choosing,
    Checking,
}

/// A calibration from a phone and what the review shows about it.
#[derive(Debug, Clone)]
pub(crate) struct PhoneResult {
    pub calibration: ScreenCalibration<f32>,
    /// The photo from the middle. A typed code has none.
    pub photo: Option<PhonePhoto>,
    pub size_m: [f64; 2],
    pub size_origin: Option<SizeOrigin>,
    /// Unknown for a typed code.
    pub accuracy: Option<Accuracy>,
    /// Whether the screen counts as upright because the phone didn't say which way is down.
    pub assumes_straight: bool,
    /// Whether the photos were chosen on this computer. No page on the phone has them then.
    pub from_files: bool,
}

/// The part of a photo around the screen, with the positions of what was found in it, in pixels.
#[derive(Debug, Clone)]
pub(crate) struct PhonePhoto {
    pub image: Arc<RenderImage>,
    pub width: u32,
    pub height: u32,
    pub screen_quad: [[f32; 2]; 4],
    /// The markers' lights.
    pub markers: [[f32; 2]; 6],
}

impl PhoneResult {
    fn new(solved: &Solved, size_origin: Option<SizeOrigin>) -> Self {
        let photo = solved.photo.as_ref();
        Self {
            calibration: solved.calibration(),
            photo: photo.and_then(|(photo, report)| PhonePhoto::new(photo, report)),
            size_m: solved.size_m,
            size_origin,
            accuracy: solved.accuracy,
            assumes_straight: solved.down.is_none(),
            from_files: false,
        }
    }

    /// Never poor, because the solver gives no result then. The phone judged a typed code.
    pub(crate) fn verdict(&self) -> Verdict {
        let picture = match self.calibration.surface {
            Some(_) => Picture::Projected,
            None => Picture::Flat,
        };
        self.accuracy.map_or(Verdict::Good, |accuracy| {
            grade_markers(accuracy.error_m, picture)
        })
    }
}

impl PhonePhoto {
    fn new(photo: &image::RgbImage, report: &Report) -> Option<Self> {
        let screen = report.screen?;
        let [x, y, w, h] = area_of(
            photo.dimensions(),
            screen.iter().chain(&report.lights),
            0.04,
        );
        let shown = image::imageops::crop_imm(photo, x, y, w, h).to_image();
        let (image, width, height) = encode_rgb(&shown, PREVIEW_MAX_WIDTH);
        let pixel = |p: &[f64; 2]| [p[0] - f64::from(x), p[1] - f64::from(y)].map(|v| v as f32);
        let markers: Vec<[f32; 2]> = report.lights.iter().map(pixel).collect();
        Some(Self {
            image,
            width,
            height,
            screen_quad: screen.each_ref().map(pixel),
            markers: markers.try_into().ok()?,
        })
    }
}

/// Left, top, width and height of the part of a photo of `size` around `points`, which leaves out
/// most of the room and makes the markers easier to see. `margin` is the room around the points
/// as a share of the photo's longer side.
pub(in crate::views::calibrate::automatic) fn area_of<'a>(
    size: (u32, u32),
    points: impl Iterator<Item = &'a [f64; 2]>,
    margin: f64,
) -> [u32; 4] {
    let margin = margin * f64::from(size.0.max(size.1));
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

fn addresses_of(networks: &[Network]) -> Vec<Ipv4Addr> {
    networks.iter().map(|network| network.ip).collect()
}

/// Keeps the addresses up to date until nobody needs them. The person may connect the computer to
/// the phone's hotspot only after the phone couldn't reach it.
async fn watch_networks(joined: watch::Sender<Vec<Ipv4Addr>>) {
    const LOOK_EVERY: Duration = Duration::from_secs(2);
    while !joined.is_closed() {
        tokio::time::sleep(LOOK_EVERY).await;
        let Ok(found) = tokio::task::spawn_blocking(networks).await else {
            return;
        };
        let found = addresses_of(&found);
        joined.send_if_modified(|addresses| {
            let changed = *addresses != found;
            *addresses = found;
            changed
        });
    }
}

/// Where a phone on another network leaves its result, unless this computer has to stay offline.
fn drop_box() -> Option<String> {
    let online = cfg!(feature = "phone-drop-box") && !policy::offline();
    online.then(|| odyssey_phone_capture::invite::PAGE_URL.to_owned())
}

pub(super) fn picture_of(kind: DisplayKind) -> Picture {
    match kind {
        DisplayKind::Flat => Picture::Flat,
        DisplayKind::Projector => Picture::Projected,
    }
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
        let aspect = self.selected.as_ref().and_then(MonitorInfo::aspect);
        let (Some(known), Some(aspect)) = (known, aspect) else {
            return Ok(None);
        };
        known.size_for_aspect(aspect).map(Some)
    }

    /// Waits for a phone and shows it the way on the screen that is calibrated.
    pub(crate) fn begin_phone(&mut self, cx: &mut Context<Self>) {
        let aspect = self.selected.as_ref().and_then(MonitorInfo::aspect);
        let (Some(aspect), Some(plan), Ok(Some(size_m))) =
            (aspect, self.size_plan(), self.picture_size())
        else {
            return;
        };
        if self.saving {
            return;
        }
        self.cancel_flow();
        self.close_pattern(cx);
        self.notes.clear();
        // The list of cameras can still arrive, and must not change the steps.
        self.method_choice = Some(Method::Phone);
        self.review = None;
        self.session += 1;
        self.same_monitor = self.pattern_covers_host(cx);

        let screen = Screen {
            size_m,
            pattern: Pattern::with_code(aspect, picture_of(self.kind())),
            whole_picture: plan.require_visible_edges,
        };
        let target = screen.target();
        let (events, mut received) = mpsc::channel(16);
        let (joined, addresses) = watch::channel(addresses_of(&self.networks));
        let (choose, chosen) = mpsc::channel(1);
        runtime::spawn(watch_networks(joined));
        let reach = Reach {
            addresses,
            drop_box: drop_box(),
            chosen,
        };
        let server = AbortOnDropHandle::new(runtime::spawn(odyssey_phone_capture::run(
            screen, reach, events,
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
                _ => "The connection for your phone stopped. Try again.".into(),
            };
            let _ = this.update(cx, |this, cx| {
                if this.session == session {
                    this.on_phone_stopped(problem, cx);
                }
            });
        });
        self.phone = Some(Phone {
            pages: None,
            target,
            opened: false,
            reports: [None, None, None],
            problem: None,
            files: Files::Idle,
            unusable: Vec::new(),
            files_problem: None,
            lights: None,
            chooser: None,
            chosen: choose,
            _events: events,
        });
        self.set_stage(Stage::Phone, cx);
    }

    /// Shows the dots again, to take one or more of the photos again. The page on the phone is
    /// still open, so nothing has to be scanned again.
    pub(crate) fn retake_photos(&mut self, cx: &mut Context<Self>) {
        let pages = self.phone.as_ref().and_then(|phone| phone.pages.as_ref());
        let Some(url) = pages.map(Pages::between_dots) else {
            self.begin_phone(cx);
            return;
        };
        if let Some(review) = &mut self.review {
            review.save_error = None;
            review.undone = None;
        }
        if !self.shows_dots() {
            self.show_phone_pattern(url, cx);
        }
        if let Some(phone) = &mut self.phone {
            phone.chooser = None;
            self.set_stage(Stage::Phone, cx);
        }
    }

    /// Asks for photos from the phone's camera app that are on this computer now.
    pub(crate) fn choose_photos(&mut self, cx: &mut Context<Self>) {
        let Some(phone) = self.phone.as_mut().filter(|p| p.files == Files::Idle) else {
            return;
        };
        phone.files = Files::Choosing;
        cx.notify();
        let session = self.session;
        let dialog = runtime::spawn(async {
            rfd::AsyncFileDialog::new()
                // Some systems tell capital letters apart. HEIC can't be read, but a person who
                // has such photos should learn why.
                .add_filter(
                    "Photos",
                    &["jpg", "jpeg", "heic", "heif", "JPG", "JPEG", "HEIC", "HEIF"],
                )
                .pick_files()
                .await
        });
        cx.spawn(async move |this, cx| {
            let files = dialog.await.ok().flatten().unwrap_or_default();
            let paths = files.iter().map(|file| file.path().to_path_buf()).collect();
            let _ = this.update(cx, |this, cx| {
                if this.session != session {
                    return;
                }
                if let Some(phone) = &mut this.phone {
                    phone.files = Files::Idle;
                }
                this.check_photos(paths, cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// Measures the screen from the photos at `paths`.
    pub(crate) fn check_photos(&mut self, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        let Some(phone) = self.phone.as_mut().filter(|p| p.files == Files::Idle) else {
            return;
        };
        if !paths.is_empty() && phone.chosen.try_send(Chosen::Photos(paths)).is_ok() {
            phone.files = Files::Checking;
            phone.unusable.clear();
            phone.files_problem = None;
            cx.notify();
        }
    }

    /// Lets the person choose the markers in the photos from this computer.
    pub(crate) fn open_chooser(&mut self, cx: &mut Context<Self>) {
        let Some(phone) = self.phone.as_mut().filter(|_| !self.saving) else {
            return;
        };
        phone.chooser = phone.lights.as_ref().map(Chooser::new);
        if phone.chooser.is_some() {
            self.set_stage(Stage::Phone, cx);
        }
    }

    pub(crate) fn toggle_light(&mut self, light: usize, cx: &mut Context<Self>) {
        let phone = self.phone.as_mut().filter(|p| p.files == Files::Idle);
        if let Some(chooser) = phone.and_then(|phone| phone.chooser.as_mut()) {
            chooser.toggle(light);
            cx.notify();
        }
    }

    /// Measures the screen with the six lights that are chosen.
    pub(crate) fn use_markers(&mut self, cx: &mut Context<Self>) {
        let Some(phone) = self.phone.as_mut().filter(|p| p.files == Files::Idle) else {
            return;
        };
        let markers = phone.chooser.as_ref().and_then(Chooser::markers);
        let sent = markers.map(|markers| phone.chosen.try_send(Chosen::Markers(markers)));
        if matches!(sent, Some(Ok(()))) {
            phone.files = Files::Checking;
            cx.notify();
        }
    }

    /// Takes the code that the phone shows when it can't reach this computer.
    ///
    /// # Errors
    ///
    /// Returns what is wrong with it.
    pub(crate) fn use_code(&mut self, code: &str, cx: &mut Context<Self>) -> Result<(), CodeError> {
        if let Some(phone) = &self.phone {
            let solved = Solved::from_code(phone.target, code)?;
            self.take_solved(&solved, false, cx);
        }
        Ok(())
    }

    pub(super) fn take_solved(
        &mut self,
        solved: &Solved,
        from_files: bool,
        cx: &mut Context<Self>,
    ) {
        // A result that is being saved, or was saved, stays as it is.
        if self.saving || self.stage == Stage::Saved {
            return;
        }
        let origin = self.size_plan().and_then(|plan| plan.origin);
        let result = PhoneResult {
            from_files,
            ..PhoneResult::new(solved, origin)
        };
        self.review = Some(Review::new(Found::Phone(Box::new(result))));
        self.show_phone_result(cx);
    }

    pub(crate) fn shows_dots(&self) -> bool {
        self.pattern.window().is_some()
    }

    /// Leaves the photos: for the result there already is, else for Setup. Leaves the choice of
    /// the markers for where it was opened.
    pub(crate) fn leave_photos(&mut self, cx: &mut Context<Self>) {
        let chooser = self.phone.as_mut().and_then(|phone| phone.chooser.take());
        if chooser.is_some() && self.review.is_none() {
            cx.notify();
            return;
        }
        if self.review.is_none() {
            self.back_to_setup(cx);
            return;
        }
        self.show_phone_result(cx);
    }

    fn show_phone_result(&mut self, cx: &mut Context<Self>) {
        if self.same_monitor {
            // It would cover the review.
            self.close_pattern(cx);
        }
        self.set_stage(Stage::Review, cx);
    }

    fn show_phone_pattern(&mut self, url: Option<SharedString>, cx: &mut Context<Self>) {
        if self.phone.is_none() {
            return;
        }
        if self.open_pattern(PatternMode::Phone { url }, cx) {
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
            Event::Ready { url, local_urls } => {
                let pages = Pages::new(url, local_urls, policy::offline());
                let url = pages.between_dots();
                let first = phone.pages.replace(pages).is_none();
                if first {
                    self.show_phone_pattern(url, cx);
                } else {
                    // The computer joined or left a network. The dots stay the same.
                    self.pattern.show(PatternMode::Phone { url }, cx);
                }
            }
            Event::Opened => phone.opened = true,
            Event::Photo(report) => {
                phone.problem = None;
                phone.files_problem = None;
                let place = report.place as usize;
                phone.reports[place] = Some(report);
            }
            Event::Checked(Checked {
                photos,
                unusable,
                problem,
                lights,
                solved,
            }) => {
                phone.files = Files::Idle;
                phone.unusable = unusable;
                phone.files_problem = problem.map(Into::into);
                phone.problem = None;
                phone.reports = [None, None, None];
                for report in photos {
                    let place = report.place as usize;
                    phone.reports[place] = Some(report);
                }
                let choose = lights.as_ref().is_some_and(|lights| lights.choose);
                phone.lights = lights;
                phone.chooser = None;
                if let Some(solved) = solved {
                    self.take_solved(&solved, true, cx);
                } else if choose && self.stage == Stage::Phone {
                    self.open_chooser(cx);
                }
            }
            Event::Refused(problem) => phone.problem = Some(problem.into()),
            Event::Solved(solved) => self.take_solved(&solved, false, cx),
        }
        cx.notify();
    }

    /// No phone can connect any more.
    fn on_phone_stopped(&mut self, problem: String, cx: &mut Context<Self>) {
        tracing::warn!("the connection for phones stopped: {problem}");
        if self.stage != Stage::Phone {
            return;
        }
        self.close_pattern(cx);
        if let Some(phone) = self.phone.as_mut() {
            phone.problem = Some(problem.into());
            phone.pages = None;
        }
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::{Pages, area_of};

    #[test]
    fn offline_mode_sends_no_phone_to_the_internet() {
        let pages = |local: &[&str], offline| {
            let local = local.iter().map(ToString::to_string).collect();
            Pages::new("https://website".into(), local, offline)
        };
        let here = ["http://192.168.1.20:8766/key", "http://10.0.0.2:8766/key"];
        assert_eq!(
            pages(&here, false).between_dots(),
            Some("https://website".into())
        );
        let offline = pages(&here, true);
        assert_eq!(offline.website, None);
        assert_eq!(offline.between_dots(), Some(here[0].into()));
        assert_eq!(offline.local.len(), 2);
        assert_eq!(pages(&[], true).between_dots(), None);
    }

    #[test]
    fn the_review_shows_the_screen_and_stays_inside_the_photo() {
        let screen = [[300.0, 200.0], [700.0, 500.0]];
        assert_eq!(
            area_of((1000, 800), screen.iter(), 0.04),
            [260, 160, 480, 380]
        );
        let edge = [[5.0, 10.0], [995.0, 790.0]];
        assert_eq!(area_of((1000, 800), edge.iter(), 0.04), [0, 0, 1000, 800]);
    }
}
