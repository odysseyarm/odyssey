use gpui::test::TestWindowExt as _;
use gpui::{Bounds, Modifiers, Pixels, TestAppContext, VisualTestContext, point, size};

use super::device_state::{Failure, Operation, ZeroingShots};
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
            let monitor = zero.monitor;
            zero.workspace.update(cx, |workspace, cx| {
                workspace.have_calibrated(monitor, ScreenId::new(3), cx);
                workspace.selected_device = Some(TRACKER);
            });
            connect(zero, true, window, cx);
            zero.controls[&TRACKER].update(cx, |controls, _| {
                controls.settings_pending = false;
                controls.lookback_loaded = true;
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
                "zero-next-shot",
                "zero-every-shot",
                "zero-save",
                "zero-undo",
                "zero-reset",
                "zero-clear",
                "zero-lookback-set",
            ]
            .map(|id| window.find(id).bounds())
            .into()
        })
        .expect("test window open")
    };
    let before = places(cx);
    let trackers: [(&str, Change); 8] = [
        ("ready", |zero, _, cx| see(zero, Some(3), cx)),
        ("no markers", |zero, _, cx| see(zero, None, cx)),
        ("another screen", |zero, _, cx| see(zero, Some(4), cx)),
        ("zero on the next shot", |zero, _, cx| {
            zero.choose_zeroing_shots(ZeroingShots::Next, cx);
            see(zero, Some(3), cx);
        }),
        ("zero on every shot", |zero, _, cx| {
            zero.choose_zeroing_shots(ZeroingShots::Every, cx);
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
fn the_words_under_the_target_show_in_full_on_every_display(cx: &mut TestAppContext) {
    let window = open_zero(cx);
    for [width, height] in [
        [3840.0, 2160.0],
        [1920.0, 1080.0],
        [1280.0, 720.0],
        [1080.0, 1920.0],
        [1024.0, 768.0],
        [800.0, 600.0],
    ] {
        VisualTestContext::from_window(window.into(), cx)
            .simulate_resize(size(px(width), px(height)));
        for seen in [None, Some(3), Some(4)] {
            window
                .update(cx, |zero, _, cx| {
                    zero.choose_zeroing_shots(ZeroingShots::Next, cx);
                    see(zero, seen, cx);
                })
                .expect("test window open");
            let words = cx
                .update_window(window.into(), |_, window, cx| {
                    window.render_frame(cx);
                    window.find("zero-words").bounds()
                })
                .expect("test window open");
            let name = format!("{width} x {height}, {seen:?}: {words:?}");
            assert!(words.left() >= px(SIDEBAR_WIDTH), "{name}");
            assert!(words.right() <= px(width), "{name}");
            assert!(words.bottom() <= px(height), "{name}");
            assert!(words.size.width >= px(150.0), "{name}");
        }
    }
}

#[gpui::test]
fn a_shot_zeroes_only_with_next_shot_or_every_shot(cx: &mut TestAppContext) {
    let window = open_zero(cx);
    let shoot = |cx: &mut TestAppContext| {
        window
            .update(cx, |zero, _, cx| {
                zero.controls[&TRACKER].update(cx, |controls, _| controls.state.error = None);
                see(zero, Some(3), cx);
                zero.zero_on_shot(&crate::test_app::tracker([8; 6]), 1, cx);
                let tried = |cx: &App| {
                    // Without a hub, a change of the zero ends in this message.
                    zero.controls[&TRACKER].read(cx).state.error.is_some()
                };
                assert!(!tried(cx), "another tracker's shot");
                let device = crate::test_app::tracker(TRACKER);
                zero.zero_on_shot(&device, 1, cx);
                zero.controls[&TRACKER].read(cx).state.error.is_some()
            })
            .expect("test window open")
    };
    let click = |id: &'static str, cx: &mut TestAppContext| {
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            window.click(id, cx);
        })
        .expect("test window open");
        cx.run_until_parked();
    };
    assert!(!shoot(cx), "neither is chosen at first");
    for id in ["zero-next-shot", "zero-every-shot"] {
        click(id, cx);
        assert!(shoot(cx), "{id}");
        assert!(shoot(cx), "{id} waits for a zero that works");
        click(id, cx);
        assert!(!shoot(cx), "a second click on {id} turns it off");
    }
    click("zero-every-shot", cx);
    click("zero-next-shot", cx);
    window
        .update(cx, |zero, _, cx| {
            assert_eq!(zero.zeroing_shots(cx), ZeroingShots::Next, "only one");
            zero.controls[&TRACKER].update(cx, |controls, _| {
                controls.state.begin(Operation::Apply);
                controls.state.finish(Operation::Apply, Ok(()));
            });
        })
        .expect("test window open");
    assert!(!shoot(cx), "the shots after it test the zero");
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

#[gpui::test]
fn tab_moves_through_the_panel_and_shift_tab_goes_back(cx: &mut TestAppContext) {
    let window = open_zero(cx);
    let focused = |keys, cx: &mut TestAppContext| {
        cx.simulate_keystrokes(window.into(), keys);
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            window.focused(cx)
        })
        .expect("test window open")
    };
    let first = focused("tab", cx);
    let second = focused("tab", cx);
    assert!(first.is_some() && second.is_some());
    assert_ne!(first, second);
    assert_eq!(focused("shift-tab", cx), first);
}

