//! Writing the calibration and the diagnostic bundle.

use std::io;
use std::time::{SystemTime, UNIX_EPOCH};

use gpui::Context;
use odyssey_autocalib::session::{
    Correction, load_calibration, restore, save_calibration, save_correction,
};
use odyssey_common::{MarkerPower, ScreenCalibration};
use odyssey_hub_client::client::Client;
use odyssey_hub_common::config::{self, MonitorDisplayKind, MonitorScreen, UiState};
use odyssey_hub_server_interface::place_screen_request::To;

#[cfg(all(test, feature = "sim"))]
mod tests;

use super::{SavedInfo, Stage, Undone, Wizard};
use crate::components::screen_picker::MonitorInfo;
use crate::hub::HubHandle;
use crate::runtime;
use crate::screen_groups::{Placement, Regrouped};
use crate::ui_state::UiStateWriter;
use crate::views::calibrate::automatic::kind::DisplayKind;
use crate::views::calibrate::automatic::screens::{SCREEN_COUNT, read_saved_screens};
use crate::views::calibrate::automatic::worker::Command;

/// What a finished save leaves behind for the wizard to show.
#[derive(Debug)]
struct Written {
    path: String,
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
    if let Some((monitor, kind)) = remember {
        let (before, was) = tokio::sync::oneshot::channel();
        let update = writer.update(move |state| {
            let _ = before.send(Displays::of(state));
            state.remember_calibration_screen(monitor.link(screen_id));
            state.remember_display_kind(monitor.key, kind);
        });
        if let Err(e) = update.await {
            tracing::warn!("could not remember the screen: {e:?}");
        }
        displays = was.await.ok();
    }
    Ok(Written {
        path: path.display().to_string(),
        screens: read_saved_screens().await,
        replaced: correction.map(|correction| Replaced {
            correction,
            displays,
        }),
    })
}

/// Puts back what a save replaced, and rereads which screens hold a calibration.
async fn undo_save(
    replaced: Replaced,
    writer: UiStateWriter,
) -> eros::Result<[bool; SCREEN_COUNT]> {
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
    if let Some(displays) = displays {
        writer.update(|state| displays.put_back(state)).await?;
    }
    Ok(read_saved_screens().await)
}

const NO_HUB: &str = "Odyssey isn't connected to its hub.";

/// Puts the saved screen in its group. `before` are the groups that had it. The calibration stays
/// saved when this fails.
async fn place(
    placement: Placement,
    before: Vec<u32>,
    client: Option<Client>,
) -> Result<Option<Regrouped>, String> {
    let client = client.ok_or(NO_HUB)?;
    let added = matches!(placement.to, Some(To::NewGroup(_)));
    let to = placement.send(&client).await.map_err(|error| {
        tracing::warn!(%error, "Could not put the screen in its group");
        error.to_string()
    })?;
    Ok(to.map(|to| Regrouped { before, to, added }))
}

/// Puts the screen back in the groups it had before the save.
async fn undo_place(
    regrouped: Regrouped,
    screen_id: u8,
    power: MarkerPower,
    client: Option<Client>,
) -> Result<(), String> {
    let client = client.ok_or(NO_HUB)?;
    let undone = regrouped.undo(screen_id, power, &client).await;
    undone.map_err(|error| {
        tracing::warn!(%error, "Could not put the screen back in its groups");
        error.to_string()
    })
}

