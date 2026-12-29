//! Plain-language text for everything the calibration core reports as an enum.
//! The core returns data only. This is the one place that decides the words.
//!
//! Every `match` below is exhaustive on purpose: a new `Hint` or `MarkerHint`
//! variant fails to compile here instead of reaching a tech as a blank banner.

use nalgebra::Vector3;
use odyssey_autocalib::session::{Circle, Hint, MarkerHint, SideSet, Step};
use odyssey_common::ScreenCalibration;
use odyssey_phone_capture::{Place, Way};

use super::kind::SizeOrigin;
use super::worker::FailureKind;
use crate::components::wizard::{Icon, Tone};

/// A status banner: a short headline and one actionable sentence.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Message {
    pub tone: Tone,
    pub icon: Icon,
    pub title: String,
    pub detail: String,
}

fn message(tone: Tone, icon: Icon, title: &str, detail: &str) -> Message {
    Message {
        tone,
        icon,
        title: title.into(),
        detail: detail.into(),
    }
}

/// What to tell the tech about the camera's view of the dot pattern.
pub(crate) fn screen_hint(hint: Hint) -> Message {
    use Tone::{Attention, Good};
    match hint {
        Hint::Ready => message(
            Good,
            Icon::Check,
            "Looks good",
            "Hold the camera still and select Next.",
        ),
        Hint::ScreenNotFound => message(
            Attention,
            Icon::Viewfinder,
            "The camera can't see the screen yet",
            "Point the camera at the screen so the entire dot pattern is visible.",
        ),
        Hint::ScreenPartlyVisible => message(
            Attention,
            Icon::MoveAway,
            "The dot pattern isn't fully visible",
            "Move the camera back a little, or aim it so the entire screen is visible and centered in the picture.",
        ),
        Hint::TooDark => message(
            Attention,
            Icon::Moon,
            "The picture is too dark",
            "Move the Brightness slider up, or turn on a light in the room.",
        ),
        Hint::TooBright => message(
            Attention,
            Icon::Sun,
            "The picture is too bright",
            "Move the Brightness slider down. If sunlight or a lamp shines on the screen, close the curtains or turn the lamp off.",
        ),
        Hint::TooClose => message(
            Attention,
            Icon::MoveAway,
            "Move the camera back a little",
            "The camera is too close to the screen to measure it. Keep it at least 2 feet (0.6 m) from the screen.",
        ),
        Hint::TooFar => message(
            Attention,
            Icon::MoveCloser,
            "Move the camera closer",
            "The camera is too far from the screen to see the dots clearly.",
        ),
        Hint::DepthPoor => message(
            Attention,
            Icon::Cube,
            "The camera can't read the screen well",
            "Keep the camera still and out of direct sunlight, and make sure there are no reflections on the screen. If that doesn't help, move the camera slightly.",
        ),
        Hint::CameraTiltedTooMuch => message(
            Attention,
            Icon::Rotate,
            "The camera is tilted",
            "Level the camera so it isn't pointing up or down or leaning to one side.",
        ),
        Hint::EdgesCropped => message(
            Attention,
            Icon::Crop,
            "The TV is cutting off the edges of the picture",
            "In the TV's picture settings, turn on 'Just Scan', 'Screen Fit' or 'PC mode' so the whole picture shows.",
        ),
        Hint::ScreenTooOblique => message(
            Attention,
            Icon::FaceOn,
            "Face the screen more directly",
            "The camera is too far to the side. Move it toward the middle of the screen.",
        ),
    }
}

/// Where to put the camera for one of several spots: a title and what to do.
pub(crate) fn spot_words(place: Place) -> (&'static str, &'static str) {
    match place {
        Place::Middle => (
            "Measure from the middle",
            "Spot 1 of 3. Hold the camera in front of the screen so the whole screen is in view.",
        ),
        Place::Left => (
            "Measure from the left",
            "Spot 2 of 3. Take the camera to the left and point it at the middle of the screen.",
        ),
        Place::Right => (
            "Measure from the right",
            "Spot 3 of 3. Take the camera as far to the right as it was to the left, and point it at the middle of the screen.",
        ),
    }
}

