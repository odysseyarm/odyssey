//! The pistol, the mount of the ATS and the lines between them, as `docs/design/README.md` describes them.

use crate::components::art::devices::{ABOVE, Finish, Part, RAIL};
use crate::components::art::mesh::{
    Vec3, ball, band, bar, bent, circle, curve, plate, rectangle, rounded, stacked, turned, wire,
};

/// How far forward the front of the ATS sits.
pub(super) const ATS_FRONT: f32 = 84.0;
/// Where the distances are measured in the drawing: free of the muzzle.
pub(super) const MEASURE_Z: f32 = 118.0;
const LINE: f32 = 0.75;

/// A compact pistol with its sights on the line y = 0. No particular make.
pub(super) fn pistol() -> Vec<Part> {
    let mut parts = Vec::new();
    let mut add = |finish, body, skin| parts.push(Part { finish, body, skin });

    // Slide: narrower at the top, with grip cuts at the back and front.
    let slide = rounded(&[
        [-8.0, 4.5, 2.5],
        [8.0, 4.5, 2.5],
        [12.5, 10.0, 2.5],
        [12.5, 25.0, 2.6],
        [-12.5, 25.0, 2.6],
        [-12.5, 10.0, 2.5],
    ]);
    add(Finish::Slide, 1, bar(&slide, [-98.0, 98.0], 2.2));
    for cut in 0..6 {
        let z = -90.0 + 5.0 * cut as f32;
        let slant = rounded(&[
            [z, 24.0, 0.5],
            [z + 2.2, 24.0, 0.5],
            [z + 4.4, 11.0, 0.5],
            [z + 2.2, 11.0, 0.5],
        ]);
        add(Finish::Recess, 1, plate(&slant, [-12.75, 12.75], 0.1));
    }
    // Ejection port, on the right and over the top, just proud of the slide.
    let port = [
        [1.0, 4.35],
        [8.0, 4.35],
        [9.6, 5.4],
        [12.0, 8.6],
        [12.65, 10.4],
        [12.65, 16.0],
        [9.0, 16.0],
        [1.0, 8.0],
    ];
    add(Finish::Recess, 1, bar(&port, [-10.0, 24.0], 0.05));
    // Barrel.
    add(
        Finish::Slide,
        2,
        turned(
            [0.0, 15.0],
            &[
                [7.0, 96.0],
                [7.0, 99.6],
                [6.4, 100.2],
                [4.8, 100.2],
                [4.8, 98.4],
                [0.0, 98.4],
            ],
        ),
    );
    add(
        Finish::Recess,
        2,
        turned([0.0, 15.0], &[[4.6, 98.5], [0.0, 98.5]]),
    );

    // Sights: a notch at the back and a post at the front.
    for x in [-5.2, 5.2] {
        add(
            Finish::Recess,
            3,
            bar(
                &rectangle([x, 2.2], [5.0, 5.6], 0.6, 0.0),
                [-94.0, -86.0],
                0.5,
            ),
        );
    }
    add(
        Finish::Recess,
        3,
        bar(
            &rectangle([0.0, 4.6], [15.4, 1.6], 0.2, 0.0),
            [-94.0, -86.0],
            0.3,
        ),
    );
    add(
        Finish::Recess,
        4,
        bar(
            &rectangle([0.0, 2.4], [3.4, 5.4], 0.6, 0.0),
            [82.0, 90.0],
            0.5,
        ),
    );

    // Frame: rail, grip tang and grip.
    let frame = rounded(&[
        [84.0, 24.0, 3.0],
        [84.0, 37.0, 4.0],
        [28.0, 40.0, 6.0],
        [14.0, 46.0, 8.0],
        [-38.0, 46.0, 10.0],
        [-62.0, 60.0, 14.0],
        [-92.0, 52.0, 18.0],
        [-92.0, 40.0, 10.0],
        [-107.0, 34.0, 4.0],
        [-104.0, 26.5, 4.0],
        [-96.0, 24.0, 3.0],
    ]);
    add(Finish::Frame, 5, plate(&frame, [-11.5, 11.5], 2.6));
    let grip = curve(
        &[
            [40.0, -40.0, -90.0, 22.0],
            [54.0, -41.0, -90.0, 25.0],
            [68.0, -43.0, -89.0, 29.0],
            [86.0, -47.0, -96.0, 30.5],
            [106.0, -53.0, -104.0, 30.5],
            [122.0, -58.0, -108.0, 30.0],
            [131.0, -60.5, -110.0, 29.5],
        ],
        3,
    );
    add(Finish::Frame, 5, stacked(&grip));
    let base = rounded(&[
        [-56.0, 129.0, 2.0],
        [-55.5, 136.0, 2.5],
        [-113.0, 136.0, 2.5],
        [-112.5, 129.0, 2.0],
    ]);
    add(Finish::Slide, 6, plate(&base, [-15.8, 15.8], 2.0));
    let panel = rounded(&[
        [-51.0, 66.0, 8.0],
        [-55.0, 92.0, 30.0],
        [-65.0, 122.0, 6.0],
        [-101.0, 125.5, 6.0],
        [-96.0, 104.0, 30.0],
        [-82.0, 72.0, 20.0],
        [-76.0, 63.0, 8.0],
    ]);
    add(Finish::Grip, 5, plate(&panel, [-15.6, 15.6], 0.5));
    // Trigger guard and trigger.
    let guard = bent(&[
        [18.0, 40.0, 0.0],
        [15.0, 58.0, 8.0],
        [8.0, 73.5, 14.0],
        [-24.0, 75.5, 16.0],
        [-52.0, 70.0, 0.0],
    ]);
    add(Finish::Frame, 5, band(&guard, 10.0, 4.4));
    let trigger = bent(&[[-19.0, 44.0, 0.0], [-23.0, 55.0, 12.0], [-13.5, 67.5, 0.0]]);
    add(Finish::Slide, 7, band(&trigger, 6.4, 4.4));
    // Slide stop and magazine button.
    add(
        Finish::Slide,
        8,
        plate(
            &rounded(&[
                [-22.0, 28.5, 2.0],
                [4.0, 28.5, 2.0],
                [4.0, 33.5, 2.0],
                [-22.0, 33.5, 2.0],
            ]),
            [-13.0, 0.0],
            0.6,
        ),
    );
    add(
        Finish::Slide,
        9,
        plate(&circle([-47.0, 59.0], 3.6), [-14.6, 0.0], 0.6),
    );
    parts
}

