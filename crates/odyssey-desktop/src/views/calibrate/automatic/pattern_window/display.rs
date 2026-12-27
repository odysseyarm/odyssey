//! Opening the pattern window and keeping it tied to the wizard.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use gpui::{
    App, AppContext as _, DisplayId, TitlebarOptions, Window, WindowBounds, WindowHandle,
    WindowOptions,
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

type Change = Box<dyn FnOnce(&mut PatternView, &mut Window)>;

/// The window, which opens a moment after it was asked for.
enum PatternWindow {
    /// What to change once it is open, in order.
    Opening(Vec<Change>),
    Open(WindowHandle<PatternView>),
}

impl PatternDisplay {
    fn open_window(&self) -> Option<WindowHandle<PatternView>> {
        match *self.window.borrow() {
            PatternWindow::Opening(_) => None,
            PatternWindow::Open(window) => Some(window),
        }
    }

    /// Changes the window now, or as soon as it is open.
    fn change(&self, change: impl FnOnce(&mut PatternView, &mut Window) + 'static, cx: &mut App) {
        if let PatternWindow::Opening(changes) = &mut *self.window.borrow_mut() {
            changes.push(Box::new(change));
            return;
        }
        if let Some(window) = self.open_window() {
            let _ = window.update(cx, |view, window, cx| {
                change(view, window);
                cx.notify();
            });
        }
    }

    pub(crate) fn marker_positions(
        &self,
        gap_m: f64,
        cx: &mut App,
    ) -> Option<super::guide::Placement> {
        self.open_window()?
            .update(cx, |view, window, _| {
                view.guide.as_ref()?.positions(window, gap_m)
            })
            .ok()
            .flatten()
    }

    /// Puts the markers at `ticks`, such as where a saved calibration has them.
    pub(crate) fn place_markers(&self, ticks: [[f64; 2]; 6], size_m: [f64; 2], cx: &mut App) {
        self.change(
            move |view, window| {
                view.guide = Some(Box::new(super::guide::Guide::placed(ticks, size_m, window)));
            },
            cx,
        );
    }

    pub(crate) fn show(&self, mode: PatternMode, cx: &mut App) {
        self.change(move |view, _| view.set_mode(mode), cx);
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
    let window = Rc::new(RefCell::new(PatternWindow::Opening(Vec::new())));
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
        if let PatternWindow::Opening(changes) = opened.replace(PatternWindow::Open(window)) {
            let _ = window.update(cx, |view, window, cx| {
                for change in changes {
                    change(view, window);
                }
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

    /// Shows the placement guides with a layout that differs from the standard one, and returns
    /// where the markers are.
    fn placed(before_it_opens: bool, cx: &mut TestAppContext) -> [[f64; 2]; 6] {
        const SAVED: [[f64; 2]; 6] = [
            [0.2, 0.0],
            [0.6, 0.0],
            [1.0, 0.3],
            [1.0, 0.7],
            [0.4, 1.0],
            [0.0, 0.4],
        ];
        let (events, _lost) = tokio::sync::mpsc::unbounded_channel();
        let place = |display: &PatternDisplay, cx: &mut TestAppContext| {
            cx.update(|cx| display.place_markers(SAVED, [1.6, 0.9], cx));
        };
        let display = cx.update(|cx| {
            let on = cx.primary_display().expect("the test display").id();
            open(
                on,
                (1600, 900),
                Pattern::new(16.0 / 9.0),
                PatternMode::ManualPlacement,
                events,
                cx,
            )
            .expect("the test display is attached")
        });
        if before_it_opens {
            assert!(display.open_window().is_none());
            place(&display, cx);
        }
        cx.run_until_parked();
        if !before_it_opens {
            place(&display, cx);
        }
        cx.update(|cx| {
            let ticks = display
                .marker_positions(0.0, cx)
                .expect("a valid layout")
                .ticks;
            display.close(cx);
            ticks
        })
    }

    #[gpui::test]
    fn a_saved_layout_that_arrives_before_the_window_is_used(cx: &mut TestAppContext) {
        crate::test_app::start(cx);
        assert_eq!(placed(true, cx), placed(false, cx));
    }
}
