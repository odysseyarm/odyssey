use nalgebra::{Point3, UnitQuaternion};
use odyssey_common::MarkerPower;
use odyssey_cv::foveated::identify_markers;

use super::*;

type Places = [[f64; 2]; 6];

/// Marker positions in multiples of the picture's width and height.
const EDGES: Places = [
    [0.2, 0.0],
    [0.5, 0.0],
    [0.8, 0.0],
    [0.2, 1.0],
    [0.5, 1.0],
    [0.8, 1.0],
];
const TOP_AND_SIDES: Places = [
    [0.22, -0.04],
    [0.52, -0.03],
    [0.80, -0.04],
    [1.01, 0.08],
    [1.02, 0.42],
    [-0.02, 0.38],
];
const TV: [f64; 2] = [1.22, 0.69];
const PROJECTOR: [f64; 2] = [2.21, 1.25];

fn screen(places: Places, [width, height]: [f64; 2]) -> Screen {
    let markers = places.map(|[x, y]| Point2::new(x * width, y * height));
    let order = tracker_order(&markers).unwrap().order;
    Screen {
        rotation: UnitQuaternion::identity(),
        homography: Matrix3::new_nonuniform_scaling(&nalgebra::Vector2::new(
            1.0 / width as f32,
            1.0 / height as f32,
        )),
        object_points: order.map(|n| Point3::new(markers[n].x as f32, markers[n].y as f32, 0.0)),
        marker_power: MarkerPower::Low,
        surface: None,
    }
}

fn numbered(screens: impl IntoIterator<Item = Screen>) -> Calibrations {
    ScreenId::all().zip(screens).collect()
}

fn found(screens: &Calibrations) -> Vec<LookAlike> {
    look_alikes(&ScreenGroups::default(), screens)
}

#[test]
fn the_same_arrangement_looks_alike_on_any_screen() {
    let tv = screen(EDGES, TV);
    for (name, size) in [
        ("the same", TV),
        ("larger", PROJECTOR),
        ("16:10", [2.2, 1.375]),
        ("4:3", [2.0, 1.5]),
        ("21:9", [0.8, 0.335]),
    ] {
        assert!(look_alike(&tv, &screen(EDGES, size)), "{name}");
        assert!(look_alike(&screen(EDGES, size), &tv), "{name}");
    }
    assert!(!look_alike(&tv, &screen(TOP_AND_SIDES, PROJECTOR)));
    // A few centimeters are too little to be sure.
    let mut nudged = EDGES;
    nudged[1][0] += 0.05;
    assert!(look_alike(&tv, &screen(nudged, TV)));
}

#[test]
fn a_tilted_screen_still_looks_like_itself() {
    let mut tilted = screen(EDGES, TV);
    tilted.rotation = UnitQuaternion::from_euler_angles(0.3, 0.0, 0.0);
    let mut larger = screen(EDGES, PROJECTOR);
    larger.rotation = tilted.rotation;
    assert!(look_alike(&tilted, &larger));
}

#[test]
fn six_different_screens_are_all_fine() {
    let sizes = [TV, PROJECTOR, [1.0, 0.56], TV, [2.0, 1.12], TV];
    let places: [Places; 6] = [
        EDGES,
        [
            [0.2, 0.0],
            [0.35, 0.0],
            [0.8, 0.0],
            [0.2, 1.0],
            [0.65, 1.0],
            [0.8, 1.0],
        ],
        [
            [0.2, 0.0],
            [0.65, 0.0],
            [0.8, 0.0],
            [0.2, 1.0],
            [0.5, 0.7],
            [0.8, 1.0],
        ],
        [
            [0.2, 0.0],
            [0.5, 0.0],
            [0.8, 0.0],
            [0.2, 0.6],
            [0.5, 1.0],
            [0.8, 0.6],
        ],
        [
            [0.2, 0.0],
            [0.35, 0.0],
            [0.8, 0.0],
            [0.2, 1.0],
            [0.4, 0.6],
            [0.8, 0.6],
        ],
        [
            [0.2, 0.0],
            [0.65, 0.0],
            [0.8, 0.0],
            [0.2, 0.6],
            [0.65, 1.0],
            [0.8, 1.0],
        ],
    ];
    let screens = numbered(places.into_iter().zip(sizes).map(|(p, s)| screen(p, s)));
    assert_eq!(calibrated_screens(&screens).look_alikes(), []);
    assert_eq!(found(&screens), []);
}

