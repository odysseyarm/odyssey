use gpui::test::TestWindowExt as _;
use gpui::{Bounds, Pixels, TestAppContext};

use super::device_state::{Failure, Operation};
use super::history::tests::event_at;
use super::*;
use crate::workspace::Alignment;

const TRACKER: [u8; 6] = [7; 6];

type Change = fn(&mut ZeroView, &mut Window, &mut Context<ZeroView>);

/// The Zero window for one tracker, on a display that is calibrated as screen 3.
fn open_zero(cx: &mut TestAppContext) -> WindowHandle<ZeroView> {
    crate::test_app::start(cx);
    let window = cx.add_window(|window, cx| {
        let monitor = cx.primary_display().expect("the test display").id();
        ZeroView::new(monitor, window, cx)
    });
    window
        .update(cx, |zero, window, cx| {
            let screen = ScreenId::new(3);
            let monitor = zero.monitor;
            zero.workspace.update(cx, |workspace, _| {
                workspace.calibration_loading = false;
                workspace.saved_calibration_ids = vec![screen];
                workspace.calibrations.insert(monitor, screen);
                workspace.selected_device = Some(TRACKER);
            });
            connect(zero, true, window, cx);
            zero.controls[&TRACKER].update(cx, |controls, _| {
                controls.settings_pending = false;
                controls.delay_loaded = true;
            });
        })
        .expect("test window open");
    window
}

fn connect(zero: &mut ZeroView, on: bool, window: &mut Window, cx: &mut Context<ZeroView>) {
    zero.hub.clone().update(cx, |hub, _| {
        hub.devices = on
            .then(|| crate::test_app::tracker(TRACKER))
            .into_iter()
            .collect();
    });
    zero.sync_devices(window, cx);
}

fn see(zero: &mut ZeroView, screen: Option<u8>, cx: &mut Context<ZeroView>) {
    zero.tracking.clear();
    if let Some(screen) = screen {
        let mut event = event_at(1);
        event.screen_id = ScreenId::new(screen);
        event.aimpoint.x = 0.5;
        zero.tracking.insert(TRACKER, (event, Instant::now()));
    }
    zero.refresh_readiness(cx);
}

/// People look at the target, and see the panel from the corner of their eye.
#[gpui::test]
fn nothing_in_the_panel_moves_when_the_tracker_or_its_zero_changes(cx: &mut TestAppContext) {
    let window = open_zero(cx);
    let places = |cx: &mut TestAppContext| -> Vec<Bounds<Pixels>> {
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            [
                "zero-capture",
                "zero-each-shot",
                "zero-save",
                "zero-undo",
                "zero-reset",
                "zero-clear",
                "zero-delay-set",
            ]
            .map(|id| window.find(id).bounds())
            .into()
        })
        .expect("test window open")
    };
    let before = places(cx);
    let trackers: [(&str, Change); 7] = [
        ("ready", |zero, _, cx| see(zero, Some(3), cx)),
        ("no markers", |zero, _, cx| see(zero, None, cx)),
        ("another screen", |zero, _, cx| see(zero, Some(4), cx)),
        ("zero on each shot", |zero, _, cx| {
            zero.zero_on_each_shot = true;
            see(zero, Some(3), cx);
        }),
        ("not calibrated", |zero, _, cx| {
            zero.workspace
                .update(cx, |workspace, _| workspace.calibrations.clear());
        }),
        ("unplugged", |zero, window, cx| {
            connect(zero, false, window, cx);
        }),
        ("plugged in again", |zero, window, cx| {
            connect(zero, true, window, cx);
        }),
    ];
    for (name, change) in trackers {
        window.update(cx, change).expect("test window open");
        assert_eq!(places(cx), before, "{name}");
    }
    for operation in Operation::ALL {
        for unknown in [None, Some(false), Some(true)] {
            for finish in [false, true] {
                window
                    .update(cx, |zero, _, cx| {
                        zero.controls[&TRACKER].update(cx, |controls, cx| {
                            let result = unknown.map_or(Ok(()), |unknown| {
                                let message = "The tracker didn't answer.".to_owned();
                                Err(Failure { message, unknown })
                            });
                            if finish {
                                controls.state.finish(operation, result);
                            } else {
                                controls.state.begin(operation);
                            }
                            cx.notify();
                        });
                    })
                    .expect("test window open");
                assert_eq!(places(cx), before, "{operation:?} {unknown:?} {finish}");
            }
        }
    }
}

#[gpui::test]
fn a_shot_zeroes_only_while_zero_on_each_shot_is_ticked(cx: &mut TestAppContext) {
    let window = open_zero(cx);
    window
        .update(cx, |zero, _, cx| {
            let tried = |zero: &ZeroView, cx: &App| {
                // Without a hub, a change of the zero ends in this message.
                zero.controls[&TRACKER].read(cx).state.error.is_some()
            };
            let device = crate::test_app::tracker(TRACKER);
            zero.controls[&TRACKER].update(cx, |controls, _| controls.state.error = None);
            see(zero, Some(3), cx);
            assert!(!zero.zero_on_each_shot, "it starts unticked");
            zero.zero_on_shot(&device, 1, cx);
            assert!(!tried(zero, cx));
            zero.zero_on_each_shot = true;
            zero.zero_on_shot(&device, 1, cx);
            assert!(tried(zero, cx));
        })
        .expect("test window open");
}

/// Closes the Zero window with a zero of this tracker that isn't saved.
pub(crate) fn leave_unsaved(uuid: [u8; 6], cx: &mut TestAppContext) {
    let window = cx.add_window(|window, cx| {
        cx.global::<WorkspaceHandle>()
            .0
            .clone()
            .update(cx, |workspace, cx| {
                workspace.set_alignment(uuid, Alignment::Applied, cx);
            });
        let hub = cx.global::<HubHandle>().0.clone();
        DeviceControls::new(crate::test_app::tracker(uuid), hub, window, cx)
    });
    let controls = window.root(cx).expect("test window open");
    cx.update(|cx| {
        cx.set_global(ZeroWindow::Closed(HashMap::from([(uuid, controls)])));
    });
}

#[gpui::test]
fn an_unsaved_zero_is_remembered_after_the_window_closes(cx: &mut TestAppContext) {
    crate::test_app::start(cx);
    assert_eq!(cx.update(|cx| left_unsaved(cx)), None);
    leave_unsaved(TRACKER, cx);
    assert_eq!(cx.update(|cx| left_unsaved(cx)), Some(TRACKER));
    assert_eq!(cx.update(|cx| unsaved(cx)), Some(TRACKER));
}
