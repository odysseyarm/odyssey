use super::*;

const LOW: MarkerPower = MarkerPower::Low;
const HIGH: MarkerPower = MarkerPower::High;
const UUID: [u8; 6] = [7; 6];
const OTHER: [u8; 6] = [9; 6];
const PRESET: ScreenExposurePreset = ScreenExposurePreset {
    exposure_us: 200,
    gain: 4,
};
const BRIGHT: ScreenExposurePreset = ScreenExposurePreset {
    exposure_us: 900,
    gain: 2,
};

/// What a screen with high-power markers starts with.
const HIGH_POWER_START: Option<ScreenExposurePreset> = Some(ScreenExposurePreset {
    exposure_us: 500,
    gain: 1,
});

/// The group that Odyssey makes for a screen.
const fn own(screen: u8) -> ScreenGroupId {
    ScreenGroupId(FIRST_OWN_GROUP + screen as u32)
}

fn ids(screens: &[u8]) -> Vec<ScreenId> {
    screens.iter().copied().map(ScreenId::new).collect()
}

fn pairs(look_alikes: &[(u8, u8)]) -> Vec<(ScreenId, ScreenId)> {
    let pairs = look_alikes.iter();
    pairs
        .map(|(a, b)| (ScreenId::new(*a), ScreenId::new(*b)))
        .collect()
}

/// Screens that a tracker can tell apart, apart from the pairs that `look_alikes` names.
fn screens(powers: &[(u8, MarkerPower)], look_alikes: &[(u8, u8)]) -> CalibratedScreens {
    let powers = powers
        .iter()
        .map(|(id, power)| (ScreenId::new(*id), *power));
    CalibratedScreens::new(powers.collect(), pairs(look_alikes))
}

fn shown(groups: &ScreenGroups, screens: &CalibratedScreens) -> Vec<(String, Vec<ScreenId>)> {
    groups
        .resolved(screens)
        .into_iter()
        .map(|group| (group.label(), group.screens))
        .collect()
}

fn list(groups: &[(&str, &[u8])]) -> Vec<(String, Vec<ScreenId>)> {
    groups
        .iter()
        .map(|(name, screens)| ((*name).to_owned(), ids(screens)))
        .collect()
}

/// Groups that know about `screens`, as the hub keeps them.
fn kept(screens: &CalibratedScreens) -> ScreenGroups {
    let mut groups = ScreenGroups::default();
    groups.keep_up(screens);
    groups
}

/// The same, with a group that someone made in an earlier version.
fn with_made(id: u32, name: &str, members: &[u8], screens: &CalibratedScreens) -> ScreenGroups {
    let mut groups = ScreenGroups::default();
    groups.groups.push(ScreenGroup {
        id: ScreenGroupId(id),
        name: name.to_owned(),
        marker_power: LOW,
        screens: ids(members),
        exposure: None,
    });
    groups.keep_up(screens);
    groups
}

#[test]
fn screens_go_together_when_a_tracker_can_use_both() {
    let groups = ScreenGroups::default();
    assert_eq!(groups.resolved(&CalibratedScreens::default()), []);
    let mixed = screens(&[(0, HIGH), (1, LOW), (2, HIGH), (3, LOW), (4, LOW)], &[]);
    assert_eq!(
        shown(&groups, &mixed),
        list(&[
            ("Screens 1 and 3", &[0, 2]),
            ("Screens 2, 4 and 5", &[1, 3, 4])
        ])
    );
    // Saving them changes nothing that anyone sees.
    assert_eq!(kept(&mixed).resolved(&mixed), groups.resolved(&mixed));
    assert_eq!(kept(&mixed).settled(&mixed), kept(&mixed));
}

#[test]
fn high_power_screens_start_with_a_short_exposure() {
    let exposures = |groups: &ScreenGroups, screens: &CalibratedScreens| -> Vec<_> {
        let groups = groups.resolved(screens).into_iter();
        groups.map(|group| group.exposure).collect()
    };
    let two = screens(&[(0, LOW), (1, HIGH)], &[]);
    let mut groups = kept(&two);
    assert_eq!(exposures(&groups, &two), [None, HIGH_POWER_START]);

    // Saved before there was a default.
    for group in &mut groups.groups {
        group.exposure = None;
    }
    assert_eq!(exposures(&groups, &two), [None, HIGH_POWER_START]);

    // What someone set stays, and is what the next such screen starts with.
    groups.set_exposure(own(1), PRESET, &two).unwrap();
    let alike = screens(&[(0, LOW), (1, HIGH), (2, HIGH)], &[(1, 2)]);
    groups.keep_up(&alike);
    assert_eq!(
        exposures(&groups, &alike),
        [None, Some(PRESET), Some(PRESET)]
    );
}

