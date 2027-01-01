//! Guides someone with a live camera to a good photo.

use image::RgbImage;
use nalgebra::{Point2, Vector2};
use odyssey_autocalib::pattern::Detection;
use odyssey_autocalib::phone::{self, Photo};
use serde::Serialize;

use crate::{MARKERS, Place, Screen};

/// Good angles for a photo from the side, in degrees, and the one to aim for.
const SIDE_DEG: std::ops::RangeInclusive<f64> = 22.0..=50.0;
const BEST_SIDE_DEG: f64 = 35.0;
/// How far to the side a photo from the middle may be.
const MIDDLE_DEG: f64 = 9.0;
/// Room for the markers around the picture, in meters.
const AROUND_M: f64 = 0.07;
/// How long the screen should at least be in the picture, as a share of the picture's longer
/// side.
const MIN_LENGTH: f64 = 0.5;
/// How far the screen may move between two looks, as a share of the picture's longer side. More
/// blurs the photo.
const STEADY: f64 = 0.008;

/// What a live camera shows.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct Look {
    /// What to do, in words.
    pub hint: String,
    /// Whether the phone has to be turned by a quarter, so that the screen lies along the
    /// picture's longer side. Goes by the picture, because a page doesn't turn with a phone whose
    /// rotation lock is on.
    pub turn: bool,
    /// Take the photo now, for this place.
    pub take: Option<Place>,
    /// The place the hint leads to.
    pub toward: Option<Place>,
    /// Whether only marker lights are missing. With the lights on they can be so faint that only
    /// the picture in full detail shows them.
    pub closer: bool,
    /// Width and height of the camera's picture in pixels.
    pub size: (u32, u32),
    /// The screen's corners from the top left, clockwise, in pixels.
    pub screen: Option<[[f64; 2]; 4]>,
    /// Lights that could be markers, in pixels.
    pub lights: Vec<[f64; 2]>,
}

/// Follows the camera from one look to the next.
#[derive(Debug, Default)]
pub(crate) struct Live {
    /// The screen's corners in the last picture, as shares of its longer side.
    last: Option<[Point2<f64>; 4]>,
    steady: bool,
}

impl Live {
    /// Looks at `image`. `again` says that it is the last one in more detail.
    pub(crate) fn look(
        &mut self,
        screen: &Screen,
        image: &RgbImage,
        again: bool,
        missing: impl Iterator<Item = Place>,
    ) -> Look {
        let size = image.dimensions();
        let is_wide = screen.pattern.aspect() >= 1.0;
        let sideways = if is_wide { "sideways" } else { "upright" };
        let Ok(photo) = phone::read_photo(&screen.pattern, image, screen.size_m[1]) else {
            self.last = None;
            let turn = (size.0 > size.1) != is_wide;
            return Look {
                hint: if turn {
                    format!("Hold the phone {sideways} and point it at the screen.")
                } else {
                    "Point the phone at the screen, with the whole screen in view.".into()
                },
                turn,
                take: None,
                toward: None,
                closer: false,
                size,
                screen: None,
                lights: Vec::new(),
            };
        };
        let corners = photo.screen.quad_px;
        let longer = f64::from(size.0.max(size.1));
        if !again {
            let corners = corners.map(|corner| corner / longer);
            let last = self.last.replace(corners);
            self.steady = last.is_some_and(|last| {
                let mut moves = last.iter().zip(&corners).map(|(a, b)| (a - b).norm());
                moves.all(|moved| moved <= STEADY)
            });
        }

        let angle = phone::viewing_angle(screen.size_m, &photo);
        let nearest = angle.and_then(|angle| {
            missing.min_by(|a, b| off(*a, angle).abs().total_cmp(&off(*b, angle).abs()))
        });
        let (length, lies_across) = longer_side(screen, &photo.screen);
        let turn = nearest.is_some() && lies_across != (size.0 > size.1);
        let in_view = angle.zip(nearest).map(|(angle, place)| {
            if turn {
                return Err(format!(
                    "Turn the phone {sideways}, so the screen fills more of the picture."
                ));
            }
            view_problem(screen, &photo, length, place, angle).map_or(Ok(place), Err)
        });
        let lights = lights_problem(photo.lights.len());
        let closer = matches!(in_view, Some(Ok(_))) && lights.is_some();
        let (hint, take) = match (angle, in_view) {
            (_, Some(in_view)) => match in_view.and_then(|place| lights.map_or(Ok(place), Err)) {
                Err(problem) => (problem, None),
                Ok(place) if self.steady => ("Taking the photo. Hold still.".into(), Some(place)),
                Ok(_) => ("Good. Hold still.".into(), None),
            },
            (Some(_), None) => ("All three photos are taken.".into(), None),
            (None, _) => (
                "Hold the phone upright and point it at the screen.".into(),
                None,
            ),
        };
        Look {
            hint,
            turn,
            take,
            toward: nearest,
            closer,
            size,
            screen: Some(corners.map(|c| [c.x, c.y])),
            lights: photo
                .lights
                .iter()
                .map(|l| [l.center.x, l.center.y])
                .collect(),
        }
    }
}

