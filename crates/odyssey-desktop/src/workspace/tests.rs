use config::UiState;

use super::*;

const FIRST: ScreenId = ScreenId::new(0);
const SECOND: ScreenId = ScreenId::new(1);
const THIRD: ScreenId = ScreenId::new(2);
const SAVED: [ScreenId; 3] = [FIRST, SECOND, THIRD];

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
fn old(screen_id: ScreenId, monitor: MonitorKey) -> MonitorScreen {
    MonitorScreen {
        monitor,
        screen_id,
        display: None,
        identity: None,
        device_path: None,
    }
}

/// The screen of each attached display, in order.
fn screens(links: &[MonitorScreen], attached: &[MonitorInfo]) -> Vec<Option<ScreenId>> {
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
    let links = [display(1, 0, "DP-1", "tv").link(SECOND)];
    let mut moved = display(2, 1920, "HDMI-A-1", "tv");
    moved.key = key(1920, 2560, 1440);
    let attached = [moved];
    assert_eq!(screens(&links, &attached), [Some(SECOND)]);
    assert_eq!(rewritten(&links, &attached), [attached[0].link(SECOND)]);
}

#[test]
fn another_monitor_on_the_same_port_and_place_is_not_linked() {
    let links = [display(1, 0, "DP-1", "tv").link(SECOND)];
    assert_eq!(screens(&links, &[display(2, 0, "DP-1", "desk")]), [None]);
    let mut unreadable = display(2, 0, "DP-1", "");
    unreadable.identity = None;
    assert_eq!(screens(&links, &[unreadable]), [None]);
}

#[test]
fn identical_monitors_are_told_apart_by_port_then_name_then_place() {
    let left = display(1, 0, "DP-1", "tv");
    let right = display(2, 1920, "DP-2", "tv");
    let links = [left.link(FIRST), right.link(SECOND)];
    let trade = [display(3, 0, "DP-2", "tv"), display(4, 1920, "DP-1", "tv")];
    assert_eq!(screens(&links, &trade), [Some(SECOND), Some(FIRST)]);
    let new_ports = [display(3, 0, "DP-3", "tv"), display(4, 1920, "DP-4", "tv")];
    assert_eq!(screens(&links, &new_ports), [Some(FIRST), Some(SECOND)]);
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
        on_path(display(1, 0, "DISPLAY1", "tv"), "a").link(FIRST),
        on_path(display(2, 0, "DISPLAY2", "tv"), "b").link(SECOND),
    ];
    let renumbered = [
        on_path(display(3, 0, "DISPLAY2", "tv"), "a"),
        on_path(display(4, 0, "DISPLAY1", "tv"), "b"),
    ];
    assert_eq!(screens(&links, &renumbered), [Some(FIRST), Some(SECOND)]);
}

#[test]
fn one_link_is_not_shared_between_identical_monitors() {
    let links = [display(1, 0, "DP-3", "tv").link(SECOND)];
    let attached = [display(2, 0, "DP-1", "tv"), display(3, 0, "DP-2", "tv")];
    assert_eq!(screens(&links, &attached), [None, None]);
}

#[test]
fn outputs_in_one_place_each_keep_their_own_screen() {
    let attached = [display(1, 0, "DP-1", "tv"), display(2, 0, "DP-2", "desk")];
    let mut state = UiState::default();
    state.remember_calibration_screen(attached[0].link(FIRST));
    state.remember_calibration_screen(attached[1].link(SECOND));
    let links = state.calibration_screens;
    assert_eq!(screens(&links, &attached), [Some(FIRST), Some(SECOND)]);
    let (assignments, _) = calibration_assignments(&links, &attached, &SAVED);
    for (screen, port) in [(FIRST, "DP-1"), (SECOND, "DP-2")] {
        let (_, display) =
            linked_display(&attached, &assignments, screen).expect("the screen is linked");
        assert_eq!(display.os_name.as_deref(), Some(port));
    }

    let headless = attached.map(|display| MonitorInfo {
        identity: None,
        ..display
    });
    let links = [headless[0].link(SECOND), headless[1].link(FIRST)];
    assert_eq!(screens(&links, &headless), [Some(SECOND), Some(FIRST)]);
}

#[test]
fn an_old_link_is_taken_by_the_only_display_in_its_place_and_learns_it() {
    let links = [old(SECOND, key(0, 1920, 1080))];
    let attached = [display(1, 0, "DP-1", "tv")];
    assert_eq!(screens(&links, &attached), [Some(SECOND)]);
    assert_eq!(rewritten(&links, &attached), [attached[0].link(SECOND)]);

    let both = [display(1, 0, "DP-1", "tv"), display(2, 0, "DP-2", "desk")];
    assert_eq!(screens(&links, &both), [None, None]);
    assert_eq!(rewritten(&links, &both), links);

    assert_eq!(screens(&links, &[display(1, 1920, "DP-1", "tv")]), [None]);
}

