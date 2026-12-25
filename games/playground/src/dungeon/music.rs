//! The music of the dungeon and the sewer. Each has a calm layer that always plays, and drums that
//! join while something attacks. Both are equally long, so they stay together.

use std::f32::consts::TAU;

use super::Mix;

/// Seconds of a beat.
const SLOW: f32 = 60.0 / 76.0;
const QUICK: f32 = 60.0 / 104.0;
const BEATS: usize = 32;
/// Seconds in which the last notes die away. They continue at the start of the next round.
const RING: f32 = 3.0;
const ECHO: f32 = 1.2;

/// The frequency of a key of the piano. 69 is the A of 440 Hz.
fn key(number: f32) -> f32 {
    440.0 * ((number - 69.0) / 12.0).exp2()
}

fn sheet(beat: f32, seed: u32) -> Mix {
    Mix::new(beat * BEATS as f32 + RING, seed)
}

fn play(mix: Mix, wet: f32, peak: f32) -> Vec<f32> {
    mix.room(wet, ECHO).looped(RING + ECHO).leveled(peak)
}

/// A low string that is bowed.
fn bow(mix: &mut Mix, at: f32, seconds: f32, level: f32, number: f32) {
    let hz = key(number);
    mix.add(at, seconds, |t, _| {
        let time = t * seconds;
        let edge = (time / 0.9).min((1.0 - t) * seconds / 0.9).clamp(0.0, 1.0);
        let shake = 1.0 + 0.12 * (time * 0.7 * TAU).sin();
        let wave: f32 = [
            (1.0, 1.0),
            (1.004, 0.8),
            (2.0, 0.45),
            (3.0, 0.25),
            (4.01, 0.12),
        ]
        .iter()
        .map(|(share, loud)| (time * hz * share * TAU).sin() * loud)
        .sum();
        wave * edge * edge * shake * level
    });
}

fn bell(mix: &mut Mix, at: f32, level: f32, number: f32) {
    let hz = key(number);
    let tones = [
        (1.0, 1.9, 1.0),
        (2.0, 1.1, 0.35),
        (2.76, 0.7, 0.22),
        (5.4, 0.25, 0.1),
    ];
    let tones = tones.map(|(share, dies, loud)| (hz * share, dies, loud));
    mix.strike(at, level, &tones);
}

/// A string that is plucked with a finger.
fn pluck(mix: &mut Mix, at: f32, level: f32, number: f32) {
    let hz = key(number);
    let tones = [
        (1.0, 0.5, 1.0),
        (2.0, 0.3, 0.6),
        (3.0, 0.18, 0.4),
        (4.0, 0.1, 0.25),
    ];
    let tones = tones.map(|(share, dies, loud)| (hz * share, dies, loud));
    mix.strike(at, level, &tones);
    mix.click(at, level * 0.12, hz * 6.0, 0.012);
}

/// Four chords in D minor, two bars each, below a slow bell.
pub(super) fn dungeon() -> Vec<f32> {
    let mut mix = sheet(SLOW, 51);
    let chords = [
        [38.0, 50.0, 53.0, 57.0],
        [34.0, 50.0, 53.0, 58.0],
        [31.0, 50.0, 55.0, 58.0],
        [33.0, 49.0, 52.0, 57.0],
    ];
    for (index, chord) in chords.into_iter().enumerate() {
        let at = index as f32 * 8.0 * SLOW;
        for (voice, number) in chord.into_iter().enumerate() {
            let level = if voice == 0 { 0.5 } else { 0.2 };
            bow(&mut mix, at, 8.6 * SLOW, level, number);
        }
    }
    for (beat, number) in [
        (0.0, 74.0),
        (1.5, 77.0),
        (3.0, 76.0),
        (6.0, 69.0),
        (8.0, 74.0),
        (9.5, 77.0),
        (11.0, 82.0),
        (14.0, 81.0),
        (16.0, 79.0),
        (17.5, 82.0),
        (19.0, 81.0),
        (22.0, 74.0),
        (24.0, 73.0),
        (25.5, 76.0),
        (27.0, 81.0),
        (30.0, 73.0),
    ] {
        bell(&mut mix, beat * SLOW, 0.32, number);
    }
    play(mix, 0.7, 0.5)
}