/// What to tell the tech while the camera isn't at the right spot yet.
pub(crate) fn way_hint(way: Way) -> Message {
    let how = if way.little { " a little" } else { "" };
    message(
        Tone::Attention,
        if way.to == "left" {
            Icon::ArrowLeft
        } else {
            Icon::ArrowRight
        },
        &format!("Move the camera{how} to the {}", way.to),
        "Keep the whole dot pattern in view.",
    )
}

/// What to say about how flat a projector's screen is, from its highest to its lowest part.
pub(crate) fn flatness_text(uneven_m: f64) -> String {
    /// The measurement can't tell a flat screen from one that is this uneven.
    const FLAT_M: f64 = 0.003;
    let most = (uneven_m * 1000.0).ceil();
    if uneven_m <= FLAT_M {
        format!("Your screen is flat within {most:.0} mm.")
    } else {
        format!(
            "Your screen isn't perfectly flat (up to {most:.0} mm). Odyssey measured its shape and corrects your aim for it."
        )
    }
}

/// What to say when nothing told which way is down.
pub(crate) const ASSUMED_STRAIGHT: &str =
    "Assuming the screen is straight, not leaning forward, back or to a side.";

/// The name of what [`lean_text`] says.
pub(crate) const LEAN_LABEL: &str = "How the screen leans";

/// How the screen of `calibration` leans, for someone who faces it.
pub(crate) fn lean_text(calibration: &ScreenCalibration<f32>) -> String {
    // The screen's frame has x to the right, y down and z away from the viewer.
    let down = calibration.rotation * Vector3::y();
    let toward = |amount: f32, ways: [&str; 2]| {
        let degrees = amount.atan2(down.y).to_degrees().round();
        let way = if degrees > 0.0 { ways[0] } else { ways[1] };
        (degrees != 0.0).then(|| format!("{:.0}° {way}", degrees.abs()))
    };
    let leans = [
        toward(-down.z, ["forward", "back"]),
        toward(down.x, ["to the right", "to the left"]),
    ];
    let leans: Vec<String> = leans.into_iter().flatten().collect();
    if leans.is_empty() {
        "less than 1°".to_owned()
    } else {
        leans.join(", ")
    }
}

/// What to tell the tech about the tracker markers in the infrared view.
pub(crate) fn marker_hint(hint: MarkerHint) -> Message {
    use Tone::{Attention, Good};
    match hint {
        MarkerHint::Ready => message(
            Good,
            Icon::Check,
            "All 6 markers found",
            "Select Measure when you're ready.",
        ),
        MarkerHint::NoMarkers => message(
            Attention,
            Icon::Bulb,
            "No markers found",
            "The camera can't see any markers. Turn them on, and make sure nothing is between the camera and the markers.",
        ),
        MarkerHint::TooFewMarkers { found } => message(
            Attention,
            Icon::Bulb,
            &format!("Only {found} of 6 markers found"),
            "Make sure all six markers are turned on and in the camera's view.",
        ),
        MarkerHint::WrongCount { near_screen } if near_screen > 6 => message(
            Attention,
            Icon::Warning,
            &format!("{near_screen} bright spots on or near the screen instead of 6"),
            "Something other than a marker shows up as a bright spot. Make sure there are no bright lights or reflections, including sunlight, on or near the screen, or lower Marker brightness until only the six markers show.",
        ),
        MarkerHint::WrongCount { near_screen } => message(
            Attention,
            Icon::Warning,
            &format!("Only {near_screen} bright spots on or near the screen instead of 6"),
            "Make sure all six markers are turned on and placed on or just around the screen. Markers far from the screen's edge aren't counted.",
        ),
        MarkerHint::NoRow => message(
            Attention,
            Icon::Warning,
            "The markers can't be told apart",
            "Place three of the six markers in a nearly straight row, with one clearly between the other two, and place another marker lower than the left end of the row. For the full rules, see \"Where the markers can go\" below.",
        ),
    }
}

