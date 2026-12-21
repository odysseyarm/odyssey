//! Decides when a tracker has been held on one aim long enough to take a sample: all six markers
//! in view, a tilt on the asked side, a step back for far aims, and little drift for the whole hold.

use std::time::{Duration, Instant};

use nalgebra::Point2;
use odyssey_autocalib::manual::Sample;

use super::Aim;

pub(super) const MAX_GAP: Duration = Duration::from_millis(150);
const HOLD_TIME: Duration = Duration::from_millis(850);
/// How far a marker may stray from the hold's running average, in rays (about radians). A
/// hand holding a tracker moves about this much, so a tighter limit keeps restarting the ring.
const MAX_DRIFT_RAD: f64 = 0.015;
/// Frames in a row that may stray before the hold restarts. A stray frame is skipped, not counted.
const MAX_STRAY_FRAMES: u32 = 2;
/// A level aim accepts this much tilt either way.
const LEVEL_TOLERANCE_DEG: f64 = 20.0;
/// A tilted aim accepts tilt toward the asked side between these. The fit needs about 11.5° of
/// roll each way, and it reads rolls to 45°, so both ends keep a margin from the solver's.
const TILTED_MIN_DEG: f64 = 13.0;
const TILTED_MAX_DEG: f64 = 40.0;

type Rays = [Point2<f64>; 6];

struct Steady {
    start: Instant,
    last: Instant,
    mean: Rays,
    count: u32,
    stray: u32,
}

impl Steady {
    fn include(&mut self, mut rays: Rays, now: Instant) -> bool {
        if now.duration_since(self.last) > MAX_GAP {
            return false;
        }
        for (i, mean) in self.mean.iter().enumerate() {
            let Some(offset) = rays[i..]
                .iter()
                .position(|p| (p - mean).norm_squared() <= MAX_DRIFT_RAD * MAX_DRIFT_RAD)
            else {
                self.stray += 1;
                self.last = now;
                return self.stray <= MAX_STRAY_FRAMES;
            };
            rays.swap(i, i + offset);
        }
        self.stray = 0;
        self.last = now;
        self.count += 1;
        for (mean, ray) in self.mean.iter_mut().zip(rays) {
            *mean += (ray - *mean) / f64::from(self.count);
        }
        true
    }
}

/// What to tell the player when `tilt` (degrees, right positive) is not the `asked` tilt, or
/// `None` when it is close enough for the fit.
fn tilt_status(asked: i8, tilt: f64) -> Option<&'static str> {
    match asked.signum() {
        0 => (tilt.abs() > LEVEL_TOLERANCE_DEG).then_some("Keep the tracker level"),
        side => {
            let toward = tilt * f64::from(side);
            if toward > TILTED_MAX_DEG {
                Some("Tilt a little less")
            } else if toward < TILTED_MIN_DEG {
                Some(if side < 0 {
                    "Tilt the tracker left"
                } else {
                    "Tilt the tracker right"
                })
            } else {
                None
            }
        }
    }
}

#[derive(Default)]
pub(super) struct Hold {
    steady: Option<Steady>,
    near: Option<f64>,
}

pub(super) struct Update {
    pub(super) status: &'static str,
    pub(super) progress: f32,
    pub(super) sample: Option<Sample>,
}

impl Hold {
    fn reset(&mut self, status: &'static str) -> Update {
        self.steady = None;
        Update {
            status,
            progress: 0.0,
            sample: None,
        }
    }