/// Which way to go to get to a [`Place`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Way {
    /// "left" or "right", for someone who faces the screen.
    pub to: &'static str,
    /// Whether it is only a small step.
    pub little: bool,
}

impl Place {
    /// Which way to go for a good picture from this place, from `angle` degrees to the side of
    /// the screen's middle. Positive is to the right. `None` if it is already good.
    pub fn way(self, angle: f64) -> Option<Way> {
        let there = match self {
            Self::Left => SIDE_DEG.contains(&-angle),
            Self::Middle => angle.abs() <= MIDDLE_DEG,
            Self::Right => SIDE_DEG.contains(&angle),
        };
        let off = off(self, angle);
        (!there).then(|| Way {
            to: if off > 0.0 { "left" } else { "right" },
            little: off.abs() <= 15.0,
        })
    }
}

/// How far `angle` is from the best one for `place`, in degrees. Positive is too far right.
fn off(place: Place, angle: f64) -> f64 {
    angle
        - match place {
            Place::Left => -BEST_SIDE_DEG,
            Place::Middle => 0.0,
            Place::Right => BEST_SIDE_DEG,
        }
}

/// What is wrong with the view of the screen for the photo from `place`, seen from `angle`.
/// `length` is how long the screen is in the picture, see [`longer_side`].
fn view_problem(
    screen: &Screen,
    photo: &Photo,
    length: f64,
    place: Place,
    angle: f64,
) -> Option<String> {
    if let Some(Way { to, little }) = place.way(angle) {
        let how = if little { "Step a little" } else { "Step" };
        return Some(format!("{how} to the {to}, and keep the screen in view."));
    }
    if !fits(screen, &photo.screen, photo.size_px) {
        return Some("Step back until the screen and all six markers fit.".into());
    }
    let longer = f64::from(photo.size_px.0.max(photo.size_px.1));
    (length < MIN_LENGTH * longer)
        .then(|| "Step closer, so the screen fills more of the picture.".into())
}

/// What to do about too few `lights`.
fn lights_problem(lights: usize) -> Option<String> {
    match lights {
        0 => Some("Turn on the markers. None of them is visible.".into()),
        1 => Some(
            "Only 1 marker light is visible. Turn on all six, and make sure nothing hides them."
                .into(),
        ),
        lights if lights < MARKERS => Some(format!(
            "Only {lights} marker lights are visible. Turn on all six, and make sure nothing hides them."
        )),
        _ => None,
    }
}

/// Whether the screen and the markers around it are in the picture.
fn fits(screen: &Screen, found: &Detection, size: (u32, u32)) -> bool {
    let [across, down] = screen.size_m.map(|side| AROUND_M / side);
    [
        (-across, -down),
        (1.0 + across, -down),
        (1.0 + across, 1.0 + down),
        (-across, 1.0 + down),
    ]
    .into_iter()
    .all(|(u, v)| {
        let p = found.homography * nalgebra::Vector3::new(u, v, 1.0);
        let (x, y) = (p.x / p.z, p.y / p.z);
        p.z > 0.0 && (0.0..f64::from(size.0)).contains(&x) && (0.0..f64::from(size.1)).contains(&y)
    })
}

/// How long the screen's longer side would be in the picture without the view from the side,
/// which shortens it, in pixels. Also whether it runs across the picture.
fn longer_side(screen: &Screen, found: &Detection) -> (f64, bool) {
    let [top_left, top_right, bottom_right, bottom_left] = found.quad_px;
    let across = [top_right - top_left, bottom_right - bottom_left];
    let down = [bottom_left - top_left, bottom_right - top_right];
    let longest = |sides: [Vector2<f64>; 2]| sides[0].norm().max(sides[1].norm());
    let aspect = screen.pattern.aspect();
    let width = longest(across).max(longest(down) * aspect);
    let wide = aspect >= 1.0;
    let side = if wide { across[0] } else { down[0] };
    let length = if wide { width } else { width / aspect };
    (length, side.x.abs() > side.y.abs())
}

#[cfg(test)]
mod tests {
    use image::imageops::rotate90;

    use super::*;
    use crate::capture::Capture;
    use crate::capture::tests::{image, moved_image, screen, upright};

