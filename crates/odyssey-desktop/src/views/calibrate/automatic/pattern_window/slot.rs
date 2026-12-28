//! The place for a view's pattern window.

use gpui::{AnyWindowHandle, App, Context, Task, Window};
use odyssey_autocalib::pattern::{Pattern, Picture};
use tokio::sync::mpsc::unbounded_channel;

use super::display::{self, PatternDisplay};
use super::mode::{PatternEvent, PatternMode};
use super::placement::HostWindow;
use crate::components::screen_picker::MonitorInfo;

/// Holds the one pattern window of the view `V`. It closes the window with the view, and passes on
/// the events of the window it holds, never those of one before it.
pub(crate) struct PatternSlot<V> {
    /// The view's own window, where a picture may land on top of it.
    host: AnyWindowHandle,
    host_window: HostWindow,
    on_event: fn(&mut V, PatternEvent, &mut Window, &mut Context<V>),
    open: Option<(PatternDisplay, Task<()>)>,
}

impl<V: 'static> PatternSlot<V> {
    /// `slot` is where the view keeps this.
    pub(crate) fn new(
        slot: fn(&mut V) -> &mut Self,
        on_event: fn(&mut V, PatternEvent, &mut Window, &mut Context<V>),
        window: &mut Window,
        cx: &mut Context<V>,
    ) -> Self {
        cx.observe_window_bounds(window, move |this, window, cx| {
            slot(this).host_window = HostWindow::of(window, cx);
        })
        .detach();
        cx.on_release(move |this, cx| slot(this).close(cx)).detach();
        Self {
            host: window.window_handle(),
            host_window: HostWindow::of(window, cx),
            on_event,
            open: None,
        }
    }

    pub(crate) fn window(&self) -> Option<&PatternDisplay> {
        self.open.as_ref().map(|(window, _)| window)
    }

    /// Whether a fullscreen picture on `monitor` would cover (part of) the view's own window.
    pub(crate) fn covers_host(&self, monitor: &MonitorInfo, cx: &App) -> bool {
        cx.find_display(monitor.id).is_some() && self.host_window.covered_by(monitor)
    }

    /// Shows `mode` on `monitor` in a new window, which then replaces the one before. `picture`
    /// is the kind that the monitor shows. Returns whether there is such a monitor.
    pub(crate) fn open(
        &mut self,
        monitor: &MonitorInfo,
        picture: Picture,
        mode: PatternMode,
        cx: &mut Context<V>,
    ) -> bool {
        let Some(aspect) = monitor.aspect() else {
            return false;
        };
        let pattern = match mode {
            PatternMode::Phone { .. } => Pattern::with_code(aspect, picture),
            _ => Pattern::without_code(aspect, picture),
        };
        let (events, mut received) = unbounded_channel();
        let Some(window) = display::open(
            monitor.id,
            (monitor.key.width, monitor.key.height),
            pattern,
            mode,
            events,
            cx,
        ) else {
            return false;
        };
        let (host, on_event, closed) = (self.host, self.on_event, window.closed());
        let pump = cx.spawn(async move |this, cx| {
            while let Some(event) = received.recv().await {
                // The view may have closed the window because of the event before this one.
                if closed.get() {
                    break;
                }
                let handled = host.update(cx, |_, window, cx| {
                    this.update(cx, |this, cx| on_event(this, event, window, cx))
                });
                if !matches!(handled, Ok(Ok(()))) {
                    break;
                }
            }
        });
        if let Some((previous, _)) = self.open.replace((window, pump)) {
            previous.close(cx);
        }
        cx.notify();
        true
    }

    pub(crate) fn show(&self, mode: PatternMode, cx: &mut App) {
        if let Some(window) = self.window() {
            window.show(mode, cx);
        }
    }

    pub(crate) fn close(&mut self, cx: &mut App) {
        if let Some((window, _)) = self.open.take() {
            window.close(cx);
        }
    }

    /// Brings the view's own window to the front.
    pub(crate) fn focus_host(&self, cx: &mut App) {
        let host = self.host;
        // Deferred: this may run inside an update of the host window.
        cx.defer(move |cx| {
            let _ = host.update(cx, |_, window, _| crate::window_visibility::raise(window));
        });
    }
}

#[cfg(test)]
mod tests {
    use gpui::{IntoElement, Render, TestAppContext, WindowHandle, div};

    use super::super::mode::PatternLoss;
    use super::*;
    use crate::workspace::WorkspaceHandle;

    struct Host {
        pattern: PatternSlot<Self>,
        lost: Vec<PatternLoss>,
    }

    impl Render for Host {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
        }
    }

    impl Host {
        fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
            Self {
                pattern: PatternSlot::new(
                    |this| &mut this.pattern,
                    |this, event, _, _| {
                        if let PatternEvent::Lost(loss) = event {
                            this.lost.push(loss);
                        }
                    },
                    window,
                    cx,
                ),
                lost: Vec::new(),
            }
        }
    }

    fn open(host: WindowHandle<Host>, cx: &mut TestAppContext) {
        host.update(cx, |host, _, cx| {
            let monitors = cx.global::<WorkspaceHandle>().0.read(cx).monitors.clone();
            let monitor = monitors.read(cx).selected_monitor().cloned();
            let monitor = monitor.expect("the test display");
            assert!(
                host.pattern
                    .open(&monitor, Picture::Flat, PatternMode::Black, cx)
            );
        })
        .expect("test window open");
        cx.run_until_parked();
    }

    #[gpui::test]
    fn there_is_one_window_and_it_goes_with_its_view(cx: &mut TestAppContext) {
        crate::test_app::start(cx);
        let host = cx.add_window(Host::new);
        open(host, cx);
        assert_eq!(cx.windows().len(), 2);
        open(host, cx);
        assert_eq!(cx.windows().len(), 2);
        host.update(cx, |host, window, _| {
            assert!(host.lost.is_empty(), "the view replaced it itself");
            window.remove_window();
        })
        .expect("test window open");
        cx.run_until_parked();
        assert_eq!(cx.windows().len(), 0);
    }

    #[gpui::test]
    fn a_window_that_someone_closes_is_lost(cx: &mut TestAppContext) {
        crate::test_app::start(cx);
        let host = cx.add_window(Host::new);
        open(host, cx);
        for window in cx.windows() {
            if window != host.into() {
                window
                    .update(cx, |_, window, _| window.remove_window())
                    .expect("the pattern window is open");
            }
        }
        cx.run_until_parked();
        let lost = host.update(cx, |host, _, _| host.lost.clone());
        assert_eq!(lost.expect("test window open"), [PatternLoss::Closed]);
    }
}