#[test]
fn look_alikes_never_go_together() {
    let powers = [(0, LOW), (1, LOW), (2, LOW)];
    let alike = screens(&powers, &[(0, 1)]);
    let mut groups = kept(&alike);
    assert_eq!(
        shown(&groups, &alike),
        list(&[("Screens 1 and 3", &[0, 2]), ("Screen 2", &[1])])
    );
    groups.move_trackers(&[UUID], own(1), &alike).unwrap();

    // Moving a marker and calibrating again brings them together, and the tracker keeps its
    // screen.
    let different = screens(&powers, &[]);
    groups.keep_up(&different);
    assert_eq!(
        shown(&groups, &different),
        list(&[("Screens 1, 2 and 3", &[0, 1, 2])])
    );
    assert_eq!(groups.group_of(UUID), Some(own(0)));

    // The other way around, trackers stay on the first of the two.
    groups.keep_up(&alike);
    assert_eq!(
        shown(&groups, &alike),
        list(&[("Screens 1 and 3", &[0, 2]), ("Screen 2", &[1])])
    );
    assert_eq!(groups.group_of(UUID), Some(own(0)));
}

#[test]
fn look_alikes_only_matter_where_one_tracker_would_use_both() {
    let alike = screens(&[(0, LOW), (1, LOW)], &[(0, 1)]);
    let mut groups = kept(&alike);
    assert_eq!(groups.kept_apart(&alike), pairs(&[(0, 1)]));
    groups.set_exposure(own(0), PRESET, &alike).unwrap();
    assert_eq!(groups.kept_apart(&alike), pairs(&[(0, 1)]));
    // With another exposure, a tracker couldn't use both anyway.
    groups.set_exposure(own(1), BRIGHT, &alike).unwrap();
    assert_eq!(groups.kept_apart(&alike), pairs(&[]));
    groups.set_exposure(own(1), PRESET, &alike).unwrap();
    assert_eq!(groups.kept_apart(&alike), pairs(&[(0, 1)]));
}

#[test]
fn a_tracker_can_have_its_own_screens() {
    // The third looks like the first, so those two are never together.
    let four = screens(&[(0, LOW), (1, LOW), (2, LOW), (3, HIGH)], &[(0, 2)]);
    let mut groups = kept(&four);
    groups.set_tracker(TrackerGroups::new(UUID));
    groups.set_tracker(TrackerGroups::new(OTHER));
    let cards = shown(&groups, &four);
    let before = groups.arrangement();
    let chosen = |groups: &ScreenGroups| groups.chosen(UUID, &four).map(|on| on.screens);

    groups
        .choose_screens(&[UUID], &ids(&[2, 1]), &four)
        .unwrap();
    assert_eq!(chosen(&groups), Some(ids(&[1, 2])));
    // Nobody else loses a screen.
    assert_eq!(shown(&groups, &four), cards);
    assert_eq!(groups.chosen(OTHER, &four), None);

    for (pick, why) in [
        (&[0, 2][..], ScreenGroupError::LookAlike),
        (&[0, 3], ScreenGroupError::DifferentExposure),
        (&[0, 5], ScreenGroupError::NotFound),
    ] {
        assert_eq!(groups.choose_screens(&[UUID], &ids(pick), &four), Err(why));
    }

    // Its exposure is that of the groups its screens are in.
    let id = groups.chosen(UUID, &four).unwrap().id;
    groups.set_exposure(id, PRESET, &four).unwrap();
    assert_eq!(groups.chosen(UUID, &four).unwrap().exposure, Some(PRESET));
    let shared: Vec<_> = groups
        .resolved(&four)
        .iter()
        .map(|group| group.exposure)
        .collect();
    assert_eq!(shared, [Some(PRESET), Some(PRESET), HIGH_POWER_START]);
    // When they differ later, it keeps the first of its screens.
    groups.set_exposure(own(2), BRIGHT, &four).unwrap();
    assert_eq!(chosen(&groups), Some(ids(&[1])));

    // Without a choice, it uses all of them again. A move does that too.
    groups.choose_screens(&[UUID], &ids(&[]), &four).unwrap();
    assert_eq!(chosen(&groups), None);
    assert_eq!(groups.group_of(UUID), Some(own(0)));
    groups.choose_screens(&[UUID], &ids(&[3]), &four).unwrap();
    groups.move_trackers(&[UUID], own(2), &four).unwrap();
    assert_eq!(chosen(&groups), None);
    groups.choose_screens(&[UUID], &ids(&[3]), &four).unwrap();
    groups.put_back(&before);
    assert_eq!(chosen(&groups), None);
}

