//! What Setup has been asked, and the answers derived from it.

use gpui::{Context, Task};
use odyssey_autocalib::camera::CameraInfo;
use odyssey_common::MarkerPower;
use odyssey_hub_common::config::MonitorKey;

use super::init::read_corrections;
use super::{CAMERA_POLL_INTERVAL, CameraList, Wizard};
use crate::components::screen_picker::MonitorInfo;
use crate::runtime;
use crate::views::calibrate::automatic::kind::{self, DisplayKind, SizeOrigin, SizePlan};
use crate::views::calibrate::automatic::screens::{
    SCREEN_COUNT, default_power, default_screen, high_power_screens, read_saved_screens,
};
use crate::views::calibrate::automatic::settings::{Entered, SizeError, SizeField, parse_entered};
use crate::views::calibrate::automatic::worker::Command;

impl Wizard {
    pub(crate) fn selected_monitor(&self) -> Option<MonitorKey> {
        self.selected.as_ref().map(|monitor| monitor.key.clone())
    }

    /// The name of the display that is calibrated, for the review.
    pub(crate) fn selected_monitor_name(&self) -> &str {
        self.selected
            .as_ref()
            .map_or("this screen", MonitorInfo::display_name)
    }

    /// The screen id Setup shows as chosen.
    pub(crate) fn screen_id(&self) -> u8 {
        self.screen_choice
            .unwrap_or_else(|| default_screen(self.remembered_screen))
    }

    /// The camera Setup shows as chosen: the picked one if it is attached, or
    /// with nothing picked, the only one there is.
    pub(crate) fn camera(&self) -> Option<CameraInfo> {
        let CameraList::Found(list) = &self.cameras else {
            return None;
        };
        let chosen = self.camera_choice.as_deref();
        let by_choice = chosen.and_then(|id| list.iter().find(|c| c.id == id || c.serial == id));
        match (by_choice, list.as_slice()) {
            (Some(camera), _) => Some(camera.clone()),
            (None, [only]) if chosen.is_none() => Some(only.clone()),
            _ => None,
        }
    }

    /// The kind of display Setup shows as chosen: the tech's answer, else the
    /// one used last time on this monitor, else a flat screen.
    pub(crate) fn kind(&self) -> DisplayKind {
        if let Some(chosen) = self.kind_choice {
            return chosen;
        }
        let remembered = self
            .selected
            .as_ref()
            .zip(self.ui_state.as_ref())
            .and_then(|(monitor, state)| state.display_kind(&monitor.key));
        kind::default_kind(remembered)
    }

    /// The marker power Setup shows as chosen: the tech's answer, else the one the screen had, else
    /// the one that suits the kind of display (high for a projector's long throw, low for a TV or
    /// monitor).
    pub(crate) fn marker_power(&self) -> MarkerPower {
        let was_high = self.high_power[usize::from(self.screen_id())];
        self.power_choice
            .unwrap_or_else(|| default_power(was_high, self.kind() == DisplayKind::Projector))
    }

    /// Forgets what was answered about the last display.
    pub(super) fn forget_answers(&mut self) {
        self.screen_choice = None;
        self.clear_typed_size();
        self.size_field = SizeField::Diagonal;
        self.kind_choice = None;
        self.power_choice = None;
    }

    /// Forgets a typed size and closes the field it was typed in.
    pub(crate) fn clear_typed_size(&mut self) {
        self.size_text.clear();
        self.manual_size = false;
    }

    /// Answers "How are the markers powered?".
    pub(crate) fn set_marker_power(&mut self, power: MarkerPower, cx: &mut Context<Self>) {
        self.power_choice = Some(power);
        cx.notify();
    }

    /// Answers "What are you calibrating?". Switching kind clears the size typed
    /// for the other kind.
    pub(crate) fn set_kind(&mut self, kind: DisplayKind, cx: &mut Context<Self>) {
        if self.kind() != kind {
            self.clear_typed_size();
            self.size_field = SizeField::Diagonal;
        }
        self.kind_choice = Some(kind);
        cx.notify();
    }

