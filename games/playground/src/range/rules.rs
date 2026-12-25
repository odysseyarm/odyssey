//! Rules of the ranges: the controls, the scoring paper and the steel targets that stand up.
//! Lengths are in meters.

use bevy::math::Vec2;
use bevy::prelude::Resource;

use crate::hub::Uuid;

pub(crate) const YARD: f32 = 0.9144;
pub(crate) const INCH: f32 = 0.0254;
/// A target is never nearer to the eye than this.
const NEAREST: f32 = 1.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Place {
    Indoor,
    Outdoor,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Targets {
    Paper,
    Steel,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Command {
    Place(Place),
    Night(bool),
    Targets(Targets),
    Yards(u8),
    MatchDistance,
    TrueSize,
    Crosshairs,
    ZeroTarget,
    Clear,
    Controls,
    Zero(Uuid),
    ResetZero(Uuid),
}

/// The state of the controls.
#[derive(Resource, Debug, Clone, PartialEq)]
pub(crate) struct Range {
    pub(crate) place: Place,
    pub(crate) night: bool,
    pub(crate) targets: Targets,
    pub(crate) yards: u8,
    /// The player's distance from the screen when they turned on matching.
    pub(crate) matched_from: Option<f32>,
    /// Draws everything at its real size, seen from where the player is.
    pub(crate) true_size: bool,
    pub(crate) zero_target: bool,
    pub(crate) controls: bool,
}

impl Default for Range {
    fn default() -> Self {
        Self {
            place: Place::Outdoor,
            night: false,
            targets: Targets::Paper,
            yards: 7,
            matched_from: None,
            true_size: true,
            zero_target: false,
            controls: true,
        }
    }
}

impl Range {
    pub(crate) const YARDS: [u8; 3] = [3, 7, 15];

    /// Distance from the eye of the scene to the paper. `standing` is the player's distance from
    /// the screen.
    ///
    /// The picture of a target shrinks with its distance, and shrinks again to the player with
    /// theirs. Matching keeps the product of the two constant. True size does that by itself.
    pub(crate) fn paper_distance(&self, standing: Option<f32>) -> f32 {
        let meters = f32::from(self.yards) * YARD;
        match self.matched_from.zip(standing) {
            Some((then, now)) if !self.true_size && now > 0.0 => (meters * then / now).max(NEAREST),
            _ => meters,
        }
    }
}

/// The scoring paper, 24 by 45 inches.
pub(crate) const PAPER: Vec2 = Vec2::new(24.0 * INCH, 45.0 * INCH);
/// Center of the rings, above the center of the paper.
pub(crate) const RINGS_AT: Vec2 = Vec2::new(0.0, 1.0 * INCH);
/// Half the width and height of each ring in inches, and what it scores. The first is the X.
pub(crate) const RINGS: [(Vec2, u32); 5] = [
    (Vec2::new(1.0, 1.5), 10),
    (Vec2::new(2.0, 3.0), 10),
    (Vec2::new(4.0, 6.0), 9),
    (Vec2::new(6.0, 9.0), 8),
    (Vec2::new(8.0, 12.0), 7),
];

/// Distance from the outline of a ring in inches, negative inside. A ring is two half circles
/// joined by straight sides.
pub(crate) fn from_ring(at: Vec2, half: Vec2) -> f32 {
    let straight = half.y - half.x;
    Vec2::new(at.x, at.y - at.y.clamp(-straight, straight)).length() - half.x
}

/// Distance from the outline of the printed figure in inches, negative inside. `at` is from the
/// center of the rings.
pub(crate) fn from_figure(at: Vec2) -> f32 {
    let rounded = |center: Vec2, half: Vec2, radius: f32| {
        let out = (at - center).abs() - half + radius;
        out.max(Vec2::ZERO).length() + out.max_element().min(0.0) - radius
    };
    let blend = |a: f32, b: f32, soft: f32| {
        let mix = (0.5 + 0.5 * (b - a) / soft).clamp(0.0, 1.0);
        b + (a - b) * mix - soft * mix * (1.0 - mix)
    };
    let head = rounded(Vec2::new(0.0, 16.6), Vec2::new(3.3, 4.4), 3.2);
    let neck = rounded(Vec2::new(0.0, 12.0), Vec2::new(2.5, 4.0), 1.0);
    let chest = rounded(Vec2::new(0.0, -4.5), Vec2::new(10.6, 14.5), 5.0);
    blend(blend(head, neck, 1.2), chest, 3.0)
}

/// The part of the paper a shot hit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Mark {
    X,
    Ring(u32),
    Figure,
    Paper,
}

/// `at` is from the center of the paper.
pub(crate) fn mark(at: Vec2) -> Mark {
    let at = (at - RINGS_AT) / INCH;
    match RINGS
        .iter()
        .position(|(half, _)| from_ring(at, *half) <= 0.0)
    {
        Some(0) => Mark::X,
        Some(ring) => Mark::Ring(RINGS[ring].1),
        None if from_figure(at) <= 0.0 => Mark::Figure,
        None => Mark::Paper,
    }
}

/// The widest distance between two hits, in inches. Needs at least two.
pub(crate) fn group(hits: &[Vec2]) -> Option<f32> {
    let pairs = hits
        .iter()
        .enumerate()
        .flat_map(|(i, a)| hits[i + 1..].iter().map(move |b| a.distance(*b)));
    Some(pairs.max_by(f32::total_cmp)? / INCH)
}

/// Seconds between chances for a steel target to stand up, and the chance in percent.
const STEEL_EVERY: f32 = 0.5;
const STEEL_CHANCE: u32 = 45;
const FRIENDLY_CHANCE: u32 = 20;
const MOST_STANDING: usize = 4;
/// Seconds before the first one stands up.
const STEEL_DELAY: f32 = 1.0;

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Steel {
    Down,
    Enemy,
    /// Not to be shot. It lies down by itself at a time on the clock.
    Friendly(f32),
}

/// The steel targets of a range, which stand up at random.
#[derive(Resource, Debug)]
pub(crate) struct SteelRange {
    pub(crate) stands: Vec<Steel>,
    clock: f32,
    next_at: f32,
    random: u32,
}

impl SteelRange {
    pub(crate) fn new(seed: u32, stands: usize) -> Self {
        Self {
            stands: vec![Steel::Down; stands],
            clock: 0.0,
            next_at: STEEL_DELAY,
            random: seed | 1,
        }
    }

    pub(crate) fn advance(&mut self, seconds: f32) {
        self.clock += seconds;
        for stand in &mut self.stands {
            if matches!(stand, Steel::Friendly(until) if *until <= self.clock) {
                *stand = Steel::Down;
            }
        }
        while self.next_at <= self.clock {
            self.next_at += STEEL_EVERY;
            let down: Vec<usize> = (0..self.stands.len())
                .filter(|stand| self.stands[*stand] == Steel::Down)
                .collect();
            let standing = self.stands.len() - down.len();
            if down.is_empty() || standing >= MOST_STANDING || self.roll(100) >= STEEL_CHANCE {
                continue;
            }
            let stand = down[self.roll(down.len() as u32) as usize];
            self.stands[stand] = if self.roll(100) < FRIENDLY_CHANCE {
                Steel::Friendly(self.clock + 2.0 + self.roll(3000) as f32 / 1000.0)
            } else {
                Steel::Enemy
            };
        }
    }

    /// Knocks a target down and returns what it was.
    pub(crate) fn hit(&mut self, stand: usize) -> Steel {
        self.stands
            .get_mut(stand)
            .map_or(Steel::Down, |stand| std::mem::replace(stand, Steel::Down))
    }

    fn roll(&mut self, sides: u32) -> u32 {
        self.random ^= self.random << 13;
        self.random ^= self.random >> 17;
        self.random ^= self.random << 5;
        self.random % sides
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shots_score_the_smallest_ring_around_them() {
        for (x, y, want) in [
            (0.0, 0.0, Mark::X),
            (0.0, 1.4, Mark::X),
            (1.5, 0.0, Mark::Ring(10)),
            (0.0, -5.9, Mark::Ring(9)),
            (5.9, 0.0, Mark::Ring(8)),
            (7.9, 0.0, Mark::Ring(7)),
            (9.5, 0.0, Mark::Figure),
            (7.9, 11.9, Mark::Paper),
            (0.0, 16.0, Mark::Figure),
            (11.5, 18.0, Mark::Paper),
        ] {
            let at = RINGS_AT + Vec2::new(x, y) * INCH;
            assert_eq!(mark(at), want, "({x}, {y}) in");
        }
    }

    #[test]
    fn a_group_is_as_wide_as_its_two_farthest_hits() {
        assert_eq!(group(&[Vec2::ZERO]), None);
        let hits = [Vec2::ZERO, Vec2::new(0.0254, 0.0), Vec2::new(-0.0508, 0.0)];
        assert!((group(&hits).unwrap() - 3.0).abs() < 1e-4);
    }

    #[test]
    fn matching_keeps_the_apparent_size_only_without_true_size() {
        let mut range = Range {
            true_size: false,
            matched_from: Some(2.0),
            ..Range::default()
        };
        let meters = 7.0 * YARD;
        for (standing, want) in [
            (Some(2.0), meters),
            (Some(4.0), meters / 2.0),
            (Some(100.0), NEAREST),
            (None, meters),
        ] {
            let distance = range.paper_distance(standing);
            assert!((distance - want).abs() < 1e-4, "{standing:?}: {distance}");
        }
        range.true_size = true;
        assert!((range.paper_distance(Some(4.0)) - meters).abs() < 1e-4);
    }

    #[test]
    fn steel_stands_up_within_its_limits_and_friendlies_leave() {
        let mut range = SteelRange::new(7, 8);
        let (mut enemies, mut friendlies) = (0, 0);
        for frame in 0..60 * 120 {
            range.advance(1.0 / 60.0);
            let standing = |steel: &&Steel| **steel != Steel::Down;
            assert!(range.stands.iter().filter(standing).count() <= MOST_STANDING);
            for stand in &range.stands {
                if let Steel::Friendly(until) = stand {
                    assert!((range.clock..=range.clock + 5.0).contains(until));
                }
            }
            if frame % 60 == 0 {
                for stand in 0..range.stands.len() {
                    match range.hit(stand) {
                        Steel::Enemy => enemies += 1,
                        Steel::Friendly(_) => friendlies += 1,
                        Steel::Down => {}
                    }
                }
            }
        }
        assert!(enemies > 2 * friendlies && friendlies > 0);
        assert_eq!(range.hit(99), Steel::Down);
    }
}