/// What to tell the tech when a step fails: a headline and what to do next.
pub(crate) fn failure_message(kind: FailureKind, size_origin: Option<SizeOrigin>) -> Message {
    let (icon, title, detail): (Icon, &str, String) = match kind {
        FailureKind::CameraOpen => (
            Icon::Camera,
            "Couldn't start the camera",
            "Unplug the camera, plug it back in, then try again. If it still doesn't start, plug it into a different USB 3 port directly on the computer.".into(),
        ),
        FailureKind::CameraLost => (
            Icon::Camera,
            "The camera stopped sending pictures",
            "Make sure the USB cable is pushed in firmly, then try again.".into(),
        ),
        FailureKind::ScreenDots => (
            Icon::Viewfinder,
            "The camera couldn't see the dot pattern",
            "Keep the camera still with the entire screen in view, and make sure nothing blocks the screen. Then try again.".into(),
        ),
        FailureKind::ScreenDepth => (
            Icon::Cube,
            "The camera couldn't read the screen",
            "Keep the camera still and out of direct sunlight, and make sure there are no reflections on the screen. Then try again.".into(),
        ),
        FailureKind::ScreenGeometry => (
            Icon::FaceOn,
            "The screen doesn't look flat or isn't facing the camera",
            "Make sure the camera faces the front of the screen, the screen is flat, and the dot pattern isn't stretched or covered, then try again.".into(),
        ),
        FailureKind::Markers => (
            Icon::Bulb,
            "The markers weren't where Odyssey expected",
            "Make sure all six markers are turned on and placed on or just around this screen, then try again.".into(),
        ),
        FailureKind::EdgesCropped(sides) => (
            Icon::Crop,
            "The TV is cutting off the picture",
            format!(
                "The TV is cutting off the {}. In the TV's picture settings, turn on 'Just Scan', 'Screen Fit' or 'PC mode', then try again. If the TV can't show the whole picture, go back and clear any size you entered. If the TV gave Odyssey a size, select \"Measure the size with the camera\".",
                sides_words(sides)
            ),
        ),
        FailureKind::SpotsTooClose => (
            Icon::Viewfinder,
            "The camera was too close to its earlier spots",
            "Take it farther to the side, then try again. Odyssey kept your other spots.".into(),
        ),
        FailureKind::SpotsUncertain => (
            Icon::Viewfinder,
            "This spot didn't make the result exact enough",
            "Hold the camera closer to the screen and farther to the side, and keep it still. Then try again. Odyssey kept your other spots.".into(),
        ),
        FailureKind::SpotsDisagree => (
            Icon::Warning,
            "Something moved between the spots",
            "The screen, its picture or a marker isn't where the first spot had it. Or another light was taken for a marker. Leave everything in place and make sure nothing else bright is near the screen, then measure all three spots again.".into(),
        ),
        FailureKind::SizeInvalid => (
            Icon::Warning,
            "That size doesn't look right",
            "Go back and enter the diagonal in inches, or leave the size empty and let the camera measure it.".into(),
        ),
        FailureKind::SizeShape => match size_origin {
            Some(SizeOrigin::Panel) => (
                Icon::FaceOn,
                "The TV's size doesn't match the shape of the picture",
                "The picture on this display looks stretched or boxed in. Set the display to its normal resolution with no scaling, or go back and enter the size yourself.".into(),
            ),
            _ => (
                Icon::FaceOn,
                "The size you entered doesn't match the shape of the screen",
                "A screen of that size would be a different shape from the picture. Go back and check the size, or leave it empty and let the camera measure it.".into(),
            ),
        },
        FailureKind::Internal => (
            Icon::Warning,
            "Something went wrong",
            "Go back and start again. If this keeps happening, select Save details for support and send the file to Odyssey support.".into(),
        ),
    };
    message(Tone::Bad, icon, title, &detail)
}

/// "top and left", "all four edges": which sides of the picture a display cuts off.
pub(crate) fn sides_words(sides: SideSet) -> String {
    if sides.count() == 4 {
        return "edges on all four sides".into();
    }
    let names: Vec<&str> = [
        (sides.top, "top"),
        (sides.right, "right"),
        (sides.bottom, "bottom"),
        (sides.left, "left"),
    ]
    .into_iter()
    .filter_map(|(on, name)| on.then_some(name))
    .collect();
    match names.as_slice() {
        [] => "edges".into(),
        [one] => format!("{one} edge"),
        [first, last] => format!("{first} and {last} edges"),
        [init @ .., last] => format!("{} and {last} edges", init.join(", ")),
    }
}