impl Wizard {
    /// Asks where to save the latest attempt's diagnostic bundle, then has the
    /// camera thread write it. Nothing is written unless the user picks a place.
    pub(crate) fn save_attempt(&mut self, cx: &mut Context<Self>) {
        if self.attempt_saving {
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
                this.attempt_status = None;
                this.attempt_saving = true;
                this.send(Command::SaveAttempt { path }, cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// Whether saving replaces a calibration.
    pub(crate) fn replaces(&self) -> bool {
        self.saved[usize::from(self.screen_id())]
    }

    /// Saves the calibration. One it replaces can be put back with [`Self::undo_save`].
    pub(crate) fn save(&mut self, cx: &mut Context<Self>) {
        if self.saving {
            return;
        }
        let Some(finished) = self.finished.clone() else {
            return;
        };
        let screen_id = self.screen_id();
        self.saving = true;
        self.save_error = None;
        self.undone = None;
        cx.notify();
        let key = self.selected.clone();
        let kind = self.kind();
        let remember = key.clone().map(|key| (key, kind));
        let calibration = ScreenCalibration {
            marker_power: self.marker_power(),
            ..finished.outcome(self.use_measured).calibration.clone()
        };
        let session = self.session;
        let placement = self
            .group_choice
            .read(cx)
            .placement(screen_id, self.marker_power(), cx);
        let before = self.group_choice.read(cx).groups_with(screen_id, cx);
        let client = cx.global::<HubHandle>().0.read(cx).client();
        let write = write_calibration(
            calibration,
            screen_id,
            remember,
            self.ui_state_writer.clone(),
        );
        let write = runtime::spawn(async move {
            let written = write.await?;
            let (group, regrouped) = match placement {
                None => (None, None),
                Some((placement, name)) => match place(placement, before, client).await {
                    Ok(regrouped) => (Some(Ok(name)), regrouped),
                    Err(error) => (Some(Err(error)), None),
                },
            };
            Ok::<_, eros::ErrorUnion>((written, group, regrouped))
        });
        self.save_task = Some(cx.spawn(async move |this, cx| {
            let written = write
                .await
                .map_err(eros::ErrorUnion::from)
                .and_then(|result| result);
            let _ = this.update(cx, |this, cx| {
                // Leaving or restarting the wizard must not be undone by a late save.
                if this.session != session || this.stage != Stage::Review {
                    return;
                }
                match written {
                    Ok((written, group, regrouped)) => {
                        let remembered_before = this.remembered_screen;
                        if let Some(monitor) = key {
                            this.remembered_screen = Some(screen_id);
                            this.ui_state.remember_display_kind(monitor.key, kind);
                        }
                        this.saved = written.screens;
                        this.saving = false;
                        this.saved_to = Some(SavedInfo {
                            screen_id,
                            path: written.path,
                            replaced: written.replaced,
                            remembered_before,
                            group,
                            regrouped,
                        });
                        this.set_stage(Stage::Saved, cx);
                    }
                    Err(e) => {
                        this.saving = false;
                        tracing::error!("could not save the calibration: {e:?}");
                        this.save_error = Some(crate::error_message(&e));
                        cx.notify();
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
        let Some((screen_id, replaced, remembered_before, regrouped)) =
            self.saved_to.as_ref().and_then(|saved| {
                Some((
                    saved.screen_id,
                    saved.replaced.clone()?,
                    saved.remembered_before,
                    saved.regrouped.clone(),
                ))
            })
        else {
            return;
        };
        self.saving = true;
        self.save_error = None;
        cx.notify();
        let session = self.session;
        let displays = replaced.displays.clone();
        let client = cx.global::<HubHandle>().0.read(cx).client();
        let power = replaced.correction.previous.marker_power;
        let undo = undo_save(replaced, self.ui_state_writer.clone());
        let undo = runtime::spawn(async move {
            let screens = undo.await?;
            // The hub needs the earlier calibration first, in case its marker power was different.
            let group_error = match regrouped {
                None => None,
                Some(regrouped) => undo_place(regrouped, screen_id, power, client).await.err(),
            };
            Ok::<_, eros::ErrorUnion>((screens, group_error))
        });
        self.save_task = Some(cx.spawn(async move |this, cx| {
            let undone = undo
                .await
                .map_err(eros::ErrorUnion::from)
                .and_then(|result| result);
            let _ = this.update(cx, |this, cx| {
                if this.session != session || this.stage != Stage::Saved {
                    return;
                }
                this.saving = false;
                match undone {
                    Ok((screens, group_error)) => {
                        if let Some(displays) = displays {
                            displays.put_back(&mut this.ui_state);
                            this.remembered_screen = remembered_before;
                        }
                        this.saved = screens;
                        this.saved_to = None;
                        this.undone = Some(Undone {
                            screen_id,
                            group_error,
                        });
                        this.set_stage(Stage::Review, cx);
                    }
                    Err(e) => {
                        tracing::error!("could not put back the calibration: {e:?}");
                        this.save_error = Some(crate::error_message(&e));
                        cx.notify();
                    }
                }
            });
        }));
    }
}
