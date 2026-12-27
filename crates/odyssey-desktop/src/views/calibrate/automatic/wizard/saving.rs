//! Writing the calibration and the diagnostic bundle.

use std::io;
use std::time::{SystemTime, UNIX_EPOCH};

use gpui::{App, Context};
use odyssey_autocalib::session::{
    Correction, load_calibration, restore, save_calibration, save_correction,
};
use odyssey_common::ScreenCalibration;
use odyssey_hub_common::config::{self, MonitorDisplayKind, MonitorScreen, UiState};

#[cfg(all(test, feature = "sim"))]
mod tests;

use super::{AttemptFile, SavedInfo, Stage, Wizard};
use crate::components::screen_picker::MonitorInfo;
use crate::runtime;
use crate::ui_state::UiStateWriter;
use crate::views::calibrate::automatic::kind::DisplayKind;
use crate::views::calibrate::automatic::screens::{SCREEN_COUNT, read_saved_screens};
use crate::views::calibrate::automatic::worker::Command;
use crate::workspace::{Workspace, WorkspaceHandle};

/// What a finished save leaves behind for the wizard to show.
#[derive(Debug)]
struct Written {
    path: String,
    /// The settings with the screen and kind remembered. `None` when they didn't change.
    ui_state: Option<UiState>,
    screens: [bool; SCREEN_COUNT],
    replaced: Option<Replaced>,
}

/// What a save replaced, to undo it.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Replaced {
    correction: Correction,
    /// Which screen and kind each display had. `None` when the save didn't change them.
    displays: Option<Displays>,
}

#[derive(Clone, Debug, PartialEq)]
struct Displays {
    screens: Vec<MonitorScreen>,
    kinds: Vec<MonitorDisplayKind>,
}

impl Displays {
    fn of(state: &UiState) -> Self {
        Self {
            screens: state.calibration_screens.clone(),
            kinds: state.display_kinds.clone(),
        }
    }

    fn put_back(self, state: &mut UiState) {
        state.calibration_screens = self.screens;
        state.display_kinds = self.kinds;
    }
}

