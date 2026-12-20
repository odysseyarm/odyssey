//! Decides when a tracker has been held on one aim long enough to take a sample: all six markers
//! in view, the asked tilt, a step back for far aims, and little drift for the whole hold.

use std::time::{Duration, Instant};

use nalgebra::Point2;
use odyssey_autocalib::manual::Sample;

use super::Aim;

pub(super) const MAX_GAP: Duration = Duration::from_millis(150);
const HOLD_TIME: Duration = Duration::from_millis(850);
const MAX_DRIFT_RAD: f64 = 0.005;
const TILT_TOLERANCE_DEG: f64 = 12.0;

type Rays = [Point2<f64>; 6];

struct Steady {
    start: Instant,
    last: Instant,
    anchor: Rays,
    mean: Rays,
    count: u32,
}

impl Steady {
    fn include(&mut self, mut rays: Rays, now: Instant) -> bool {
        if now.duration_since(self.last) > MAX_GAP {
            return false;
        }
        for (i, anchor) in self.anchor.iter().enumerate() {
            let Some(offset) = rays[i..]
                .iter()
                .position(|p| (p - anchor).norm_squared() <= MAX_DRIFT_RAD * MAX_DRIFT_RAD)
            else {
                return false;
            };
            rays.swap(i, i + offset);
        }
        self.last = now;
        self.count += 1;
        for (mean, ray) in self.mean.iter_mut().zip(rays) {
            *mean += (ray - *mean) / f64::from(self.count);
        }
        true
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
        if (tilt - f64::from(step.tilt)).abs() > TILT_TOLERANCE_DEG {
            return self.reset("Match the tilt");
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
            anchor: sample.markers,
            mean: sample.markers,
            count: 1,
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
        assert_eq!(
            observe(400, Some(TICKS.map(|[x, y]| [x + 0.01, y]))).progress,
            0.0
        );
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