pub(super) fn dungeon_drums() -> Vec<f32> {
    let mut mix = sheet(SLOW, 52);
    let roots = [38.0, 34.0, 31.0, 33.0];
    for bar in 0..BEATS / 4 {
        let start = bar as f32 * 4.0 * SLOW;
        for (beat, level) in [(0.0, 1.0), (1.5, 0.6), (2.0, 0.85), (3.5, 0.55)] {
            mix.thud(start + beat * SLOW, level, 62.0, 0.3);
            mix.click(start + beat * SLOW, level * 0.8, 420.0, 0.05);
        }
        for eighth in 0..8 {
            let at = start + eighth as f32 * 0.5 * SLOW;
            let octave = if eighth % 4 == 3 { 24.0 } else { 12.0 };
            pluck(&mut mix, at, 0.42, roots[bar / 2] + octave);
        }
        // A chain on the last beat of every second bar.
        if bar % 2 == 1 {
            mix.iron(start + 3.0 * SLOW, 0.22, 520.0, 0.3);
        }
    }
    play(mix, 0.4, 0.62)
}

/// A sneaking bass in E minor, with drops that answer it.
pub(super) fn sewer() -> Vec<f32> {
    let mut mix = sheet(QUICK, 53);
    let bass = [
        [40.0, 43.0, 45.0, 46.0],
        [47.0, 46.0, 45.0, 43.0],
        [40.0, 43.0, 45.0, 46.0],
        [47.0, 50.0, 49.0, 48.0],
        [45.0, 48.0, 50.0, 51.0],
        [52.0, 51.0, 50.0, 48.0],
        [47.0, 46.0, 45.0, 43.0],
        [42.0, 41.0, 47.0, 39.0],
    ];
    for (beat, number) in bass.into_iter().flatten().enumerate() {
        // Every second beat comes a little late, as in a walk.
        pluck(&mut mix, beat as f32 * QUICK, 0.75, number);
        if beat % 4 == 3 {
            pluck(&mut mix, (beat as f32 + 0.66) * QUICK, 0.4, number);
        }
    }
    for (beat, number) in [
        (2.66, 76.0),
        (3.0, 79.0),
        (6.66, 82.0),
        (7.0, 81.0),
        (10.66, 76.0),
        (11.0, 79.0),
        (14.0, 83.0),
        (14.66, 82.0),
        (15.0, 79.0),
        (18.66, 81.0),
        (19.0, 84.0),
        (22.66, 87.0),
        (23.0, 86.0),
        (26.0, 83.0),
        (26.66, 82.0),
        (27.0, 79.0),
        (30.66, 75.0),
    ] {
        let hz = key(number);
        mix.strike(
            beat * QUICK,
            0.3,
            &[
                (hz, 0.35, 1.0),
                (hz * 3.9, 0.06, 0.4),
                (hz * 9.2, 0.02, 0.2),
            ],
        );
    }
    for (bar, number) in [(0, 52.0), (2, 52.0), (4, 57.0), (6, 54.0)] {
        let at = bar as f32 * 4.0 * QUICK;
        bow(&mut mix, at, 8.4 * QUICK, 0.12, number);
        bow(&mut mix, at, 8.4 * QUICK, 0.09, number + 7.0);
    }
    play(mix, 0.5, 0.5)
}

pub(super) fn sewer_drums() -> Vec<f32> {
    let mut mix = sheet(QUICK, 54);
    for beat in 0..BEATS {
        let at = beat as f32 * QUICK;
        if beat % 2 == 0 {
            mix.thud(at, 0.9, 70.0, 0.22);
            mix.click(at, 0.7, 480.0, 0.04);
        } else {
            mix.strike(at, 0.6, &[(310.0, 0.09, 1.0), (735.0, 0.06, 0.7)]);
            mix.click(at, 0.8, 1900.0, 0.05);
        }
        for (late, level) in [(0.0, 0.3), (0.33, 0.12), (0.66, 0.26)] {
            mix.click(at + late * QUICK, level, 5200.0, 0.03);
        }
        if beat % 8 == 6 {
            mix.thud(at + 0.66 * QUICK, 0.7, 88.0, 0.18);
        }
    }
    for (bar, number) in [(0, 64.0), (2, 67.0), (4, 69.0), (6, 66.0)] {
        for beat in [0.0, 0.66, 3.0, 4.66] {
            let at = (bar as f32 * 4.0 + beat) * QUICK;
            for third in [0.0, 3.0, 6.0] {
                pluck(&mut mix, at, 0.16, number + third);
            }
        }
    }
    play(mix, 0.3, 0.6)
}