    #[test]
    fn leads_from_one_photo_to_the_next() {
        let mut capture = Capture::new(screen());
        // Standing in front, that photo comes first. A first look can't tell that it is steady.
        let look = capture.look(&image(-4.0), false);
        assert_eq!((look.take, look.toward), (None, Some(Place::Middle)));
        assert!(look.hint.contains("Hold still"), "{}", look.hint);
        assert_eq!(look.lights.len(), 6);
        // It moved.
        let look = capture.look(&image(5.0), false);
        assert_eq!(look.take, None);
        let look = capture.look(&image(5.0), false);
        assert_eq!(look.take, Some(Place::Middle));
        assert!(
            capture
                .add_image(Place::Middle, image(5.0).into(), &[], None)
                .0
                .problem
                .is_none()
        );

        // The nearer side is next.
        let look = capture.look(&image(8.0), false);
        assert_eq!((look.take, look.toward), (None, Some(Place::Right)));
        assert!(look.hint.starts_with("Step to the right"), "{}", look.hint);
        let look = capture.look(&image(18.0), false);
        assert!(look.hint.starts_with("Step to the right"), "{}", look.hint);
        capture.look(&image(30.0), false);
        assert_eq!(capture.look(&image(30.0), false).take, Some(Place::Right));
        capture.add_image(Place::Right, image(30.0).into(), &[], None);

        let look = capture.look(&image(30.0), false);
        assert_eq!((look.take, look.toward), (None, Some(Place::Left)));
        assert!(look.hint.starts_with("Step to the left"), "{}", look.hint);
        capture.look(&image(-32.0), false);
        assert_eq!(capture.look(&image(-32.0), false).take, Some(Place::Left));
        assert!(
            capture
                .add_image(Place::Left, image(-32.0).into(), &[], None)
                .1
                .is_some()
        );
        assert_eq!(capture.look(&image(0.0), false).toward, None);

        capture.forget(Place::Left);
        assert_eq!(capture.progress().result, None);
        assert_eq!(capture.look(&image(-32.0), false).toward, Some(Place::Left));
    }

    #[test]
    fn a_closer_look_shows_lights_that_are_too_small() {
        let whole = image(0.0);
        let (width, height) = whole.dimensions();
        let small = image::imageops::thumbnail(&whole, width / 4, height / 4);
        let mut capture = Capture::new(screen());
        for steady in [false, true] {
            let look = capture.look(&small, false);
            assert!(look.closer && look.take.is_none(), "{}", look.hint);
            assert!(look.hint.contains("marker"), "{}", look.hint);
            // The same picture again doesn't mean that the phone is held still.
            let look = capture.look(&whole, true);
            assert_eq!(look.take, steady.then_some(Place::Middle));
            assert!(!look.closer);
        }

        // Nothing is gained by it while the phone is in the wrong place.
        capture.look(&small, false);
        capture.add_image(Place::Middle, whole.into(), &[], None);
        assert!(!capture.look(&small, false).closer);
    }

    #[test]
    fn says_what_is_in_the_way_of_a_photo() {
        let mut capture = Capture::new(screen());
        let mut hint = |image: &RgbImage| {
            let look = capture.look(image, false);
            assert_eq!(look.take, None);
            look.hint
        };
        assert!(hint(&RgbImage::new(640, 480)).starts_with("Point the phone at the screen"));
        // The screen is off to the side, with the markers on one end cut off.
        for (picture, advice) in [
            (moved_image(0.0, [0.0, 0.0], 1.9), "Step back"),
            (moved_image(0.0, [0.0, 0.0], 0.5), "Step closer"),
            (rotate90(&moved_image(0.0, [0.0, 0.0], 0.8)), "Step closer"),
            (upright(0.65), "Turn the phone sideways"),
        ] {
            let hint = hint(&picture);
            assert!(hint.starts_with(advice), "{hint}");
        }
    }

    #[test]
    fn asks_to_turn_the_phone_by_what_the_picture_shows() {
        let look = |image: &RgbImage| {
            let look = Capture::new(screen()).look(image, false);
            (look.turn, look.hint)
        };
        let (turn, hint) = look(&RgbImage::new(480, 640));
        assert!(
            turn && hint.starts_with("Hold the phone sideways"),
            "{hint}"
        );
        assert!(!look(&RgbImage::new(640, 480)).0);

        // The phone is held upright, also where the page is already sideways.
        let upright = upright(0.65);
        for image in [&upright, &rotate90(&upright)] {
            let (turn, hint) = look(image);
            assert!(turn && hint.starts_with("Turn the phone"), "{hint}");
        }
        // It is held sideways, also where its rotation lock keeps the page upright.
        let sideways = image(0.0);
        for image in [&sideways, &rotate90(&sideways)] {
            let (turn, hint) = look(image);
            assert!(!turn && hint.contains("Hold still"), "{hint}");
        }
    }
}
