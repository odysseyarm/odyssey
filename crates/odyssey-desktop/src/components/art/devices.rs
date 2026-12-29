//! The devices, as `docs/design/README.md` describes them.
//!
//! Millimeters: x to the right, y down and z toward the front.

use super::mesh::{Triangle, bar, circle, plate, rectangle, rounded, slab, turned, windowed};
use super::render::Color;

/// What a part is made of. The style guide gives each its color.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(in crate::components) enum Finish {
    Slide,
    Frame,
    /// The rough panels on the grip.
    Grip,
    /// Openings and the parts set into the slide and frame.
    Recess,
    Tracker,
    /// The window of the ATS.
    Glass,
    Screw,
    /// The line of the sights.
    SightLine,
    /// The distances, and the line of the ATS.
    Measure,
    /// Plugs.
    Metal,
    /// Marks on a housing.
    Print,
    /// A light that is on. It has the same color from every side.
    Light(Color),
}

impl Finish {
    /// Drawn as a flat line instead of a shaded solid with an outline.
    pub(in crate::components) fn is_line(self) -> bool {
        matches!(self, Self::SightLine | Self::Measure | Self::Light(_))
    }
}

pub(in crate::components) struct Part {
    pub(in crate::components) finish: Finish,
    /// Parts with the same number are one body, with no outline between them.
    pub(in crate::components) body: u8,
    pub(in crate::components) skin: Vec<Triangle>,
}

/// How far the housing of the ATS reaches above its window.
pub(in crate::components) const ABOVE: f32 = 9.4;
/// The bottom of the rail, above the top of the housing.
pub(in crate::components) const RAIL: f32 = 4.4;

/// The ATS with the middle of its window at `[x, y]` and its front at `front`: a black square
/// housing with four grooves down each side, a slanted lower front, and a clamp on top.
pub(in crate::components) fn ats([x, y]: [f32; 2], front: f32) -> Vec<Part> {
    /// Half the width of the housing, and how far it reaches below the window.
    const HALF: f32 = 11.5;
    const BELOW: f32 = 13.6;
    const LENGTH: f32 = 37.8;
    /// Holes along the left of the clamp, behind the front.
    const SCREWS: [f32; 4] = [16.5, 20.0, 27.2, 32.0];

    let mut parts = Vec::new();
    let mut add = |finish, body, skin| parts.push(Part { finish, body, skin });
    let (top, bottom) = (y - ABOVE, y + BELOW);
    let along = |from: f32, to: f32| [front - to, front - from];

    let housing = rounded(&[
        [x - HALF, top, 0.6],
        [x + HALF, top, 0.6],
        [x + HALF, bottom - 1.5, 0.6],
        [x + HALF - 1.5, bottom, 0.6],
        [x - HALF + 1.5, bottom, 0.6],
        [x - HALF, bottom - 1.5, 0.6],
    ]);
    add(
        Finish::Tracker,
        20,
        windowed(
            &housing,
            front - LENGTH,
            |py| front - 0.75 * (py - bottom + 4.0).max(0.0),
            [x, y],
            [6.4, 5.2, 1.6],
        ),
    );
    add(
        Finish::Glass,
        21,
        turned(
            [x, y],
            &[
                [5.4, front - 1.6],
                [4.2, front - 1.2],
                [2.4, front - 0.95],
                [0.0, front - 0.85],
            ],
        ),
    );
    for groove in 0..4_u8 {
        let z = front - 7.25 * f32::from(groove + 1);
        let (high, low) = (top + 6.8, top + 21.9);
        let slot = rounded(&[
            [z - 1.55, high, 1.5],
            [z + 1.55, high, 1.5],
            [z + 1.55, low, 0.3],
            [z - 1.55, low, 0.3],
        ]);
        add(
            Finish::Recess,
            20,
            plate(&slot, [x - HALF - 0.05, x + HALF + 0.05], 0.02),
        );
    }
    // The cover in the back, cut away at the corner for its screw.
    let cover = rounded(&[
        [x - 10.6, y - 6.7, 2.4],
        [x + 10.6, y - 6.7, 2.4],
        [x + 10.6, y + 8.0, 1.5],
        [x + 6.0, y + 12.3, 1.5],
        [x - 10.6, y + 12.3, 2.4],
    ]);
    add(
        Finish::Tracker,
        22,
        bar(&cover, along(LENGTH - 1.0, LENGTH + 1.6), 0.4),
    );
    add(
        Finish::Recess,
        20,
        bar(
            &circle([x + 9.2, y + 11.2], 1.2),
            along(LENGTH - 1.0, LENGTH + 0.1),
            0.05,
        ),
    );

    // The clamp: a block on the left, and a jaw on the right that hooks over the rail.
    let clamp = along(11.8, LENGTH);
    let corner = |[px, py]: [f32; 2]| [x + px, top + py, 0.35];
    let block = [
        [-12.4, -RAIL],
        [-5.7, -RAIL],
        [-5.7, -1.2],
        [-6.5, 0.0],
        [-6.5, 2.7],
        [-11.5, 2.7],
        [-12.4, 1.7],
    ];
    add(
        Finish::Tracker,
        23,
        bar(&rounded(&block.map(corner)), clamp, 0.35),
    );
    let jaw = [
        [5.8, 0.5],
        [5.8, -RAIL],
        [8.9, -RAIL],
        [10.4, -6.2],
        [8.6, -7.7],
        [8.9, -8.5],
        [11.5, -8.5],
        [13.4, -6.6],
        [13.4, 1.0],
        [11.5, 2.7],
        [11.0, 0.5],
    ];
    add(
        Finish::Tracker,
        24,
        bar(&rounded(&jaw.map(corner)), clamp, 0.35),
    );
    let [low, high] = along(13.5, 35.2);
    let channel = rounded(&[
        [low, top - 4.0, 0.6],
        [high, top - 4.0, 0.6],
        [high, top + 0.9, 0.6],
        [low, top + 0.9, 0.6],
    ]);
    add(
        Finish::Recess,
        23,
        plate(&channel, [x - 12.45, x - 8.0], 0.02),
    );
    for (at, screw) in SCREWS.into_iter().enumerate() {
        let head = |radius: f32| circle([front - screw, top - 1.7], radius);
        add(
            Finish::Screw,
            25,
            plate(&head(1.5), [x - 12.9, x - 8.0], 0.25),
        );
        // The middle two go through to the jaw.
        if at == 1 || at == 2 {
            add(
                Finish::Screw,
                25,
                plate(&head(1.5), [x + 8.0, x + 13.8], 0.25),
            );
        }
    }

    parts
}