#[test]
fn only_screens_that_one_tracker_would_use_are_compared() {
    let mut high = screen(EDGES, PROJECTOR);
    high.marker_power = MarkerPower::High;
    assert_eq!(found(&numbered([screen(EDGES, TV), high])), []);
}

/// Makes the moves that were suggested.
fn fixed(mut screens: Calibrations) -> Calibrations {
    for LookAlike { screen, fix, .. } in found(&screens) {
        let fix = fix.expect("one marker is enough");
        let calibration = screens.get_mut(screen).unwrap();
        let marker = calibration.object_points[fix.marker].xy().cast::<f64>();
        assert!(((fix.to - marker).norm() - fix.distance_m).abs() < 1e-6);
        let (width, _) = calibration.picture_size().unwrap();
        *calibration = moved(calibration, fix.marker, fix.to - marker, width.into()).unwrap();
    }
    screens
}

#[test]
fn the_suggested_moves_make_every_screen_different() {
    for (screens, change) in [
        (
            vec![screen(EDGES, TV), screen(EDGES, PROJECTOR)],
            vec![(1, 0)],
        ),
        (
            vec![screen(TOP_AND_SIDES, TV), screen(TOP_AND_SIDES, TV)],
            vec![(1, 0)],
        ),
        (
            vec![screen(EDGES, TV), screen(EDGES, TV), screen(EDGES, TV)],
            vec![(1, 0), (2, 0)],
        ),
    ] {
        let screens = numbered(screens);
        let asked: Vec<_> = found(&screens)
            .iter()
            .map(|found| (found.screen.get(), found.like.get()))
            .collect();
        assert_eq!(asked, change);
        assert_eq!(calibrated_screens(&fixed(screens)).look_alikes(), []);
    }
}

/// The check has to hold for the noise of a real camera, not only for perfect pictures.
#[test]
fn a_tracker_names_the_right_screen_after_the_move() {
    let screens = fixed(numbered([screen(EDGES, TV), screen(EDGES, PROJECTOR)]));
    let mut random = 1_u64;
    let mut noise = move || {
        // xorshift64, spread evenly over -1..1.
        random ^= random << 13;
        random ^= random >> 7;
        random ^= random << 17;
        (random >> 11) as f64 / (1_u64 << 52) as f64 - 1.0
    };
    let mut named = 0;
    for turn in 0..2_000 {
        let (id, shown) = screens.iter().nth(turn % 2).unwrap();
        let markers = shown.object_points.map(|p| p.coords.cast::<f64>());
        let center = markers.iter().sum::<Vector3<f64>>() / 6.0;
        let distance =
            (1.0 + 1.0 * (noise() + 1.0)) * 2.0 * f64::from(shown.picture_size().unwrap().0);
        let camera = center + Vector3::new(noise(), 0.5 * noise(), -1.0) * distance * 0.5;
        let Some((mut seen, gravity)) = sees(&markers, camera, center, Vector3::y()) else {
            continue;
        };
        for point in &mut seen {
            point.x += (0.002 * noise()) as f32;
            point.y += (0.002 * noise()) as f32;
        }
        if let Some((_, _, screen)) = identify_markers(&seen, gravity, screens.for_cv()) {
            assert_eq!(screen, id.get(), "seen from {camera}");
            named += 1;
        }
    }
    assert!(named > 1_900, "only {named} of 2000 were recognized");
}