    pub(super) fn observe(
        &mut self,
        step: &Aim,
        layout: &Rays,
        frame: Option<[[f64; 2]; 6]>,
        now: Instant,
    ) -> Update {
        let Some(frame) = frame else {
            return self.reset("Keep all six markers in view");
        };
        let mut sample = Sample {
            target: Point2::from(step.target),
            markers: frame.map(Point2::from),
        };
        if let Some(steady) = &mut self.steady
            && steady.include(sample.markers, now)
        {
            let elapsed = now.duration_since(steady.start);
            if elapsed < HOLD_TIME {
                return Update {
                    status: "Hold steady",
                    progress: elapsed.as_secs_f32() / HOLD_TIME.as_secs_f32(),
                    sample: None,
                };
            }
            sample.markers = steady.mean;
            self.steady = None;
            if self.near.is_none() {
                self.near = sample.pose_hint(layout).map(|(_, depth)| depth);
            }
            return Update {
                status: "Got it!",
                progress: 1.0,
                sample: Some(sample),
            };
        }
        let Some((tilt, depth)) = sample.pose_hint(layout) else {
            return self.reset("Check the markers and tilt");
        };
        if let Some(status) = tilt_status(step.tilt, tilt) {
            return self.reset(status);
        }
        if step.distance == "Far"
            && self
                .near
                .is_some_and(|near| depth < near * odyssey_autocalib::manual::MIN_DEPTH_RATIO)
        {
            return self.reset("Step farther back");
        }
        self.steady = Some(Steady {
            start: now,
            last: now,
            mean: sample.markers,
            count: 1,
            stray: 0,
        });
        Update {
            status: "Hold steady",
            progress: 0.0,
            sample: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use odyssey_autocalib::manual::TICKS;

    use super::*;
    use crate::views::calibrate::manual::aim;

    #[test]
    fn reordered_rays_count_once_and_far_requires_a_step_back() {
        let mut hold = Hold::default();
        let layout = TICKS.map(Point2::from);
        let start = Instant::now();
        let mut frame = TICKS;
        let mut accepted = Vec::new();
        for n in 0..=30 {
            frame.rotate_left(1);
            let rays = if n < 20 {
                frame
            } else {
                frame.map(|[x, y]| [x * 0.75, y * 0.75])
            };
            let update = hold.observe(
                &aim(true, accepted.len()),
                &layout,
                Some(rays),
                start + Duration::from_millis(n * 100),
            );
            if let Some(sample) = update.sample {
                accepted.push((n, sample));
            }
        }
        assert_eq!(
            accepted.iter().map(|(n, _)| *n).collect::<Vec<_>>(),
            [9, 29]
        );
        assert_eq!(accepted[0].1.markers[0], layout[1]);
    }

    /// The six marker guides as the tracker sees them with the camera rolled by `degrees`.
    fn rolled(degrees: f64) -> [[f64; 2]; 6] {
        let (sin, cos) = degrees.to_radians().sin_cos();
        let center = [0.5, 0.5];
        TICKS.map(|[x, y]| {
            let (dx, dy) = (x - center[0], y - center[1]);
            [
                center[0] + dx * cos - dy * sin,
                center[1] + dx * sin + dy * cos,
            ]
        })
    }

    #[test]
    fn tilt_is_accepted_over_a_wide_range_on_the_asked_side_and_guides_otherwise() {
        let layout = TICKS.map(Point2::from);
        let now = Instant::now();
        // Rolling the rays by +x degrees reads as a tilt of -x degrees, to the left.
        for (sight_only, index, roll, status) in [
            (true, 0, 18.0, "Hold steady"),
            (true, 0, -18.0, "Hold steady"),
            (true, 0, 25.0, "Keep the tracker level"),
            (false, 0, 14.0, "Hold steady"),
            (false, 0, 38.0, "Hold steady"),
            (false, 0, 5.0, "Tilt the tracker left"),
            (false, 0, -20.0, "Tilt the tracker left"),
            (false, 0, 42.0, "Tilt a little less"),
            (false, 1, -14.0, "Hold steady"),
            (false, 1, 20.0, "Tilt the tracker right"),
        ] {
            let update =
                Hold::default().observe(&aim(sight_only, index), &layout, Some(rolled(roll)), now);
            assert_eq!(update.status, status, "{sight_only} {index} rolled {roll}");
        }
    }

    #[test]
    fn hand_wobble_around_one_aim_still_completes_the_hold() {
        let mut hold = Hold::default();
        let layout = TICKS.map(Point2::from);
        let start = Instant::now();
        let mut sampled = None;
        // The tracker swings 0.01 either way, which a fixed first-frame anchor would reject.
        for n in 0..12 {
            let swing = [0.0, 0.01, 0.0, -0.01][n % 4];
            let update = hold.observe(
                &aim(true, 0),
                &layout,
                Some(TICKS.map(|[x, y]| [x + swing, y])),
                start + Duration::from_millis(n as u64 * 100),
            );
            sampled = sampled.or(update.sample);
        }
        let sample = sampled.expect("the wobble stays inside the drift limit");
        for (got, want) in sample.markers.iter().zip(TICKS) {
            assert!((got.x - want[0]).abs() < 0.004 && (got.y - want[1]).abs() < 1e-9);
        }
    }

    #[test]
    fn loss_drift_wrong_tilt_and_frame_gaps_restart_the_hold() {
        let mut hold = Hold::default();
        let layout = TICKS.map(Point2::from);
        let start = Instant::now();
        let mut observe = |ms, frame| {
            hold.observe(
                &aim(true, 0),
                &layout,
                frame,
                start + Duration::from_millis(ms),
            )
        };
        observe(0, Some(TICKS));
        assert!(observe(100, Some(TICKS)).progress > 0.0);
        assert_eq!(observe(200, None).progress, 0.0);
        assert_eq!(observe(300, Some(TICKS)).progress, 0.0);
        let off = Some(TICKS.map(|[x, y]| [x + 0.03, y]));
        // One or two stray frames are skipped. A third in a row restarts the hold.
        assert!(observe(400, off).progress > 0.0);
        assert!(observe(500, off).progress > 0.0);
        assert_eq!(observe(600, off).progress, 0.0);
        assert_eq!(observe(1400, Some(TICKS)).progress, 0.0);
        let mut hold = Hold::default();
        for n in 15..30 {
            let update = hold.observe(
                &aim(false, 0),
                &layout,
                Some(TICKS),
                start + Duration::from_millis(n * 100),
            );
            assert!(update.sample.is_none());
        }
    }
}