#[gpui::test]
fn z_zeroes_whatever_was_clicked_last_and_ctrl_z_never_does(cx: &mut TestAppContext) {
    let window = open_zero(cx);
    let show = |unsaved, cx: &mut TestAppContext| {
        window
            .update(cx, |zero, _, cx| {
                zero.controls[&TRACKER].update(cx, |controls, cx| {
                    controls.state.unsaved = unsaved;
                    cx.notify();
                });
            })
            .expect("test window open");
        cx.run_until_parked();
    };
    let zeroes = |keys, cx: &mut TestAppContext| {
        window
            .update(cx, |zero, _, cx| {
                zero.controls[&TRACKER].update(cx, |controls, _| controls.state.error = None);
                see(zero, Some(3), cx);
            })
            .expect("test window open");
        cx.simulate_keystrokes(window.into(), keys);
        window
            .read_with(cx, |zero, cx| {
                // Without a hub, a change of the zero ends in this message.
                zero.controls[&TRACKER].read(cx).state.error.is_some()
            })
            .expect("test window open")
    };
    show(true, cx);
    for keys in ["ctrl-z", "alt-z", "cmd-z"] {
        assert!(!zeroes(keys, cx), "{keys} means something else");
    }
    assert!(zeroes("shift-z", cx), "as with Caps Lock");
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("zero-save", cx);
    })
    .expect("test window open");
    // The save disables the button that has the focus now.
    show(false, cx);
    assert!(zeroes("z", cx));
}

#[gpui::test]
fn a_click_beside_a_field_makes_z_zero_again(cx: &mut TestAppContext) {
    let window = open_zero(cx);
    VisualTestContext::from_window(window.into(), cx).simulate_resize(size(px(1920.0), px(2000.0)));
    let (field, disabled) = cx
        .update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            let down = window.find("zero-lookback-down").bounds();
            let up = window.find("zero-lookback-up").bounds();
            let field = point((down.right() + up.left()) / 2.0, down.center().y);
            (field, window.find("zero-undo").bounds().center())
        })
        .expect("test window open");
    let z_zeroes_after_click = |at, cx: &mut TestAppContext| {
        window
            .update(cx, |zero, _, cx| {
                zero.controls[&TRACKER].update(cx, |controls, _| controls.state.error = None);
                see(zero, Some(3), cx);
            })
            .expect("test window open");
        let mut visual = VisualTestContext::from_window(window.into(), cx);
        visual.simulate_click(at, Modifiers::default());
        visual.simulate_keystrokes("z");
        window
            .read_with(cx, |zero, cx| {
                // Without a hub, a change of the zero ends in this message.
                zero.controls[&TRACKER].read(cx).state.error.is_some()
            })
            .expect("test window open")
    };
    for (name, beside) in [
        ("edge of the panel", point(px(5.0), px(5.0))),
        ("disabled button", disabled),
        ("target", point(px(1100.0), px(1000.0))),
    ] {
        assert!(!z_zeroes_after_click(field, cx), "the field takes the key");
        assert!(z_zeroes_after_click(beside, cx), "{name}");
    }
}

#[gpui::test]
fn a_change_without_an_answer_never_asks_to_save(cx: &mut TestAppContext) {
    let window = open_zero(cx);
    window
        .update(cx, |zero, _, cx| {
            zero.controls[&TRACKER].update(cx, |controls, _| {
                let failure = Failure {
                    message: "The tracker didn't answer.".to_owned(),
                    unknown: true,
                };
                controls.state.begin(Operation::Apply);
                controls.state.finish(Operation::Apply, Err(failure));
                // As when the edit of the sight offset is cancelled.
                controls.state.error = None;
                let (_, message) = controls.message().expect("it says something");
                assert!(message.contains("Zero again"), "{message}");
            });
        })
        .expect("test window open");
}

#[gpui::test]
fn the_panel_names_a_chosen_tracker_that_sends_nothing(cx: &mut TestAppContext) {
    let window = open_zero(cx);
    window
        .update(cx, |zero, window, cx| {
            let tracker = |events_connected, firmware: u32| Device {
                events_connected,
                firmware_version: [firmware, 0, 0],
                ..crate::test_app::tracker(TRACKER)
            };
            let mut list = |devices: Vec<Device>, zero: &mut ZeroView| {
                zero.hub.clone().update(cx, |hub, _| hub.devices = devices);
                zero.sync_devices(window, cx);
                zero.chosen().map(|device| device.firmware_version[0])
            };
            zero.known.clear();
            let silent = list(vec![tracker(false, 1)], zero);
            assert_eq!(silent, Some(1));
            list(vec![tracker(true, 2)], zero);
            let updated = list(vec![tracker(false, 3)], zero);
            assert_eq!(updated, Some(3));
            let unplugged = list(Vec::new(), zero);
            assert_eq!(unplugged, Some(3), "it keeps its place");
        })
        .expect("test window open");
}
