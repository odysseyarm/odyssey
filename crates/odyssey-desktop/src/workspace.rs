//! App-wide selection and calibration state that the pages share.
//!
//! [`Workspace`] holds the selected tracker, the display list, each tracker's alignment state, and
//! which saved screen calibration belongs to which display, as read from the hub's config files.
//! The shell makes it a GPUI global through [`WorkspaceHandle`].

use std::collections::HashMap;

use gpui::{App, AppContext as _, Context, Entity, Global, Subscription, Task};
use odyssey_autocalib::session::{Correction, corrections, restore};
use odyssey_hub_common::config::{self, MonitorKey};

use crate::components::screen_picker::MonitorSelection;
use crate::hub::HubHandle;
use crate::runtime;
use crate::views::calibrate::automatic::screens::screen_label;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Alignment {
    #[default]
    NotVerified,
    Applied,
    Saved,
}

pub(crate) struct Workspace {
    pub(crate) monitors: Entity<MonitorSelection>,
    pub(crate) selected_device: Option<[u8; 6]>,
    pub(crate) calibrations: HashMap<MonitorKey, u8>,
    pub(crate) saved_calibration_ids: Vec<u8>,
    /// The hub's automatic corrections per calibrated screen id, newest first.
    pub(crate) corrections: HashMap<u8, Vec<Correction>>,
    pub(crate) calibration_loading: bool,
    pub(crate) calibration_error: Option<String>,
    /// The screen whose history the Screens page opens with, when another page links to it.
    pub(crate) show_history: Option<u8>,
    calibration_task: Option<Task<()>>,
    alignments: HashMap<[u8; 6], Alignment>,
    _hub: Subscription,
}

#[derive(Clone)]
pub(crate) struct WorkspaceHandle(pub(crate) Entity<Workspace>);

impl Global for WorkspaceHandle {}

impl Workspace {
    pub(crate) fn new(cx: &mut Context<Self>) -> Self {
        let hub = cx.global::<HubHandle>().0.clone();
        let subscription = cx.observe(&hub, |this, hub, cx| {
            let only_device = match hub.read(cx).devices.as_slice() {
                [device] => Some(device.uuid),
                _ => None,
            };
            if this.selected_device.is_none() && only_device.is_some() {
                this.selected_device = only_device;
                cx.notify();
            }
        });
        let selected_device = match hub.read(cx).devices.as_slice() {
            [device] => Some(device.uuid),
            _ => None,
        };
        let mut workspace = Self {
            monitors: cx.new(MonitorSelection::new),
            selected_device,
            calibrations: HashMap::new(),
            saved_calibration_ids: Vec::new(),
            corrections: HashMap::new(),
            calibration_loading: true,
            calibration_error: None,
            show_history: None,
            calibration_task: None,
            alignments: HashMap::new(),
            _hub: subscription,
        };
        workspace.refresh_calibrations(cx);
        workspace
    }

    pub(crate) fn select_device(&mut self, uuid: [u8; 6], cx: &mut Context<Self>) {
        self.selected_device = Some(uuid);
        cx.notify();
    }

    pub(crate) fn alignment(&self, uuid: [u8; 6]) -> Alignment {
        self.alignments.get(&uuid).copied().unwrap_or_default()
    }

    pub(crate) fn set_alignment(
        &mut self,
        uuid: [u8; 6],
        state: Alignment,
        cx: &mut Context<Self>,
    ) {
        self.alignments.insert(uuid, state);
        cx.notify();
    }

    /// The attached display linked to screen `id`, with its index in the display list.
    pub(crate) fn display_of_screen(&self, id: u8, cx: &App) -> Option<(usize, MonitorKey)> {
        let monitors = self.monitors.read(cx).monitors();
        let index = monitors
            .iter()
            .position(|monitor| self.calibrations.get(&monitor.key) == Some(&id))?;
        Some((index, monitors[index].key.clone()))
    }

    /// `Screen 1 · Display 2`, or only the screen when no attached display is linked to it.
    pub(crate) fn screen_name(&self, id: u8, cx: &App) -> String {
        match self.display_of_screen(id, cx) {
            Some((index, _)) => format!("{} · Display {}", screen_label(id), index + 1),
            None => screen_label(id),
        }
    }

