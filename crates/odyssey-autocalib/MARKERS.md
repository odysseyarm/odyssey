# Tracker markers: where they can go, and the order the tracker needs

The calibration wizard measures where the six infrared marker LEDs are and writes their positions
into `ScreenCalibration::object_points`. Positions are in meters, with x to the right and y down from
the top-left corner, and z away from the viewer. The hub's tracker then finds the markers in the
controller's camera by their geometry.

## What the wizard does

`markers.rs` takes the bright spots in the infrared image and places each one on the screen plane.
It keeps the spots that are on the screen or no more than 25 % of the screen's size beyond an edge,
because markers sit on the bezel or behind a projector screen. Exactly six spots must remain.
`placement.rs` then puts them in the order the tracker needs, without assuming a fixed layout. If a
frame cannot be ordered, the markers step says so ("The markers can't be told apart"), and the log
gets a plain description of the spots.

From one spot, all markers get a z of 0, and one that isn't level with the picture ends up a little to
the side. From several spots, `spots.rs` finds where the rays to each marker meet, so x, y and z are
right.

## The order is the contract

The tracker uses `object_points[0..3]` as the seed of a three-point pose solve. It finds the
matching image points by testing every triple against these rules (`odyssey-cv` rev 2700dae in
`Cargo.lock`, `identify_markers_from_screen_calibration` in `foveated.rs`):

- `[1]` and `[2]` are the ends of a nearly straight row with exactly one other marker between
  them. The tracker counts a point as between when the angle at that point is wider than about 143
  degrees. No other marker may count as between.
- `[0]` lies below `[1]` along gravity. The cross product of `[0] - [1]` and `[2] - [1]` is not
  positive in the image (y down), so `[2]` is the row's right end.
- `[3]`, `[4]`, and `[5]` are not part of the seed. The tracker matches them by reprojection, so
  they can be in any order.
- The tracker then checks every candidate against all six markers, and with a pose solve over all
  six.

If only one screen is calibrated, tracking also starts when the camera sees exactly five markers and
nothing else. The order doesn't matter then, because the tracker tries all of them.

`placement::tracker_order` applies the same tests in the screen's frame, with these margins:

- The middle marker must reach straightness 0.9 rather than 0.8.
- Every other marker must be at 0.6 or less.
- `[0]` must be at least 5 % of the markers' extent below `[1]`, and 15 degrees off the row.

It picks the widest triple that passes, puts the marker between the row's ends fourth, and puts the
other two in order of x. The margins are ours, not the tracker's. They make an order that holds in
the controller's image and not only in the screen's frame, and they can reject an arrangement that
the tracker would accept.

## Placement for several screens

Give each screen that one tracker aims at a different arrangement of its six markers. The tracker
uses the measured marker positions to find out which screen it sees. Odyssey compares the
[screens that could go together](../../docs/development/desktop.md#screen-groups) and keeps two that
look alike apart.

Change the proportions of the arrangement, such as the position of the middle marker in the row or
the height of a lower marker. The same arrangement at a larger size is not different enough, because
it looks the same to the tracker from farther away. Each arrangement must still follow the rules in
[The order is the contract](#the-order-is-the-contract). Moving
one marker along its edge by a quarter of the picture's width is nearly always enough, and 15% is
often too little. This comes from synthetic views. When two screens look alike, the Screens page
says which marker to move and how far.

Screens with different marker power or exposure can use the same arrangement, because a tracker
looks for only one of them at a time.

Two screens that differ in one marker have the other five in common. That is enough, because with
more than one calibrated screen, in any group, a tracker needs all six markers to start. Odyssey
doesn't know the screens of another computer. If a tracker can see one, make at least two markers
different. Otherwise, a tracker whose computer has one screen can take the other for its own while
the marker that differs is covered.

## What was tested

`crates/odyssey-hub-server/tests/marker_order.rs` builds a `ScreenCalibration` and runs the
tracker's own `identify_markers_from_screen_calibration` on synthetic views. It uses 45 camera
positions (five positions in front of the screen, three distances from 1.5 to 4 m, and three
rolls), sets gravity the way the tracker expects it, and shuffles the points. The results:

- The tracker identifies the original Python autocalib's pattern in every view, in that order.
  That pattern (`screen-autocalib/mathstuff.py`, `marker_pattern`) is
  `[0.2, 1], [0.2, 0], [0.8, 0], [0.5, 0], [0.5, 1], [0.8, 1]` of the screen: three markers along
  the top edge and three along the bottom. 18 of its 720 orders are identified: those with `[1]`
  and `[2]` at the top row's ends, `[0]` at any of the bottom three, and the rest in any order.
- The tracker does not identify the pattern with `[1]` and `[2]` swapped, or with the middle
  marker first.
- The tracker identifies the order that `tracker_order` picks in every view: for the pattern in
  any input order, for markers on a TV's bezel (from a real log), with 2 and 5 mm of measurement
  error, mirrored, and for markers well inside the picture (behind a projector screen).
- With a row along the bottom and the other markers scattered above it, `tracker_order` finds no
  order, and the tracker identifies none either.
- Standing on the circle through the seed's three markers (the "danger cylinder" of a three-point
  solve) is a weak spot, not a limit. About nine in ten positions on the circle still lock on, and
  all positions off it (0.6 and 1.15 of its radius) do. The review lists the circle's center and
  radius.

## Calibrations from earlier versions

Earlier versions of the wizard looked for markers at `[0.18, 0.29], [0.15, 0.82], [0.77, 0.80],
[0.51, 0.35], [0.79, 0.25], [0.49, 0.76]` of the screen, in that order. That is the vision tool's
"for serious wall" pattern (`screeninfogen.rs`), which belongs to a single installation. It is not
the pattern of the original autocalib. In that order, with the camera orientation the tests assume
(see [Open questions](#open-questions)), the tracker identified the markers in none of the 45
views. A calibration saved by an earlier version of the wizard stores its markers in that order,
so by this test it would not track. Recalibrate with this version. If the old calibration was used,
check it with the hub.

## Open questions

- The tests use a camera with x right and y down, as the Python pattern and the tracker's own
  documentation (gravity "towards the ground, positive y") do. Nobody has checked the orientation
  of the real tracker camera's images against hardware.
- Only the tracker's identification was run, not its pose filter over time. With more than one
  calibrated screen, the tracker also drops lock when the aim point is more than 2 % outside the
  screen's width (`helpers.rs`). That behavior was read in the code, not run.
- The numbers for the seed circle ("about nine in ten") come from exact synthetic data. Noise may
  change them.
