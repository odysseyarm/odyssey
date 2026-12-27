use config::UiState;

use super::*;

const SAVED: [u8; 3] = [0, 1, 2];

fn key(x: i32, width: u32, height: u32) -> MonitorKey {
    MonitorKey {
        name: None,
        x,
        y: 0,
        width,
        height,
    }
}

/// An attached 1920 × 1080 display at `x` on port `port`, showing the monitor `edid`.
fn display(id: u64, x: i32, port: &str, edid: &str) -> MonitorInfo {
    MonitorInfo {
        id: DisplayId::new(id),
        key: key(x, 1920, 1080),
        physical: None,
        primary: false,
        os_name: Some(port.into()),
        identity: Some(edid.into()),
        device_path: None,
    }
}

/// A display of which the system gives no name and no identity, as on X11.
fn unnamed(id: u64) -> MonitorInfo {
    MonitorInfo {
        os_name: None,
        identity: None,
        ..display(id, 0, "", "")
    }
}

/// A link saved before displays were told apart.
fn old(screen_id: u8, monitor: MonitorKey) -> MonitorScreen {
    MonitorScreen {
        monitor,
        screen_id,
        display: None,
        identity: None,
        device_path: None,
    }
}

/// The screen of each attached display, in order.
fn screens(links: &[MonitorScreen], attached: &[MonitorInfo]) -> Vec<Option<u8>> {
    let (assignments, _) = calibration_assignments(links, attached, &SAVED);
    attached
        .iter()
        .map(|display| assignments.get(&display.id).copied())
        .collect()
}

/// The saved links after one pass over `attached`.
fn rewritten(links: &[MonitorScreen], attached: &[MonitorInfo]) -> Vec<MonitorScreen> {
    let (_, relinks) = calibration_assignments(links, attached, &SAVED);
    let mut links = links.to_vec();
    rewrite(&mut links, &relinks);
    links
}

#[test]
fn a_link_follows_its_monitor_to_another_port_place_and_resolution() {
    let links = [display(1, 0, "DP-1", "tv").link(1)];
    let mut moved = display(2, 1920, "HDMI-A-1", "tv");
    moved.key = key(1920, 2560, 1440);
    let attached = [moved];
    assert_eq!(screens(&links, &attached), [Some(1)]);
    assert_eq!(rewritten(&links, &attached), [attached[0].link(1)]);
}

#[test]
fn another_monitor_on_the_same_port_and_place_is_not_linked() {
    let links = [display(1, 0, "DP-1", "tv").link(1)];
    assert_eq!(screens(&links, &[display(2, 0, "DP-1", "desk")]), [None]);
    let mut unreadable = display(2, 0, "DP-1", "");
    unreadable.identity = None;
    assert_eq!(screens(&links, &[unreadable]), [None]);
}

#[test]
fn identical_monitors_are_told_apart_by_port_then_name_then_place() {
    let left = display(1, 0, "DP-1", "tv");
    let right = display(2, 1920, "DP-2", "tv");
    let links = [left.link(0), right.link(1)];
    let trade = [display(3, 0, "DP-2", "tv"), display(4, 1920, "DP-1", "tv")];
    assert_eq!(screens(&links, &trade), [Some(1), Some(0)]);
    let new_ports = [display(3, 0, "DP-3", "tv"), display(4, 1920, "DP-4", "tv")];
    assert_eq!(screens(&links, &new_ports), [Some(0), Some(1)]);
    let elsewhere = [
        display(3, 3840, "DP-3", "tv"),
        display(4, 5760, "DP-4", "tv"),
    ];
    assert_eq!(screens(&links, &elsewhere), [None, None]);

    // Windows numbers its sources anew, so the device path outranks the name.
    let on_path = |mut display: MonitorInfo, path: &str| {
        display.device_path = Some(path.into());
        display
    };
    let links = [
        on_path(display(1, 0, "DISPLAY1", "tv"), "a").link(0),
        on_path(display(2, 0, "DISPLAY2", "tv"), "b").link(1),
    ];
    let renumbered = [
        on_path(display(3, 0, "DISPLAY2", "tv"), "a"),
        on_path(display(4, 0, "DISPLAY1", "tv"), "b"),
    ];
    assert_eq!(screens(&links, &renumbered), [Some(0), Some(1)]);
}