    pub(crate) fn refresh_calibrations(&mut self, cx: &mut Context<Self>) {
        self.calibration_loading = true;
        self.calibration_error = None;
        let load = runtime::spawn(async {
            let state = config::ui_state_async().await;
            let error = state.corruption_info().map(|(path, error)| {
                format!(
                    "Couldn't read which display each calibration belongs to. Calibrate the screen again. ({}: {error})",
                    path.display()
                )
            });
            let state = state.into_value();
            let saved = config::screen_calibrations_async().await;
            let corrupt = !saved.corrupted_screens.is_empty();
            let saved_calibration_ids: Vec<_> =
                saved.calibrations.iter().map(|(id, _)| *id).collect();
            let calibrations = calibration_assignments(state, &saved_calibration_ids);
            let (saved_calibration_ids, found) = tokio::task::spawn_blocking(move || {
                let found = config::screens_dir().map_or_else(
                    |_| HashMap::new(),
                    |dir| {
                        saved_calibration_ids
                            .iter()
                            .copied()
                            .filter_map(|id| Some((id, corrections(&dir, id).ok()?)))
                            .filter(|(_, list)| !list.is_empty())
                            .collect()
                    },
                );
                (saved_calibration_ids, found)
            })
            .await?;
            let error = error.or_else(|| {
                corrupt.then(|| {
                    "Couldn't read one of the saved screen calibrations. Calibrate the screen again."
                        .to_owned()
                })
            });
            Ok::<_, tokio::task::JoinError>((calibrations, saved_calibration_ids, found, error))
        });
        self.calibration_task = Some(cx.spawn(async move |this, cx| {
            let result = load.await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(Ok((calibrations, saved_calibration_ids, found, error))) => {
                        this.calibrations = calibrations;
                        this.saved_calibration_ids = saved_calibration_ids;
                        this.corrections = found;
                        this.calibration_error = error;
                    }
                    Err(error) | Ok(Err(error)) => {
                        this.calibration_error = Some(format!(
                            "Couldn't read the saved calibrations. To try again, select Check again. ({error})"
                        ));
                    }
                }
                this.calibration_loading = false;
                cx.notify();
            });
        }));
    }

    /// Puts an earlier calibration back, then rereads the calibrations. The hub reloads the
    /// file on its own.
    pub(crate) fn restore_correction(&mut self, id: u8, at_unix_ms: u64, cx: &mut Context<Self>) {
        let Some(correction) = self
            .corrections
            .get(&id)
            .and_then(|history| history.iter().find(|c| c.at_unix_ms == at_unix_ms))
            .cloned()
        else {
            return;
        };
        self.calibration_loading = true;
        cx.notify();
        let done = runtime::spawn(async move {
            tokio::task::spawn_blocking(move || {
                let dir = config::screens_dir().map_err(std::io::Error::other)?;
                restore(&dir, &correction)
            })
            .await
            .map_err(std::io::Error::other)?
        });
        cx.spawn(async move |this, cx| {
            let result = done.await.map_err(std::io::Error::other).and_then(|result| result);
            let _ = this.update(cx, |this, cx| match result {
                Ok(_) => this.refresh_calibrations(cx),
                Err(error) => {
                    this.calibration_loading = false;
                    this.calibration_error = Some(format!(
                        "Couldn't finish restoring the calibration. Select Check again to see the saved calibration. ({error})"
                    ));
                    cx.notify();
                }
            });
        })
        .detach();
    }
}

fn calibration_assignments(
    state: config::UiState,
    saved_calibration_ids: &[u8],
) -> HashMap<MonitorKey, u8> {
    let mut candidates = HashMap::new();
    for entry in state.calibration_screens {
        let mut monitor = entry.monitor;
        let exact = monitor.name.take().is_none();
        let screen = Some(entry.screen_id);
        candidates
            .entry(monitor)
            .and_modify(|(existing, has_exact): &mut (Option<u8>, bool)| {
                if exact && !*has_exact {
                    *existing = screen;
                    *has_exact = true;
                } else if exact == *has_exact && *existing != screen {
                    *existing = None;
                }
            })
            .or_insert((screen, exact));
    }
    candidates
        .into_iter()
        .filter_map(|(monitor, (screen, _))| {
            screen
                .filter(|screen| saved_calibration_ids.contains(screen))
                .map(|screen| (monitor, screen))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn monitor() -> MonitorKey {
        MonitorKey {
            name: None,
            x: 0,
            y: 0,
            width: 1920,
            height: 1080,
        }
    }

    #[test]
    fn saved_calibration_does_not_require_or_infer_monitor_assignment() {
        let assignments = calibration_assignments(config::UiState::default(), &[0]);
        assert_eq!(assignments.get(&monitor()), None);
    }

    #[test]
    fn explicit_assignment_requires_valid_saved_screen() {
        let mut state = config::UiState::default();
        state.remember_calibration_screen(monitor(), 2);
        assert_eq!(
            calibration_assignments(state.clone(), &[2]).get(&monitor()),
            Some(&2)
        );
        assert_eq!(calibration_assignments(state, &[0]).get(&monitor()), None);
    }

    #[test]
    fn legacy_named_assignment_matches_current_gpui_identity() {
        let mut state = config::UiState::default();
        let mut legacy = monitor();
        legacy.name = Some("Display".into());
        state.remember_calibration_screen(legacy, 2);
        assert_eq!(
            calibration_assignments(state, &[2]).get(&monitor()),
            Some(&2)
        );
    }

    #[test]
    fn conflicting_legacy_assignments_remain_unknown() {
        let mut state = config::UiState::default();
        let mut first = monitor();
        first.name = Some("First".into());
        let mut second = monitor();
        second.name = Some("Second".into());
        state.remember_calibration_screen(first, 1);
        state.remember_calibration_screen(second, 2);
        assert_eq!(
            calibration_assignments(state, &[1, 2]).get(&monitor()),
            None
        );
    }

    #[test]
    fn current_assignment_takes_precedence_over_legacy_in_either_order() {
        let mut state = config::UiState::default();
        let mut legacy = monitor();
        legacy.name = Some("Legacy".into());
        state.remember_calibration_screen(legacy, 1);
        state.remember_calibration_screen(monitor(), 2);
        assert_eq!(
            calibration_assignments(state.clone(), &[1, 2]).get(&monitor()),
            Some(&2)
        );
        state.calibration_screens.reverse();
        assert_eq!(
            calibration_assignments(state, &[1, 2]).get(&monitor()),
            Some(&2)
        );
    }

    #[test]
    fn missing_current_assignment_does_not_revive_legacy_assignment() {
        let mut state = config::UiState::default();
        let mut legacy = monitor();
        legacy.name = Some("Legacy".into());
        state.remember_calibration_screen(legacy, 1);
        state.remember_calibration_screen(monitor(), 2);
        assert_eq!(calibration_assignments(state, &[1]).get(&monitor()), None);
    }

    #[test]
    fn legacy_assignment_does_not_follow_changed_bounds() {
        let mut state = config::UiState::default();
        let mut legacy = monitor();
        legacy.name = Some("Legacy".into());
        legacy.x += 1920;
        state.remember_calibration_screen(legacy, 2);
        assert_eq!(calibration_assignments(state, &[2]).get(&monitor()), None);
    }
}