/// A USB stick: a plug, a black housing with grooves at its round end, a button and a light.
pub(in crate::components) fn dongle(light: Color) -> Vec<Part> {
    let mut parts = Vec::new();
    let mut add = |finish, body, skin| parts.push(Part { finish, body, skin });
    let plug = rectangle([0.0; 2], [12.0, 4.5], 0.4, 0.4);
    add(Finish::Metal, 1, bar(&plug, [22.0, 35.0], 0.3));
    for side in [-2.6, 2.6] {
        let hole = rectangle([side, 30.0], [2.2, 2.4], 0.1, 0.1);
        add(Finish::Recess, 1, slab(&hole, [-2.3, -2.2], 0.02));
    }
    let housing = rounded(&[
        [-8.6, 23.0, 2.0],
        [8.6, 23.0, 2.0],
        [8.6, -27.0, 8.0],
        [-8.6, -27.0, 8.0],
    ]);
    add(Finish::Tracker, 2, slab(&housing, [-4.2, 4.2], 1.4));
    for groove in 0..3_u8 {
        let z = -14.5 - 3.4 * f32::from(groove);
        let cut = rectangle([0.0, z], [12.5 - 1.6 * f32::from(groove), 1.3], 0.6, 0.6);
        add(Finish::Recess, 2, slab(&cut, [-4.26, -4.1], 0.02));
    }
    let print = rectangle([0.0, 11.5], [2.2, 13.0], 1.0, 1.0);
    add(Finish::Print, 2, slab(&print, [-4.26, -4.1], 0.02));
    add(
        Finish::Recess,
        2,
        slab(&circle([0.0, 0.0], 1.0), [-4.26, -4.1], 0.02),
    );
    add(
        Finish::Light(light),
        3,
        slab(&circle([0.0, -6.0], 1.9), [-4.35, -4.1], 0.02),
    );
    parts
}

/// The box that powers the markers: four numbered outputs along its front, a light and a button.
pub(in crate::components) fn marker_board(light: Color) -> Vec<Part> {
    let mut parts = Vec::new();
    let mut add = |finish, body, skin| parts.push(Part { finish, body, skin });
    let housing = rectangle([0.0; 2], [112.0, 36.0], 3.0, 3.0);
    add(Finish::Tracker, 1, slab(&housing, [-11.0, 11.0], 1.6));
    for output in 0..4_u8 {
        let x = -40.0 + 23.0 * f32::from(output);
        add(
            Finish::Recess,
            1,
            bar(
                &rectangle([x, 2.0], [11.0, 8.0], 0.8, 0.8),
                [17.9, 18.05],
                0.02,
            ),
        );
        add(
            Finish::Metal,
            4,
            bar(
                &rectangle([x, 3.2], [7.6, 3.2], 0.4, 0.4),
                [17.9, 18.4],
                0.1,
            ),
        );
        // One dot more for each output, as a number that reads at any size.
        for dot in 0..=output {
            let x = x + 2.6 * (f32::from(dot) - f32::from(output) / 2.0);
            add(
                Finish::Print,
                1,
                slab(&circle([x, 13.0], 0.8), [-11.06, -10.9], 0.02),
            );
        }
    }
    let label = rectangle([-15.0, -3.0], [58.0, 5.0], 2.0, 2.0);
    add(Finish::Recess, 1, slab(&label, [-11.06, -10.9], 0.02));
    add(
        Finish::Light(light),
        2,
        slab(&circle([40.0, -8.0], 2.4), [-11.3, -10.9], 0.02),
    );
    add(
        Finish::Screw,
        3,
        slab(&circle([40.0, 3.0], 4.0), [-12.2, -10.5], 0.5),
    );
    parts
}