#[test]
fn one_link_is_not_shared_between_identical_monitors() {
    let links = [display(1, 0, "DP-3", "tv").link(1)];
    let attached = [display(2, 0, "DP-1", "tv"), display(3, 0, "DP-2", "tv")];
    assert_eq!(screens(&links, &attached), [None, None]);
}

#[test]
fn outputs_in_one_place_each_keep_their_own_screen() {
    let attached = [display(1, 0, "DP-1", "tv"), display(2, 0, "DP-2", "desk")];
    let mut state = UiState::default();
    state.remember_calibration_screen(attached[0].link(0));
    state.remember_calibration_screen(attached[1].link(1));
    let links = state.calibration_screens;
    assert_eq!(screens(&links, &attached), [Some(0), Some(1)]);
    let (assignments, _) = calibration_assignments(&links, &attached, &SAVED);
    for (screen, port) in [(0, "DP-1"), (1, "DP-2")] {
        let (_, display) =
            linked_display(&attached, &assignments, screen).expect("the screen is linked");
        assert_eq!(display.os_name.as_deref(), Some(port));
    }

    let headless = attached.map(|display| MonitorInfo {
        identity: None,
        ..display
    });
    let links = [headless[0].link(1), headless[1].link(0)];
    assert_eq!(screens(&links, &headless), [Some(1), Some(0)]);
}

#[test]
fn an_old_link_is_taken_by_the_only_display_in_its_place_and_learns_it() {
    let links = [old(1, key(0, 1920, 1080))];
    let attached = [display(1, 0, "DP-1", "tv")];
    assert_eq!(screens(&links, &attached), [Some(1)]);
    assert_eq!(rewritten(&links, &attached), [attached[0].link(1)]);

    let both = [display(1, 0, "DP-1", "tv"), display(2, 0, "DP-2", "desk")];
    assert_eq!(screens(&links, &both), [None, None]);
    assert_eq!(rewritten(&links, &both), links);

    assert_eq!(screens(&links, &[display(1, 1920, "DP-1", "tv")]), [None]);
}

#[test]
fn a_display_the_system_says_nothing_about_is_matched_by_place() {
    let here = old(2, key(0, 1920, 1080));
    assert_eq!(
        screens(std::slice::from_ref(&here), &[unnamed(1)]),
        [Some(2)]
    );
    let named = display(1, 0, "DP-1", "tv").link(1);
    let links = std::slice::from_ref(&named);
    assert_eq!(screens(links, &[unnamed(2)]), [Some(1)]);
    assert_eq!(rewritten(links, &[unnamed(2)]), links);
    assert_eq!(
        screens(&[here], &[unnamed(1), unnamed(2)]),
        [Some(2), Some(2)]
    );
}

#[test]
fn conflicting_legacy_links_are_not_guessed_and_a_current_one_wins() {
    let legacy = |name: &str, screen_id| {
        let mut monitor = key(0, 1920, 1080);
        monitor.name = Some(name.into());
        old(screen_id, monitor)
    };
    let both = [legacy("First", 1), legacy("Second", 2)];
    assert_eq!(screens(&both, &[unnamed(1)]), [None]);
    let with_current = [legacy("First", 1), old(2, key(0, 1920, 1080))];
    assert_eq!(screens(&with_current, &[unnamed(1)]), [Some(2)]);
}

#[test]
fn setup_asks_only_about_screens_that_lost_their_display() {
    let linked = |screens: &[u8]| {
        screens
            .iter()
            .zip(0..)
            .map(|(&screen, id)| (DisplayId::new(id), screen))
            .collect::<HashMap<_, _>>()
    };
    let none = |_: &[u8]| None;
    assert_eq!(
        Unlinked::new(&[0, 1], &linked(&[0, 1]), none),
        Unlinked::New
    );
    assert_eq!(Unlinked::new(&[], &linked(&[]), none), Unlinked::New);
    assert_eq!(
        Unlinked::new(&[0, 1], &linked(&[0]), none),
        Unlinked::Lost(vec![1])
    );
    assert_eq!(
        Unlinked::new(&[0, 1, 2], &linked(&[1]), none),
        Unlinked::Lost(vec![0, 2])
    );
    assert_eq!(
        Unlinked::new(&[0, 1], &linked(&[0]), |lost| lost.first().copied()),
        Unlinked::Reshaped(1)
    );
}