#[test]
fn look_alikes_are_fine_when_every_tracker_has_its_own_screens() {
    let alike = screens(&[(0, LOW), (1, LOW)], &[(0, 1)]);
    let mut groups = kept(&alike);
    groups.set_tracker(TrackerGroups::new(OTHER));
    groups.choose_screens(&[UUID], &ids(&[1]), &alike).unwrap();
    assert_eq!(groups.kept_apart(&alike), pairs(&[(0, 1)]));
    groups.choose_screens(&[OTHER], &ids(&[0]), &alike).unwrap();
    assert_eq!(groups.kept_apart(&alike), pairs(&[]));
}

#[test]
fn six_look_alikes_get_six_groups() {
    let powers: Vec<(u8, MarkerPower)> = (0..6).map(|id| (id, LOW)).collect();
    let pairs: Vec<(u8, u8)> = (0..6)
        .flat_map(|a| (a + 1..6).map(move |b| (a, b)))
        .collect();
    assert_eq!(
        shown(&kept(&screens(&powers, &pairs)), &screens(&powers, &pairs)).len(),
        6
    );
    assert_eq!(
        shown(&kept(&screens(&powers, &[])), &screens(&powers, &[])).len(),
        1
    );
}

#[test]
fn a_new_calibration_moves_no_tracker() {
    let mut groups = kept(&screens(&[(1, LOW)], &[]));
    assert_eq!(groups.group_of(UUID), Some(own(1)));
    let both = screens(&[(0, HIGH), (1, LOW)], &[]);
    groups.keep_up(&both);
    assert_eq!(groups.group_of(UUID), Some(own(1)));
    assert_eq!(
        shown(&groups, &both),
        list(&[("Screen 2", &[1]), ("Screen 1", &[0])])
    );
    // One that goes with the first joins it.
    let three = screens(&[(0, HIGH), (1, LOW), (2, LOW)], &[]);
    groups.keep_up(&three);
    assert_eq!(groups.group_of(UUID), Some(own(1)));
    assert_eq!(
        shown(&groups, &three)[0],
        list(&[("Screens 2 and 3", &[1, 2])])[0]
    );
}

#[test]
fn screens_with_different_exposures_stay_apart_until_they_match() {
    let powers = [(0, LOW), (1, LOW), (2, HIGH)];
    let alike = screens(&powers, &[(0, 1)]);
    let mut groups = kept(&alike);
    groups.set_exposure(own(0), PRESET, &alike).unwrap();
    groups.set_exposure(own(1), BRIGHT, &alike).unwrap();
    groups.move_trackers(&[UUID], own(1), &alike).unwrap();
    let different = screens(&powers, &[]);
    groups.keep_up(&different);
    assert_eq!(groups.resolved(&different).len(), 3);

    groups.set_exposure(own(1), PRESET, &different).unwrap();
    assert_eq!(
        shown(&groups, &different),
        list(&[("Screens 1 and 2", &[0, 1]), ("Screen 3", &[2])])
    );
    assert_eq!(groups.group_of(UUID), Some(own(0)));
    let exposures: Vec<_> = groups.groups.iter().map(|group| group.exposure).collect();
    assert_eq!(
        exposures,
        [Some(PRESET), HIGH_POWER_START],
        "other markers need another one"
    );
}

