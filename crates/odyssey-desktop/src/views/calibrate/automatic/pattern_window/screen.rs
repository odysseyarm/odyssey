//! The view inside the pattern window.

use std::cell::Cell;
use std::rc::Rc;

use gpui::{
    Context, FocusHandle, InteractiveElement as _, IntoElement, KeyDownEvent, ParentElement as _,
    Render, Styled as _, Window, black, div,
};
use odyssey_autocalib::pattern::Pattern;
use tokio::sync::mpsc::UnboundedSender;

use super::guide::Guide;
use super::mode::{CARD_BIG_STEPS, PatternEvent, PatternLoss, PatternMode};
use super::pictures::{
    Scale, card_picture, countdown, manual_aim_picture, pattern_picture, phone_picture,
    ruler_picture,
};
use crate::theme;

pub(crate) struct PatternView {
    pattern: Rc<Pattern>,
    /// The display's size in the units the ruler and card are drawn in.
    pixels: (u32, u32),
    mode: PatternMode,
    events: UnboundedSender<PatternEvent>,
    /// Set by the wizard when it closes this window, so that is not reported.
    wizard_closed: Rc<Cell<bool>>,
    focus: FocusHandle,
    pub(super) guide: Option<Box<Guide>>,
}

impl PatternView {
    pub(super) fn new(
        pattern: Pattern,
        pixels: (u32, u32),
        mode: PatternMode,
        events: UnboundedSender<PatternEvent>,
        wizard_closed: Rc<Cell<bool>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        cx.on_release(|this, _| {
            if !this.wizard_closed.get() {
                let _ = this.events.send(PatternEvent::Lost(PatternLoss::Closed));
            }
        })
        .detach();
        Self {
            pattern: Rc::new(pattern),
            pixels,
            mode,
            guide: None,
            events,
            wizard_closed,
            focus,
        }
    }

    pub(super) fn set_mode(&mut self, mode: PatternMode) {
        self.mode = mode;
    }

    /// Escape closes the window. Enter dismisses helpers or starts aiming after placement.
    fn on_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let helper_picture = matches!(
            self.mode,
            PatternMode::Ruler { .. } | PatternMode::Card { .. }
        );
        if matches!(self.mode, PatternMode::ManualPlacement) && event.keystroke.key != "escape" {
            if let Some(guide) = self.guide.as_mut()
                && guide.key(event, window, cx)
            {
                let _ = self.events.send(PatternEvent::Capture);
            }
            return;
        }
        let card = matches!(self.mode, PatternMode::Card { .. });
        let manual_aim = matches!(self.mode, PatternMode::ManualAim { .. });
        let nudge = |steps: i32| {
            let _ = self.events.send(PatternEvent::Nudge(steps));
        };
        match event.keystroke.key.as_str() {
            "escape" => window.remove_window(),
            "enter" if helper_picture => window.remove_window(),
            "up" if manual_aim => {
                let _ = self.events.send(PatternEvent::Brightness(1));
            }
            "down" if manual_aim => {
                let _ = self.events.send(PatternEvent::Brightness(-1));
            }
            "up" | "right" if card => nudge(1),
            "down" | "left" if card => nudge(-1),
            "pageup" if card => nudge(CARD_BIG_STEPS),
            "pagedown" if card => nudge(-CARD_BIG_STEPS),
            _ => {}
        }
    }
}

impl Render for PatternView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let viewport = window.viewport_size();
        let (screen_w, screen_h) = (f64::from(self.pixels.0), f64::from(self.pixels.1));
        let scale = Scale {
            width: screen_w,
            height: screen_h,
            x: f32::from(viewport.width) / self.pixels.0.max(1) as f32,
            y: f32::from(viewport.height) / self.pixels.1.max(1) as f32,
        };
        // The instructions' gray is the same in both themes and legible on black.
        let hint = theme::palette(cx).fg_faint;
        let picture = match self.mode {
            PatternMode::Pattern => pattern_picture(Rc::clone(&self.pattern)),
            PatternMode::Phone { ref url } => phone_picture(scale, &self.pattern, url),
            PatternMode::ManualPlacement => self
                .guide
                .get_or_insert_with(|| Box::new(Guide::new()))
                .render(window, cx, self.events.clone()),
            PatternMode::ManualAim {
                index,
                ref status,
                progress,
                ref spots,
                ref guide,
                ref brightness,
            } => manual_aim_picture(
                scale,
                index,
                status.clone(),
                progress,
                spots,
                guide.clone(),
                brightness.as_ref(),
            ),
            PatternMode::Black => div().into_any_element(),
            PatternMode::Ruler {
                line_px,
                covers_wizard,
            } => ruler_picture(line_px, covers_wizard, scale, hint),
            PatternMode::Card {
                width_px,
                covers_wizard,
            } => card_picture(width_px, covers_wizard, scale, hint),
            PatternMode::Countdown(seconds) => countdown(seconds),
        };
        div()
            .id("pattern")
            .size_full()
            .bg(black())
            .overflow_hidden()
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::on_key))
            .child(picture)
    }
}
