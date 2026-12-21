//! One brightness scale over the sensor's exposure and gain, so a calibration offers a single
//! control. Brightness is roughly exposure times gain, so the scale raises exposure first at a
//! moderate gain and raises gain only once the exposure is long.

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
}
