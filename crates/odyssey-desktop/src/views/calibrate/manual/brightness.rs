//! One brightness scale over the sensor's exposure and gain, so a calibration offers a single
//! control. Brightness is roughly exposure times gain, so the scale raises exposure first at a
//! moderate gain and raises gain only once the exposure is long.

use tokio::sync::watch;

use super::Live;

/// Exposure in microseconds and the gain register value, from dimmest to brightest. The longest
/// exposure fits one frame at 180 fps. A tracker running a faster frame rate refuses the
/// rungs past its frame period, and the control keeps the last one it accepted.
pub(crate) const LADDER: [(u16, u8); 14] = [
    (100, 1),
    (100, 2),
    (100, 3),
    (100, 4),
    (200, 4),
    (400, 4),
    (800, 4),
    (1600, 4),
    (3200, 4),
    (5500, 4),
    (5500, 5),
    (5500, 6),
    (5500, 7),
    (5500, 8),
];

fn light(exposure_us: u16, gain: u8) -> f32 {
    f32::from(exposure_us) * f32::from(gain)
}

/// The rung closest in brightness to a setting.
pub(crate) fn nearest(exposure_us: u16, gain: u8) -> usize {
    let target = light(exposure_us, gain).max(1.0);
    let distance = |&(e, g): &(u16, u8)| (light(e, g) / target).ln().abs();
    LADDER
        .iter()
        .enumerate()
        .min_by(|(_, a), (_, b)| distance(a).total_cmp(&distance(b)))
        .map_or(0, |(index, _)| index)
}

/// What a rung is, for display: "400 µs, gain 4".
pub(super) fn label(index: usize) -> String {
    let (exposure_us, gain) = LADDER[index.min(LADDER.len() - 1)];
    format!("{exposure_us} µs, gain {gain}")
}

/// The brightness during a calibration, as rungs of the [`LADDER`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Brightness {
    /// Where the tracker was before the player changed anything.
    started: usize,
    /// The last one the tracker took.
    accepted: usize,
    /// What the player chose and the target shows.
    pub(super) wanted: usize,
}

impl Brightness {
    pub(super) const fn start(rung: usize) -> Self {
        Self {
            started: rung,
            accepted: rung,
            wanted: rung,
        }
    }

    /// Moves `step` rungs, and returns whether there was room to.
    pub(super) fn step(&mut self, step: isize) -> bool {
        let next = self
            .wanted
            .saturating_add_signed(step)
            .min(LADDER.len() - 1);
        std::mem::replace(&mut self.wanted, next) != next
    }

    /// The rung the tracker ended on, if it isn't the one it started from.
    pub(super) fn changed_to(self) -> Option<usize> {
        (self.accepted != self.started).then_some(self.accepted)
    }
}

/// Sends what the player chooses to the tracker with `set`, one change at a time. When the tracker
/// refuses one, the choice goes back to the last one it took.
pub(super) async fn follow<E: std::fmt::Display, F: Future<Output = Result<(), E>>>(
    live: &watch::Sender<Live>,
    set: impl Fn(u16, u8) -> F,
) {
    let mut changes = live.subscribe();
    loop {
        let brightness = live.borrow().brightness;
        let Some(wanted) = brightness
            .filter(|brightness| brightness.wanted != brightness.accepted)
            .map(|brightness| brightness.wanted)
        else {
            if changes.changed().await.is_err() {
                return;
            }
            continue;
        };
        let (exposure_us, gain) = LADDER[wanted];
        let result = set(exposure_us, gain).await;
        if let Err(error) = &result {
            tracing::warn!(%error, "The tracker did not take the brightness change");
        }
        live.send_modify(|live| {
            let Some(brightness) = &mut live.brightness else {
                return;
            };
            if result.is_ok() {
                brightness.accepted = wanted;
            } else if brightness.wanted == wanted {
                brightness.wanted = brightness.accepted;
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_ladder_gets_brighter_at_every_rung() {
        for pair in LADDER.windows(2) {
            assert!(light(pair[0].0, pair[0].1) < light(pair[1].0, pair[1].1));
        }
    }

    #[test]
    fn a_setting_maps_to_the_closest_rung_in_brightness() {
        assert_eq!(LADDER[nearest(100, 5)], (100, 4));
        assert_eq!(LADDER[nearest(4000, 4)], (3200, 4));
        assert_eq!(nearest(1, 1), 0);
        assert_eq!(nearest(12_700, 8), LADDER.len() - 1);
    }

    /// Runs [`follow`] against a tracker that refuses every rung from `refused` on, until the
    /// player's choices are answered. Returns where it ends.
    fn play(steps: &[isize], start: usize, refused: usize) -> Brightness {
        let live = watch::Sender::new(Live {
            brightness: Some(Brightness::start(start)),
            ..Live::default()
        });
        tokio::runtime::Builder::new_current_thread()
            .build()
            .expect("a Tokio runtime")
            .block_on(async {
                let mut steps = steps.iter();
                let press = |live: &watch::Sender<Live>, step: isize| {
                    live.send_modify(|live| {
                        live.brightness.as_mut().expect("it was set").step(step);
                    });
                };
                press(&live, *steps.next().expect("at least one step"));
                let steps = std::cell::RefCell::new(steps);
                let follow = follow(&live, |exposure_us, gain| {
                    // The player keeps pressing while the tracker answers.
                    if let Some(step) = steps.borrow_mut().next() {
                        press(&live, *step);
                    }
                    let rung = LADDER.iter().position(|rung| *rung == (exposure_us, gain));
                    std::future::ready(if rung.expect("a rung of the ladder") < refused {
                        Ok(())
                    } else {
                        Err("the exposure is longer than a frame")
                    })
                });
                // The answers above are immediate, so it only waits once everything is answered.
                tokio::select! {
                    biased;
                    () = follow => {}
                    () = std::future::ready(()) => {}
                }
            });
        live.borrow().brightness.expect("it was set")
    }

    #[test]
    fn two_quick_changes_that_are_refused_go_back_to_what_the_tracker_has() {
        let ended = play(&[1, 1], 8, 9);
        assert_eq!(ended, Brightness::start(8));
        assert_eq!(ended.changed_to(), None);
    }

    #[test]
    fn the_last_change_that_the_tracker_took_is_the_one_used() {
        assert_eq!(play(&[1, 1, 1], 6, 9).changed_to(), Some(8));
        assert_eq!(play(&[-1], 6, 9).changed_to(), Some(5));
        assert_eq!(play(&[1, -1], 6, 9).changed_to(), None);
    }
}
