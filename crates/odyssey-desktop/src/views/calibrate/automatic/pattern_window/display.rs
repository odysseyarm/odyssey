//! Opening the pattern window and keeping it tied to the wizard.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use gpui::{
    App, AppContext as _, DisplayId, TitlebarOptions, WindowBounds, WindowHandle, WindowOptions,
};
use odyssey_autocalib::pattern::Pattern;
use tokio::sync::mpsc::UnboundedSender;

use super::mode::{PatternEvent, PatternLoss, PatternMode};
use super::screen::PatternView;

/// How long a window manager gets to honor the fullscreen request before the
/// window is checked to be on the right monitor.
const PLACEMENT_CHECK_DELAY: Duration = Duration::from_millis(800);

/// An open pattern window. [`PatternDisplay::close`] closes it; a window the
/// wizard did not close reports itself lost through the wizard's event channel.
pub(crate) struct PatternDisplay {
    window: Rc<RefCell<PatternWindow>>,
    wizard_closed: Rc<Cell<bool>>,
}

/// The window, which opens a moment after it was asked for.
enum PatternWindow {
    /// What to show once it is open, if that changed meanwhile.
    Opening(Option<PatternMode>),
    Open(WindowHandle<PatternView>),
}

impl PatternDisplay {
    fn open_window(&self) -> Option<WindowHandle<PatternView>> {
        match *self.window.borrow() {
            PatternWindow::Opening(_) => None,
            PatternWindow::Open(window) => Some(window),
        }
    }

    /// Changes the picture now, or as soon as the window is open.
    pub(crate) fn show(&self, mode: PatternMode, cx: &mut App) {
        if let PatternWindow::Opening(next) = &mut *self.window.borrow_mut() {
            *next = Some(mode);
            return;
        }
        if let Some(window) = self.open_window() {
            let _ = window.update(cx, |view, _, cx| {
                view.set_mode(mode);
                cx.notify();
            });
        }
    }

    /// Becomes true when the wizard closes the window.
    pub(super) fn closed(&self) -> Rc<Cell<bool>> {
        Rc::clone(&self.wizard_closed)
    }

    /// Closes the window without reporting it lost.
    pub(crate) fn close(self, cx: &mut App) {
        self.wizard_closed.set(true);
        if let Some(window) = self.open_window() {
            let _ = window.update(cx, |_, window, _| window.remove_window());
        }
    }
}

/// Opens a borderless fullscreen window on `display`, which is `pixels` big in
/// the units the pictures are laid out in. `events` hears about it if the
/// window goes away or lands on the wrong display while the wizard still wants
/// it, and about the card frame being resized from the keyboard.
pub(crate) fn open(
    display: DisplayId,
    pixels: (u32, u32),
    pattern: Pattern,
    initial: PatternMode,
    events: UnboundedSender<PatternEvent>,
    cx: &mut App,
) -> Option<PatternDisplay> {
    let bounds = cx.find_display(display)?.bounds();
    let wizard_closed = Rc::new(Cell::new(false));
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Fullscreen(bounds)),
        titlebar: Some(TitlebarOptions {
            title: Some("Calibration pattern".into()),
            ..Default::default()
        }),
        display_id: Some(display),
        ..Default::default()
    };
    let opening = cx.open_window(options, {
        let events = events.clone();
        let wizard_closed = Rc::clone(&wizard_closed);
        move |window, cx| {
            cx.new(|cx| {
                PatternView::new(pattern, pixels, initial, events, wizard_closed, window, cx)
            })
        }
    });
    let window = Rc::new(RefCell::new(PatternWindow::Opening(None)));
    let opened = Rc::clone(&window);

    // Fullscreen is a request. If the window manager put the window on
    // another display anyway, the wizard must not go on with the camera
    // looking at the wrong screen.
    let closed = Rc::clone(&wizard_closed);
    cx.spawn(async move |cx| {
        let window = match opening.await {
            Ok(window) => window,
            Err(error) => {
                tracing::error!("could not open the pattern window: {error:#}");
                if !closed.get() {
                    let _ = events.send(PatternEvent::Lost(PatternLoss::Closed));
                }
                return;
            }
        };
        if closed.get() {
            let _ = window.update(cx, |_, window, _| window.remove_window());
            return;
        }
        if let PatternWindow::Opening(Some(mode)) = opened.replace(PatternWindow::Open(window)) {
            let _ = window.update(cx, |view, _, cx| {
                view.set_mode(mode);
                cx.notify();
            });
        }
        cx.background_executor().timer(PLACEMENT_CHECK_DELAY).await;
        if closed.get() {
            return;
        }
        let landed = cx.update(|cx| {
            window
                .update(cx, |_, window, cx| {
                    let landed = window.display(cx)?.id();
                    if landed == display && !window.is_fullscreen() {
                        window.toggle_fullscreen();
                    }
                    Some(landed)
                })
                .ok()
                .flatten()
        });
        if landed.is_some_and(|landed| landed != display) {
            let _ = events.send(PatternEvent::Lost(PatternLoss::WrongMonitor));
        }
    })
    .detach();

    Some(PatternDisplay {
        window,
        wizard_closed,
    })
}

#[cfg(all(test, feature = "ui-automation"))]
mod tests {
    use gpui::TestAppContext;

    use super::*;

    #[gpui::test]
    fn a_picture_that_is_asked_for_before_the_window_opens_is_shown(cx: &mut TestAppContext) {
        crate::test_app::start(cx);
        let (events, _lost) = tokio::sync::mpsc::unbounded_channel();
        let display = cx.update(|cx| {
            let on = cx.primary_display().expect("the test display").id();
            open(
                on,
                (1600, 900),
                Pattern::new(16.0 / 9.0),
                PatternMode::Black,
                events,
                cx,
            )
            .expect("the test display is attached")
        });
        assert!(display.open_window().is_none());
        cx.update(|cx| display.show(PatternMode::Pattern, cx));
        cx.run_until_parked();
        let window = display.open_window().expect("it is open now");
        let shown = window.read_with(cx, |view, _| view.mode.clone());
        assert_eq!(shown.expect("test window open"), PatternMode::Pattern);
        cx.update(|cx| display.close(cx));
    }
}