/// The rail that the ATS clamps to, on a plain adapter that reaches from the pistol to wherever the
/// ATS is. The real mount isn't known.
pub(super) fn mount([x, y]: [f32; 2]) -> Vec<Part> {
    let mut parts = Vec::new();
    let mut add = |finish, body, skin| parts.push(Part { finish, body, skin });
    let front = ATS_FRONT;
    let top = y - ABOVE;
    let rail = top - RAIL;
    let shelf = 38.0;
    if x.abs() < 45.0 && (shelf..95.0).contains(&rail) {
        let ends = [front - 44.0, front];
        let section = [
            [x - 8.7, rail, 0.3],
            [x + 8.7, rail, 0.3],
            [x + 10.4, rail - 1.7, 0.3],
            [x + 7.8, rail - 4.4, 0.3],
            [x + 7.8, rail - 5.4, 0.0],
            [x - 7.8, rail - 5.4, 0.0],
            [x - 7.8, rail - 4.4, 0.3],
            [x - 10.4, rail - 1.7, 0.3],
        ];
        add(Finish::Frame, 5, bar(&rounded(&section), ends, 0.3));
        let post = rectangle(
            [x, shelf.midpoint(rail) - 3.5],
            [15.6, rail - shelf + 3.0],
            0.5,
            0.0,
        );
        add(Finish::Frame, 5, bar(&post, ends, 0.3));
        if x.abs() > 6.0 {
            let (left, right) = (x.min(0.0) - 7.8, x.max(0.0) + 7.8);
            let arm = rounded(&[
                [left, shelf - 4.0, 0.8],
                [right, shelf - 4.0, 0.8],
                [right, shelf + 2.0, 0.8],
                [left, shelf + 2.0, 0.8],
            ]);
            add(Finish::Frame, 5, bar(&arm, ends, 0.6));
        }
    }
    parts
}

/// The line of the sights, the line of the ATS, and the distances between them.
pub(super) fn measures([x, y]: [f32; 2]) -> Vec<Part> {
    let mut parts = Vec::new();
    let mut add = |finish, skin| {
        parts.push(Part {
            finish,
            body: 0,
            skin,
        });
    };
    let z = MEASURE_Z;
    let corner: Vec3 = [x, 0.0, z];
    // Dashes from behind the back sight to past the distances.
    for dash in 0..22_u8 {
        let start = -88.0 + 10.0 * f32::from(dash);
        add(
            Finish::SightLine,
            wire([0.0, 0.0, start], [0.0, 0.0, start + 6.0], LINE),
        );
    }
    for dash in 0..3_u8 {
        let start = ATS_FRONT + 3.0 + 9.0 * f32::from(dash);
        add(
            Finish::Measure,
            wire([x, y, start], [x, y, start + 5.0], LINE * 0.8),
        );
    }
    add(Finish::SightLine, ball([0.0, 0.0, z], 2.4));
    add(Finish::Measure, ball([x, y, z], 2.4));
    if x.abs() > 0.5 {
        add(Finish::Measure, wire([0.0, 0.0, z], corner, LINE));
    }
    if y.abs() > 0.5 {
        add(Finish::Measure, wire(corner, [x, y, z], LINE));
    }
    parts
}