#[test]
fn a_display_the_system_says_nothing_about_is_matched_by_place() {
    let here = old(THIRD, key(0, 1920, 1080));
    assert_eq!(
        screens(std::slice::from_ref(&here), &[unnamed(1)]),
        [Some(THIRD)]
    );
    let named = display(1, 0, "DP-1", "tv").link(SECOND);
    let links = std::slice::from_ref(&named);
    assert_eq!(screens(links, &[unnamed(2)]), [Some(SECOND)]);
    assert_eq!(rewritten(links, &[unnamed(2)]), links);
    assert_eq!(
        screens(&[here], &[unnamed(1), unnamed(2)]),
        [Some(THIRD), Some(THIRD)]
    );
}

#[test]
fn conflicting_legacy_links_are_not_guessed_and_a_current_one_wins() {
    let legacy = |name: &str, screen_id| {
        let mut monitor = key(0, 1920, 1080);
        monitor.name = Some(name.into());
        old(screen_id, monitor)
    };
    let both = [legacy("First", SECOND), legacy("Second", THIRD)];
    assert_eq!(screens(&both, &[unnamed(1)]), [None]);
    let with_current = [legacy("First", SECOND), old(THIRD, key(0, 1920, 1080))];
    assert_eq!(screens(&with_current, &[unnamed(1)]), [Some(THIRD)]);
}

#[test]
fn setup_asks_only_about_screens_that_lost_their_display() {
    let linked = |screens: &[ScreenId]| {
        screens
            .iter()
            .zip(0..)
            .map(|(&screen, id)| (DisplayId::new(id), screen))
            .collect::<HashMap<_, _>>()
    };
    let none = |_: &[ScreenId]| None;
    assert_eq!(
        Unlinked::new(&[FIRST, SECOND], &linked(&[FIRST, SECOND]), none),
        Unlinked::New
    );
    assert_eq!(Unlinked::new(&[], &linked(&[]), none), Unlinked::New);
    assert_eq!(
        Unlinked::new(&[FIRST, SECOND], &linked(&[FIRST]), none),
        Unlinked::Lost(vec![SECOND])
    );
    assert_eq!(
        Unlinked::new(&[FIRST, SECOND, THIRD], &linked(&[SECOND]), none),
        Unlinked::Lost(vec![FIRST, THIRD])
    );
    assert_eq!(
        Unlinked::new(&[FIRST, SECOND], &linked(&[FIRST]), |lost| lost
            .first()
            .copied()),
        Unlinked::Reshaped(SECOND)
    );
}

#[test]
fn a_known_monitor_at_another_shape_is_recognized_but_not_linked() {
    let links = [display(1, 0, "DP-1", "tv").link(SECOND)];
    let mut reshaped = display(2, 0, "DP-1", "tv");
    reshaped.key = key(0, 1920, 1200);
    let attached = [reshaped];
    assert_eq!(screens(&links, &attached), [None]);
    assert_eq!(
        reshaped_screen(&links, &attached, &[SECOND], &attached[0]),
        Some(SECOND)
    );
    let twins = [attached[0].clone(), display(3, 1920, "DP-2", "tv")];
    assert_eq!(reshaped_screen(&links, &twins, &[SECOND], &twins[1]), None);
}

#[test]
fn a_link_to_a_screen_that_is_no_longer_saved_does_not_give_way_to_an_older_one() {
    let mut legacy = key(0, 1920, 1080);
    legacy.name = Some("Legacy".into());
    let links = [
        old(SECOND, legacy),
        old(ScreenId::new(5), key(0, 1920, 1080)),
    ];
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
                (FIRST, calibration(MarkerPower::Low)),
                (SECOND, calibration(MarkerPower::High)),
            ]
            .into_iter()
            .collect(),
            unreadable: vec![config::UnreadableConfig {
                file: config::ConfigFile::ScreenCalibration(ScreenId::new(4)),
                path: "screen_4.json".into(),
                reason: config::UnreadableReason::Damaged("invalid".into()),
            }],
        },
    );
    assert_eq!(saved.ids, [FIRST, SECOND]);
    assert_eq!(saved.existing, [true, true, false, false, true, false]);
    assert_eq!(saved.high_power, [SECOND].into());
    assert!(saved.error.is_some());
}

/// The hub saves automatic corrections by itself, and the history has to show them.
#[gpui::test]
fn calibrations_are_read_again_when_the_hub_has_others(cx: &mut gpui::TestAppContext) {
    use odyssey_hub_common::config::ScreenGroupId;
    use odyssey_hub_common::screens::CalibratedScreen;

    crate::test_app::start(cx);
    let hub = cx.read(|cx| cx.global::<HubHandle>().0.clone());
    let workspace = cx.read(|cx| cx.global::<WorkspaceHandle>().0.clone());
    let mut hears = |width_m, start_group: Option<u32>, loading| {
        workspace.update(cx, |workspace, _| {
            workspace.calibration_loading = loading;
            workspace.linked = Some(Linked {
                monitor: DisplayId::new(1),
                screen: FIRST,
                taken_from: None,
                before: Vec::new(),
            });
        });
        hub.update(cx, |hub, cx| {
            hub.screens = Some(Arc::new(ScreenGroupList {
                screens: vec![CalibratedScreen {
                    width_m,
                    ..CalibratedScreen::default()
                }],
                start_group: start_group.map(ScreenGroupId::new),
                ..ScreenGroupList::default()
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