/// The label of the button on the problem screen that leads on from `kind`.
pub(crate) fn retry_label(kind: FailureKind) -> &'static str {
    match kind {
        FailureKind::SizeInvalid | FailureKind::SizeShape => "Change the size",
        FailureKind::CameraOpen
        | FailureKind::CameraLost
        | FailureKind::ScreenDots
        | FailureKind::ScreenDepth
        | FailureKind::ScreenGeometry
        | FailureKind::Markers
        | FailureKind::EdgesCropped(_)
        | FailureKind::SpotsTooClose
        | FailureKind::SpotsUncertain
        | FailureKind::Internal => "Try again",
        FailureKind::SpotsDisagree => "Start again",
    }
}

/// Where to turn off overscan, for the Details section. Menu names change
/// between models and years, so the list says so.
pub(crate) const OVERSCAN_HELP: [(&str, &str); 5] = [
    (
        "Any TV",
        "In the picture settings, look for Picture Size, Aspect Ratio or Screen Fit. Choose 'Just Scan', 'Screen Fit', 'Full Pixel' or 'Unscaled', or turn 'Overscan' off. Game mode or PC mode often does this for you.",
    ),
    (
        "Samsung",
        "Select Picture > Picture Size Settings > Picture Size > Screen Fit, or switch to Game mode.",
    ),
    (
        "LG",
        "Select Picture > Aspect Ratio > Just Scan, or use the Game picture mode.",
    ),
    ("Sony", "Select Display Area > Full Pixel."),
    (
        "The computer",
        "In the graphics driver's settings (NVIDIA, AMD or Intel), turn scaling off and set overscan to 0%.",
    ),
];

/// The circle through markers 1, 2 and 3 in words: where its centre is from the screen's
/// top-left corner, and how big it is. A controller standing straight in front of a point
/// on it is at the weak spot of the tracker's first estimate.
pub(crate) fn circle_text(circle: &Circle) -> String {
    format!(
        "centre {:.0} cm right and {:.0} cm down from the top-left corner, radius {:.0} cm",
        circle.center.x * 100.0,
        circle.center.y * 100.0,
        circle.radius * 100.0
    )
}

/// Where the tracker markers can go and what to avoid, for the markers step. Each item is
/// what the wizard's marker search enforces or what the tracker was run to need. See
/// `crates/odyssey-autocalib/MARKERS.md` and `crates/odyssey-hub-server/tests/marker_order.rs`
/// for where each comes from.
pub(crate) const MARKER_RULES: [(&str, &str); 6] = [
    (
        "Where they can go",
        "Markers can be placed on the screen, along its edge, or behind a projector screen. Odyssey finds them anywhere on or just around the screen.",
    ),
    (
        "All six, all at once",
        "All six markers must be on and in the camera's view at the same time. If this is the only calibrated screen, tracking can also start with one marker missing, but only if nothing else bright is in view.",
    ),
    (
        "Nothing else bright",
        "There must be exactly six bright spots on or just around the screen. A lamp, window or reflection there counts as a seventh, and Odyssey can't tell it from a marker. Cover it, or lower Marker brightness until only the six markers show. Lights far from the screen are ignored.",
    ),
    (
        "A straight row of three",
        "Put 3 markers in a nearly straight row, with one clearly between the other two. Keep the other markers away from that line. Put at least one more marker below the left end of the row.",
    ),
    (
        "Not too close together",
        "Markers so close together that the camera sees one spot are counted as one marker. Keep the first three markers (the two ends of the row and the one below it) well spread out. If they form a small or nearly flat triangle, tracking may not start reliably.",
    ),
    (
        "Where the controller stands",
        "The tracker makes its first estimate from markers 1, 2 and 3. That estimate is ambiguous when the controller is straight in front of a point on the circle through those three markers, that is, anywhere on the cylinder that runs out from the screen along that circle. This is a weak spot, not a limit: the tracker checks the estimate against all six markers, so it usually still locks on. The review step shows the circle's centre and radius.",
    ),
];

/// Text and bar position for a running measurement.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Progress {
    pub text: String,
    /// `0.0..=1.0`.
    pub fraction: f32,
}