#[test]
fn a_tracker_stays_where_it_was_put_until_it_is_moved() {
    let screens = screens(&[(0, LOW), (1, HIGH), (2, LOW)], &[(0, 2)]);
    let mut groups = kept(&screens);
    groups.set_tracker(TrackerGroups::new(UUID));
    groups.set_tracker(TrackerGroups::new(OTHER));
    groups.move_trackers(&[UUID], own(1), &screens).unwrap();
    assert_eq!(
        [UUID, OTHER, [1; 6]].map(|uuid| groups.group_of(uuid)),
        [Some(own(1)), Some(own(0)), Some(own(0))]
    );

    // New trackers start where all the others are.
    groups.move_trackers(&[OTHER], own(1), &screens).unwrap();
    assert_eq!(groups.group_of([1; 6]), Some(own(1)));

    groups.move_trackers(&[UUID], own(2), &screens).unwrap();
    groups.move_all(own(0), &screens).unwrap();
    assert_eq!(
        [UUID, OTHER, [1; 6]].map(|uuid| groups.group_of(uuid)),
        [Some(own(0)); 3]
    );

    let before = groups.clone();
    let gone = Err(ScreenGroupError::NotFound);
    assert_eq!(groups.move_all(ScreenGroupId(99), &screens), gone);
    assert_eq!(
        groups.move_trackers(&[UUID], ScreenGroupId(99), &screens),
        gone
    );
    assert_eq!(
        groups.set_exposure(ScreenGroupId(99), PRESET, &screens),
        gone
    );
    assert_eq!(groups, before, "a refused change does nothing");
}

#[test]
fn a_group_that_someone_made_stays_until_they_let_odyssey_decide() {
    let four = screens(&[(0, LOW), (1, LOW), (2, LOW), (3, LOW)], &[]);
    let mut groups = with_made(3, "Bay", &[1, 2], &four);
    assert_eq!(
        shown(&groups, &four),
        list(&[("Bay", &[1, 2]), ("Screens 1 and 4", &[0, 3])])
    );
    groups
        .move_trackers(&[UUID], ScreenGroupId(3), &four)
        .unwrap();
    assert_eq!(
        groups.remove_group(own(0), &four),
        Err(ScreenGroupError::NotFound),
        "Odyssey made that one"
    );
    groups.remove_group(ScreenGroupId(3), &four).unwrap();
    assert_eq!(
        shown(&groups, &four),
        list(&[("Screens 1, 2, 3 and 4", &[0, 1, 2, 3])])
    );
    assert_eq!(groups.group_of(UUID), Some(groups.groups[0].id));
    assert_eq!(
        groups.group_of(OTHER),
        groups.group_of(UUID),
        "and new ones"
    );
}

#[test]
fn a_group_that_someone_made_leaves_out_look_alikes() {
    let powers = [(0, LOW), (1, LOW), (2, LOW)];
    let alike = screens(&powers, &[(0, 1)]);
    let mut groups = with_made(3, "Bay", &[0, 1], &alike);
    assert_eq!(
        shown(&groups, &alike),
        list(&[("Bay", &[0]), ("Screens 2 and 3", &[1, 2])])
    );
    // It takes the screen back once they are different.
    let different = screens(&powers, &[]);
    groups.keep_up(&different);
    assert_eq!(
        shown(&groups, &different),
        list(&[("Bay", &[0, 1]), ("Screen 3", &[2])])
    );
}

type Edit = fn(&mut ScreenGroups, &CalibratedScreens);

#[test]
fn a_change_can_be_put_back() {
    let screens = screens(&[(0, LOW), (1, LOW), (2, HIGH)], &[]);
    let mut groups = with_made(3, "Bay", &[1], &screens);
    groups.set_tracker(TrackerGroups::new(OTHER));
    groups
        .move_trackers(&[UUID], ScreenGroupId(3), &screens)
        .unwrap();
    let start = groups.clone();

    let edits: [Edit; 2] = [
        |groups, screens| groups.move_all(own(2), screens).unwrap(),
        |groups, screens| groups.remove_group(ScreenGroupId(3), screens).unwrap(),
    ];
    for edit in edits {
        let mut groups = start.clone();
        edit(&mut groups, &screens);
        assert_ne!(groups.arrangement(), start.arrangement());
        groups.put_back(&start.arrangement());
        assert_eq!(groups.arrangement(), start.arrangement());
        assert_eq!(groups.trackers, start.trackers);
    }
}