#[test]
fn a_known_monitor_at_another_shape_is_recognized_but_not_linked() {
    let links = [display(1, 0, "DP-1", "tv").link(1)];
    let mut reshaped = display(2, 0, "DP-1", "tv");
    reshaped.key = key(0, 1920, 1200);
    let attached = [reshaped];
    assert_eq!(screens(&links, &attached), [None]);
    assert_eq!(
        reshaped_screen(&links, &attached, &[1], &attached[0]),
        Some(1)
    );
    let twins = [attached[0].clone(), display(3, 1920, "DP-2", "tv")];
    assert_eq!(reshaped_screen(&links, &twins, &[1], &twins[1]), None);
}

#[test]
fn a_link_to_a_screen_that_is_no_longer_saved_does_not_give_way_to_an_older_one() {
    let mut legacy = key(0, 1920, 1080);
    legacy.name = Some("Legacy".into());
    let links = [old(1, legacy), old(5, key(0, 1920, 1080))];
    assert_eq!(screens(&links, &[unnamed(1)]), [None]);
}

#[test]
fn a_damaged_calibration_can_only_be_replaced() {
    let calibration = |marker_power| ScreenCalibration {
        marker_power,
        surface: None,
        rotation: nalgebra::UnitQuaternion::identity(),
        homography: nalgebra::Matrix3::identity(),
        object_points: std::array::from_fn(|_| nalgebra::Point3::origin()),
    };
    let saved = SavedCalibrations::new(
        Vec::new(),
        &config::ScreenCalibrationsResult {
            calibrations: [
                (0, calibration(MarkerPower::Low)),
                (1, calibration(MarkerPower::High)),
            ]
            .into_iter()
            .collect(),
            corrupted_screens: vec![(4, "screen_4.json".into(), "damaged".into())],
        },
    );
    assert_eq!(saved.ids, [0, 1]);
    assert_eq!(saved.existing, [true, true, false, false, true, false]);
    assert_eq!(saved.high_power, [1].into());
    assert!(saved.error.is_some());
}

/// The hub saves automatic corrections by itself, and the history has to show them.
#[cfg(feature = "ui-automation")]
#[gpui::test]
fn calibrations_are_read_again_when_the_hub_has_others(cx: &mut gpui::TestAppContext) {
    use odyssey_hub_server_interface::CalibratedScreen;

    crate::test_app::start(cx);
    let hub = cx.read(|cx| cx.global::<HubHandle>().0.clone());
    let workspace = cx.read(|cx| cx.global::<WorkspaceHandle>().0.clone());
    let mut hears = |width_m, start_group, loading| {
        workspace.update(cx, |workspace, _| {
            workspace.calibration_loading = loading;
            workspace.linked = Some(Linked {
                monitor: DisplayId::new(1),
                screen: 0,
                taken_from: None,
                before: Vec::new(),
            });
        });
        hub.update(cx, |hub, cx| {
            hub.screens = Some(Arc::new(ScreenGroupListReply {
                screens: vec![CalibratedScreen {
                    width_m,
                    ..CalibratedScreen::default()
                }],
                start_group,
                ..ScreenGroupListReply::default()
            }));
            cx.notify();
        });
        workspace.update(cx, |workspace, _| {
            assert!(workspace.linked.is_some(), "the link can still be undone");
            workspace.calibration_loading
        })
    };
    assert!(
        !hears(1.0, None, false),
        "that is what the start read already"
    );
    assert!(!hears(1.0, Some(1), false), "only the groups changed");
    assert!(hears(1.1, Some(1), false));

    // This read may have passed what changes now, so another one follows it.
    hears(1.2, Some(1), true);
    let outdated = |cx: &gpui::TestAppContext| {
        workspace.read_with(cx, |workspace, _| workspace.calibrations_outdated)
    };
    assert!(outdated(cx));
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while outdated(cx) {
        assert!(
            std::time::Instant::now() < deadline,
            "it was not read again"
        );
        std::thread::sleep(std::time::Duration::from_millis(5));
        cx.run_until_parked();
    }
}