/// Writes `calibration` as screen `screen_id`, remembers the screen and kind
/// for `remember`'s monitor, and rereads which screens now hold a calibration.
/// The calibration it replaces goes into the screen's history.
/// A failed write leaves the screen's calibration as it was.
async fn write_calibration(
    calibration: ScreenCalibration<f32>,
    screen_id: u8,
    remember: Option<(MonitorInfo, DisplayKind)>,
    writer: UiStateWriter,
) -> eros::Result<Written> {
    let (path, correction) = tokio::task::spawn_blocking(move || -> eros::Result<_> {
        let dir = config::screens_dir()?;
        calibration.validate()?;
        match load_calibration(&dir, screen_id) {
            Ok(previous) => {
                let at_unix_ms = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map_or(0, |since| since.as_millis() as u64);
                let correction = Correction {
                    screen_id,
                    at_unix_ms,
                    moved: Vec::new(),
                    previous,
                };
                let path = save_correction(&dir, &calibration, &correction)?;
                return Ok((path, Some(correction)));
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => {
                tracing::warn!("could not keep the replaced calibration: {error}");
            }
        }
        Ok((save_calibration(&dir, screen_id, &calibration)?, None))
    })
    .await
    .map_err(eros::ErrorUnion::from)
    .and_then(|result| result)?;
    let mut displays = None;
    let mut ui_state = None;
    if let Some((monitor, kind)) = remember {
        let (before, was) = tokio::sync::oneshot::channel();
        let update = writer.update(move |state| {
            let _ = before.send(Displays::of(state));
            state.remember_calibration_screen(monitor.link(screen_id));
            state.remember_display_kind(monitor.key, kind);
        });
        match update.await {
            Ok(state) => ui_state = Some(state),
            Err(e) => tracing::warn!("could not remember the screen: {e:?}"),
        }
        displays = was.await.ok();
    }
    Ok(Written {
        path: path.display().to_string(),
        ui_state,
        screens: read_saved_screens().await,
        replaced: correction.map(|correction| Replaced {
            correction,
            displays,
        }),
    })
}

/// Has the workspace read again which display shows which screen.
fn reread_links(cx: &mut App) {
    let workspace = cx.global::<WorkspaceHandle>().0.clone();
    workspace.update(cx, Workspace::refresh_calibrations);
}

/// Puts back what a save replaced, and rereads which screens hold a calibration. Returns the
/// settings too, if they changed.
async fn undo_save(
    replaced: Replaced,
    writer: UiStateWriter,
) -> eros::Result<(Option<UiState>, [bool; SCREEN_COUNT])> {
    let Replaced {
        correction,
        displays,
    } = replaced;
    tokio::task::spawn_blocking(move || -> eros::Result<_> {
        Ok(restore(&config::screens_dir()?, &correction)?)
    })
    .await
    .map_err(eros::ErrorUnion::from)
    .and_then(|result| result)?;
    let ui_state = match displays {
        Some(displays) => Some(writer.update(|state| displays.put_back(state)).await?),
        None => None,
    };
    Ok((ui_state, read_saved_screens().await))
}

impl Wizard {
    /// Asks where to save the latest attempt's diagnostic bundle, then has the
    /// camera thread write it. Nothing is written unless the user picks a place.
    pub(crate) fn save_attempt(&mut self, cx: &mut Context<Self>) {
        if matches!(self.attempt_file, AttemptFile::Saving) {
            return;
        }
        let session = self.session;
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        let dialog = runtime::spawn(async move {
            rfd::AsyncFileDialog::new()
                .set_file_name(format!("odyssey-calibration-{stamp}.zip"))
                .add_filter("Zip archive", &["zip"])
                .save_file()
                .await
                .map(|file| file.path().to_path_buf())
        });
        cx.spawn(async move |this, cx| {
            let Ok(Some(path)) = dialog.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                // The picker can outlive the review it was opened from.
                if this.session != session || !matches!(this.stage, Stage::Review | Stage::Problem)
                {
                    return;
                }
                this.attempt_file = AttemptFile::Saving;
                this.send(Command::SaveAttempt { path }, cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// Chooses between the camera's own measurement and the declared size.
    pub(crate) fn set_use_measured(&mut self, use_measured: bool, cx: &mut Context<Self>) {
        if let Some(review) = &mut self.review {
            review.use_measured = use_measured;
            cx.notify();
        }
    }

    /// Whether saving replaces a calibration.
    pub(crate) fn replaces(&self) -> bool {
        self.saved[usize::from(self.screen_id())]
    }

    /// Whether the calibration can be saved. The demo's is made up, so only temporary settings
    /// take it.
    pub(crate) fn can_save(&self) -> bool {
        #[cfg(feature = "sim")]
        let temporary = odyssey_hub_server::sim::uses_temp_config();
        #[cfg(not(feature = "sim"))]
        let temporary = false;
        !self.demo || temporary
    }

    /// Saves the calibration. One it replaces can be put back with [`Self::undo_save`].
    pub(crate) fn save(&mut self, cx: &mut Context<Self>) {
        if self.saving || !self.can_save() {
            return;
        }
        let Some(review) = &mut self.review else {
            return;
        };
        review.save_error = None;
        review.undone = None;
        let measured = review.outcome().calibration.clone();
        let screen_id = self.screen_id();
        self.saving = true;
        cx.notify();
        let kind = self.kind();
        let remember = self.selected.clone().map(|monitor| (monitor, kind));
        let remembers = remember.is_some();
        let calibration = ScreenCalibration {
            marker_power: self.marker_power(),
            ..measured
        };
        let session = self.session;
        let write = runtime::spawn(write_calibration(
            calibration,
            screen_id,
            remember,
            self.ui_state_writer.clone(),
        ));
        self.save_task = Some(cx.spawn(async move |this, cx| {
            let written = write
                .await
                .map_err(eros::ErrorUnion::from)
                .and_then(|result| result);
            let _ = this.update(cx, |this, cx| {
                this.saving = false;
                cx.notify();
                // Leaving or restarting the wizard must not be undone by a late save.
                if this.session != session || this.stage != Stage::Review {
                    return;
                }
                let Some(review) = &mut this.review else {
                    return;
                };
                match written {
                    Ok(written) => {
                        let remembered_before = this.remembered_screen;
                        if remembers {
                            this.remembered_screen = Some(screen_id);
                        }
                        if written.ui_state.is_some() {
                            this.ui_state = written.ui_state;
                        }
                        this.saved = written.screens;
                        review.saved_to = Some(SavedInfo {
                            screen_id,
                            path: written.path,
                            replaced: written.replaced,
                            remembered_before,
                        });
                        this.set_stage(Stage::Saved, cx);
                        reread_links(cx);
                    }
                    Err(e) => {
                        tracing::error!("could not save the calibration: {e:?}");
                        review.save_error = Some(crate::error_message(&e));
                    }
                }
            });
        }));
    }

    /// Puts back the calibration that the save replaced, and returns to the review, because the
    /// new one isn't saved any more.
    pub(crate) fn undo_save(&mut self, cx: &mut Context<Self>) {
        if self.saving {
            return;
        }
        let Some(review) = &mut self.review else {
            return;
        };
        let Some(SavedInfo {
            screen_id,
            replaced: Some(replaced),
            remembered_before,
            ..
        }) = review.saved_to.clone()
        else {
            return;
        };
        review.save_error = None;
        self.saving = true;
        cx.notify();
        let session = self.session;
        let undo = runtime::spawn(undo_save(replaced, self.ui_state_writer.clone()));
        self.save_task = Some(cx.spawn(async move |this, cx| {
            let undone = undo
                .await
                .map_err(eros::ErrorUnion::from)
                .and_then(|result| result);
            let _ = this.update(cx, |this, cx| {
                this.saving = false;
                cx.notify();
                if this.session != session || this.stage != Stage::Saved {
                    return;
                }
                let Some(review) = &mut this.review else {
                    return;
                };
                match undone {
                    Ok((ui_state, screens)) => {
                        if ui_state.is_some() {
                            this.ui_state = ui_state;
                            this.remembered_screen = remembered_before;
                        }
                        this.saved = screens;
                        review.saved_to = None;
                        review.undone = Some(screen_id);
                        this.set_stage(Stage::Review, cx);
                        reread_links(cx);
                    }
                    Err(e) => {
                        tracing::error!("could not put back the calibration: {e:?}");
                        review.save_error = Some(crate::error_message(&e));
                    }
                }
            });
        }));
    }
}