#[test]
fn a_screen_can_be_in_two_groups_from_an_earlier_file() {
    let mut groups: ScreenGroups = json5::from_str(
        r#"{ next_id: 5, groups: [
                { id: 3, name: "Bright room", marker_power: "low", screens: [0] },
                { id: 4, name: "Dark room", marker_power: "low", screens: [0] },
            ], active: 4 }"#,
    )
    .unwrap();
    let screens = screens(&[(0, LOW)], &[]);
    groups.keep_up(&screens);
    assert_eq!(
        shown(&groups, &screens),
        list(&[("Bright room", &[0]), ("Dark room", &[0])])
    );
    // The screen is still in the other one, so it needs no group of its own.
    groups.remove_group(ScreenGroupId(4), &screens).unwrap();
    assert_eq!(shown(&groups, &screens), list(&[("Bright room", &[0])]));
    assert_eq!(groups.group_of(UUID), Some(ScreenGroupId(3)));
}

#[test]
fn a_screen_calibrated_with_other_markers_leaves_the_others() {
    let low = screens(&[(0, LOW), (1, LOW)], &[]);
    let rewired = screens(&[(0, LOW), (1, HIGH)], &[]);
    for (mut groups, name, id) in [
        (with_made(3, "Bay", &[0, 1], &low), "Bay", ScreenGroupId(3)),
        (kept(&low), "Screen 1", own(0)),
    ] {
        let together = shown(&groups, &low);
        groups.set_exposure(id, PRESET, &low).unwrap();
        groups.keep_up(&rewired);
        assert_eq!(
            shown(&groups, &rewired),
            list(&[(name, &[0]), ("Screen 2", &[1])])
        );
        assert_eq!(groups.resolved(&rewired)[1].exposure, HIGH_POWER_START);
        groups.move_trackers(&[UUID], own(1), &rewired).unwrap();
        // Putting the earlier calibration back puts the screen back too, and its tracker.
        groups.keep_up(&low);
        assert_eq!(shown(&groups, &low), together);
        assert_eq!(groups.group_of(UUID), Some(id));
    }
}

#[test]
fn a_screen_on_its_own_keeps_its_trackers_when_its_markers_change() {
    let low = screens(&[(1, LOW)], &[]);
    let mut groups = kept(&low);
    groups.set_exposure(own(1), PRESET, &low).unwrap();
    for (power, exposure) in [(HIGH, HIGH_POWER_START), (LOW, Some(PRESET))] {
        let rewired = screens(&[(1, power)], &[]);
        groups.keep_up(&rewired);
        let [group] = &*groups.resolved(&rewired) else {
            panic!("one screen is one group");
        };
        assert_eq!(
            (group.id, group.marker_power, group.exposure),
            (own(1), power, exposure)
        );
        assert_eq!(groups.group_of(UUID), Some(own(1)));
    }
}

#[test]
fn an_unreadable_calibration_keeps_its_place() {
    let both = screens(&[(0, LOW), (1, LOW)], &[]);
    for start in [kept(&both), with_made(3, "Bay", &[0, 1], &both)] {
        let mut groups = start.clone();
        groups.keep_up(&screens(&[(1, LOW)], &[]));
        assert_eq!(shown(&groups, &screens(&[(1, LOW)], &[]))[0].1, ids(&[1]));
        assert_eq!(groups, start);
    }
}

#[test]
fn a_refused_move_says_why() {
    let screens = screens(&[(0, LOW)], &[]);
    let mut groups = with_made(3, "Empty", &[], &screens);
    for (id, want) in [
        (ScreenGroupId(3), ScreenGroupError::NoScreen),
        (ScreenGroupId(99), ScreenGroupError::NotFound),
    ] {
        assert_eq!(groups.move_all(id, &screens), Err(want));
        assert_eq!(groups.move_trackers(&[UUID], id, &screens), Err(want));
    }
}

#[test]
fn screens_that_shared_a_group_stay_together_after_an_update() {
    let screens = screens(&[(0, LOW), (1, LOW), (2, HIGH), (3, LOW)], &[(0, 1)]);
    // Nobody had saved anything about groups.
    let mut groups = ScreenGroups::from_older_file();
    groups.keep_up(&screens);
    assert_eq!(
        shown(&groups, &screens),
        list(&[
            ("Screens 1 and 4", &[0, 3]),
            ("Screen 3", &[2]),
            ("Screen 2", &[1])
        ])
    );

    let mut groups: ScreenGroups = json5::from_str(
        r#"{ next_id: 4, ungrouped: [3], active: 3, groups: [
                { id: 1, name: "Low power", marker_power: "low", screens: [0] },
                { id: 3, name: "Hall", marker_power: "high", screens: [] },
            ] }"#,
    )
    .unwrap();
    // Reading and saving the file before any screen is known loses nothing.
    groups.keep_up(&CalibratedScreens::default());
    let saved = serde_json::to_string(&groups).unwrap();
    let mut groups: ScreenGroups = json5::from_str(&saved).unwrap();
    groups.keep_up(&screens);
    assert_eq!(
        shown(&groups, &screens),
        list(&[
            ("Screens 1 and 4", &[0, 3]),
            ("Hall", &[2]),
            ("Screen 2", &[1])
        ])
    );
    assert_eq!(groups.group_of(UUID), Some(ScreenGroupId(3)));
}