    /// The field the size box takes: flat screens are sold by diagonal, a
    /// projected picture is also measured by width.
    pub(crate) fn field(&self) -> SizeField {
        match self.kind() {
            DisplayKind::Flat => SizeField::Diagonal,
            DisplayKind::Projector => self.size_field,
        }
    }

    /// The size the tech typed, if any.
    pub(crate) fn entered(&self) -> Result<Option<Entered>, SizeError> {
        parse_entered(&self.size_text, self.field())
    }

    /// Whether flat screens are sized by the camera rather than by what the
    /// display reports. A remembered setting, off until someone turns it on.
    pub(crate) fn prefer_camera_size(&self) -> bool {
        self.camera_size_choice.unwrap_or_else(|| {
            self.ui_state
                .as_ref()
                .is_some_and(|state| state.prefer_camera_size)
        })
    }

    /// Turns the camera-size preference on or off and remembers it.
    pub(crate) fn set_prefer_camera_size(&mut self, on: bool, cx: &mut Context<Self>) {
        self.camera_size_choice = Some(on);
        cx.notify();
        // Enqueue before spawning so rapid toggles are saved in the order they were made.
        let update = self
            .ui_state_writer
            .update(move |state| state.prefer_camera_size = on);
        cx.spawn(async move |_, _| {
            if let Err(e) = update.await {
                tracing::warn!("Failed to save UI state: {e:?}");
            }
        })
        .detach();
    }

    /// The size and edge rule the session will get for the current answers.
    pub(crate) fn size_plan(&self) -> Option<SizePlan> {
        let aspect = self.selected.as_ref()?.aspect()?;
        let entered = self.entered().ok().flatten();
        Some(kind::plan(
            self.kind(),
            self.finding.as_ref(),
            entered,
            aspect,
            self.prefer_camera_size(),
            self.reference_size(),
        ))
    }

    /// Where the size that Setup shows as used comes from, or `None` if the camera measures it.
    ///
    /// A typed size counts before it is a valid number, so that the text above the box doesn't
    /// change back while someone types the "4" of 40.
    pub(crate) fn size_origin(&self) -> Option<SizeOrigin> {
        if !self.size_text.trim().is_empty() {
            return Some(SizeOrigin::Entered);
        }
        self.size_plan()?.origin
    }

    pub(crate) fn can_continue(&self) -> bool {
        self.setup_ready
            && self.selected.is_some()
            && self.camera().is_some()
            && self.entered().is_ok()
            // The display's size decides the plan, so wait until it is read.
            && self.finding.is_some()
    }

    pub(super) fn refresh_corrections(cx: &mut Context<Self>) {
        let read = runtime::spawn(read_corrections());
        cx.spawn(async move |this, cx| {
            let Ok(found) = read.await else { return };
            let _ = this.update(cx, |this, cx| {
                if found.len() == SCREEN_COUNT {
                    this.corrections = found;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(super) fn refresh_saved_screens(cx: &mut Context<Self>) {
        Self::refresh_corrections(cx);
        let read = runtime::spawn(read_saved_screens());
        let high_power = runtime::spawn(high_power_screens());
        cx.spawn(async move |this, cx| {
            let found = read.await.unwrap_or_default();
            let high_power = high_power.await.unwrap_or_default();
            let _ = this.update(cx, |this, cx| {
                this.saved = found;
                this.high_power = high_power;
                cx.notify();
            });
        })
        .detach();
    }

    /// Asks the camera thread for the attached cameras, unless it is still
    /// answering the last request.
    pub(crate) fn request_camera_list(&mut self, cx: &mut Context<Self>) {
        if !self.list_pending {
            self.list_pending = true;
            self.send(Command::ListCameras, cx);
        }
    }

    /// Looks for cameras while Setup is on screen. [`Wizard::set_stage`] drops
    /// the returned task when Setup is left, which is what stops the polling.
    pub(super) fn poll_cameras(cx: &mut Context<Self>) -> Task<()> {
        cx.spawn(async move |this, cx| {
            loop {
                if this.update(cx, Self::request_camera_list).is_err() {
                    break;
                }
                cx.background_executor().timer(CAMERA_POLL_INTERVAL).await;
            }
        })
    }
}