/// `what` names what is being measured, e.g. "the screen" or "the markers".
pub(crate) fn progress(step: Step, what: &str) -> Progress {
    match step {
        Step::Capturing { frame, total } => Progress {
            text: format!("Measuring {what}… {} of {}", (frame + 1).min(total), total),
            // Capturing fills most of the bar; solving and done take the rest.
            fraction: 0.85 * frame as f32 / total.max(1) as f32,
        },
        Step::Solving => Progress {
            text: format!("Analyzing {what}…"),
            fraction: 0.9,
        },
        Step::Done => Progress {
            text: "Done".into(),
            fraction: 1.0,
        },
    }
}

#[cfg(test)]
mod tests {
    use odyssey_autocalib::phone;

    use super::*;

    const ALL_HINTS: [Hint; 11] = [
        Hint::Ready,
        Hint::ScreenNotFound,
        Hint::ScreenPartlyVisible,
        Hint::TooDark,
        Hint::TooBright,
        Hint::TooClose,
        Hint::TooFar,
        Hint::DepthPoor,
        Hint::CameraTiltedTooMuch,
        Hint::ScreenTooOblique,
        Hint::EdgesCropped,
    ];

    #[test]
    fn only_ready_is_good() {
        for hint in ALL_HINTS {
            let m = screen_hint(hint);
            assert_eq!(m.tone == Tone::Good, hint == Hint::Ready, "{hint:?}");
        }
    }

    #[test]
    fn only_ready_markers_are_good() {
        let all = [
            MarkerHint::Ready,
            MarkerHint::NoMarkers,
            MarkerHint::TooFewMarkers { found: 4 },
            MarkerHint::WrongCount { near_screen: 7 },
            MarkerHint::NoRow,
        ];
        for hint in all {
            let m = marker_hint(hint);
            assert_eq!(m.tone == Tone::Good, hint == MarkerHint::Ready, "{hint:?}");
        }
    }

    #[test]
    fn failures_are_bad() {
        let all = [
            FailureKind::CameraOpen,
            FailureKind::CameraLost,
            FailureKind::ScreenDots,
            FailureKind::ScreenDepth,
            FailureKind::ScreenGeometry,
            FailureKind::Markers,
            FailureKind::Internal,
        ];
        let some_sides = SideSet {
            top: true,
            ..SideSet::default()
        };
        let all: Vec<FailureKind> = all
            .into_iter()
            .chain([
                FailureKind::EdgesCropped(some_sides),
                FailureKind::SpotsTooClose,
                FailureKind::SpotsUncertain,
                FailureKind::SpotsDisagree,
                FailureKind::SizeInvalid,
                FailureKind::SizeShape,
            ])
            .collect();
        for kind in all.iter().copied() {
            let m = failure_message(kind, Some(SizeOrigin::Entered));
            assert_eq!(m.tone, Tone::Bad);
        }
    }

    #[test]
    fn says_how_flat_the_screen_is() {
        assert_eq!(flatness_text(0.0012), "Your screen is flat within 2 mm.");
        assert!(flatness_text(0.0158).contains("(up to 16 mm)"));
    }

    #[test]
    fn says_how_the_screen_leans() {
        let text = |x: f64, z: f64| {
            let markers = [nalgebra::Point3::origin(); 6];
            let down = Vector3::new(x, 1.0, z);
            lean_text(&phone::calibration([1.6, 0.9], &markers, None, Some(&down)))
        };
        assert_eq!(text(0.005, -0.005), "less than 1°");
        // The top is nearer to the viewer, so down points out of the back of the screen's plane.
        assert_eq!(text(0.0, -0.105), "6° forward");
        assert_eq!(text(-0.035, 0.052), "3° back, 2° to the left");
        assert_eq!(text(0.035, 0.0), "2° to the right");
    }

    #[test]
    fn progress_is_monotonic_and_ends_full() {
        let steps = [
            Step::Capturing { frame: 0, total: 5 },
            Step::Capturing { frame: 4, total: 5 },
            Step::Solving,
            Step::Done,
        ];
        let fractions: Vec<_> = steps
            .iter()
            .map(|&s| progress(s, "the screen").fraction)
            .collect();
        assert!(fractions.windows(2).all(|w| w[0] <= w[1]), "{fractions:?}");
        assert_eq!(fractions.last(), Some(&1.0));
    }
}