#[test]
fn power_groups_become_groups_of_the_screens_with_those_markers() {
    let mut groups = ScreenGroups::from_older_file();
    let old: PowerGroups = json5::from_str(
        r#"{ uuid: [7,7,7,7,7,7], active: "high", low: null, high: { exposure_us: 200, gain: 4 } }"#,
    )
    .unwrap();
    groups.adopt(vec![old]);
    groups.adopt_tracker_choices();
    let screens = screens(&[(0, LOW), (1, HIGH)], &[]);
    groups.keep_up(&screens);
    let resolved = groups.resolved(&screens);
    let used = resolved
        .iter()
        .find(|group| Some(group.id) == groups.group_of(UUID))
        .unwrap();
    assert_eq!(
        (&*used.label(), &*used.screens, used.exposure),
        ("Screen 2", &*ids(&[1]), Some(PRESET))
    );

    // A choice made since then wins.
    let mut newer = TrackerGroups::new(UUID);
    newer.group = Some(ScreenGroupId(1));
    groups.set_tracker(newer.clone());
    groups.adopt(vec![old]);
    assert_eq!(groups.tracker(UUID), Some(&newer));
}

#[test]
fn trackers_that_chose_for_themselves_keep_what_they_used() {
    let mut groups: ScreenGroups = json5::from_str(
        r#"{
                groups: [
                    { id: 1, name: "Bay 1", marker_power: "low", screens: [0] },
                    { id: 3, name: "Bay 2", marker_power: "low", screens: [1] },
                ],
                trackers: [
                    { uuid: [1,1,1,1,1,1], active: 1, presets: [
                        { group: 3, preset: { exposure_us: 900, gain: 1 } },
                        { group: 1, preset: { exposure_us: 800, gain: 4 } },
                    ] },
                    { uuid: [2,2,2,2,2,2], active: 1, presets: [
                        { group: 1, preset: { exposure_us: 500, gain: 2 } },
                    ] },
                    { uuid: [3,3,3,3,3,3], active: 3, exposure: "auto", presets: [
                        { group: 3, preset: { exposure_us: 700, gain: 3 } },
                    ] },
                ],
            }"#,
    )
    .unwrap();
    groups.adopt_tracker_choices();

    let preset = |exposure_us, gain| Some(ScreenExposurePreset { exposure_us, gain });
    let exposures: Vec<_> = groups.groups.iter().map(|group| group.exposure).collect();
    assert_eq!(exposures, [preset(800, 4), preset(700, 3)]);
    assert_eq!(
        [1, 2, 3].map(|id| groups.group_of([id; 6])),
        [1, 1, 3].map(|id| Some(ScreenGroupId(id)))
    );
    let odd = groups.tracker([2; 6]).unwrap();
    assert_eq!(
        (odd.exposure, odd.own),
        (ExposureMode::Fixed, preset(500, 2))
    );
    assert_eq!(groups.tracker([3; 6]).unwrap().exposure, ExposureMode::Auto);

    // A saved file is only taken over once.
    let saved = serde_json::to_string(&groups).unwrap();
    let mut again: ScreenGroups = json5::from_str(&saved).unwrap();
    again.adopt_tracker_choices();
    assert_eq!(again, groups);
}

#[test]
fn a_choice_of_screens_makes_an_id_that_says_which() {
    let chosen = ScreenGroupId(CHOSEN_SCREENS).choosing(ScreenId::new(1));
    let chosen = chosen.choosing(ScreenId::new(4));
    assert!(chosen.is_chosen());
    let screens: Vec<_> = ScreenId::all()
        .filter(|id| chosen.has_chosen(*id))
        .collect();
    assert_eq!(screens, ids(&[1, 4]));
    assert!(!own(5).is_chosen() && !own(5).has_chosen(ScreenId::new(0)));
}
