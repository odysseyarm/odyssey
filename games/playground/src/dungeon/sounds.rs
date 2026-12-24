//! The sounds of the sewer and the dungeon, and the moments in the clips that they belong to.
//!
//! Every sound is mono, so that the game can place it in the room. Struck things are sums of
//! dying tones, water is made of bubbles, and voices are pulses that ring in a throat.

// The viewer of the models includes this file from another folder.
#[path = "music.rs"]
mod music;

use std::f32::consts::{PI, TAU};

use bevy::audio::{SpatialScale, Volume};
use bevy::prelude::*;

use crate::wav;

const RATE: f32 = wav::RATE as f32;

/// Bevy's output makes a sound louder in the wrong ear when its distance, times this scale, is less
/// than 1. With this scale, everything behind the glass stays beyond that. The ears are far apart,
/// because closer ones hardly tell the sides apart.
const HEARING: f32 = 0.3;
pub(crate) const EARS: f32 = 12.0;
/// Makes up for what `HEARING` takes away at the distance of the creatures.
const GAIN: f32 = 8.0;

/// Every sound, ready to play.
#[derive(Resource)]
pub(crate) struct Bank(Vec<Handle<AudioSource>>);

impl Bank {
    /// Computes every sound. This takes a while, so do it on another thread.
    pub(crate) fn compute() -> Vec<AudioSource> {
        let made = SOUNDS.iter().map(|sound| (sound.make)().into_iter());
        made.map(wav::encode).collect()
    }

    pub(crate) fn new(made: Vec<AudioSource>, sources: &mut Assets<AudioSource>) -> Self {
        Self(made.into_iter().map(|sound| sources.add(sound)).collect())
    }

    fn find(&self, wanted: impl Fn(&Sound) -> bool) -> Handle<AudioSource> {
        let index = SOUNDS.iter().position(wanted);
        self.0[index.expect("the sounds are listed in `SOUNDS`")].clone()
    }

    pub(crate) fn get(&self, name: &str) -> Handle<AudioSource> {
        self.find(|sound| sound.name == name)
    }

    /// The background of a place, which repeats.
    pub(crate) fn air(&self, place: &str) -> Handle<AudioSource> {
        self.find(|sound| sound.repeats && sound.name.starts_with(place))
    }
}

/// Plays a sound at a place in the room. `seconds` is the time now. It changes the speed a little,
/// because a sound that repeats exactly sounds like a machine.
pub(crate) fn placed(
    source: Handle<AudioSource>,
    at: Vec3,
    seconds: f32,
    volume: f32,
) -> impl Bundle {
    (
        AudioPlayer::new(source),
        PlaybackSettings::DESPAWN
            .with_spatial(true)
            .with_spatial_scale(SpatialScale::new(HEARING))
            .with_volume(Volume::Linear(GAIN * volume))
            .with_speed(0.94 + 0.12 * (seconds * 7.3).fract()),
        Transform::from_translation(at),
    )
}

/// The sounds that a clip makes between two of its moments. `now` is smaller than `from` after the
/// clip has started again.
pub(crate) fn cues(
    creature: &str,
    clip: &str,
    from: f32,
    now: f32,
) -> impl Iterator<Item = &'static str> {
    let passed = move |moment: f32| {
        if from <= now {
            (from..now).contains(&moment)
        } else {
            moment >= from || moment < now
        }
    };
    CUES.into_iter()
        .filter(move |cue| cue.0 == creature && cue.1 == clip && passed(cue.2))
        .map(|cue| cue.3)
}

pub(crate) struct Sound {
    pub(crate) name: &'static str,
    /// Repeats without a seam.
    pub(crate) repeats: bool,
    pub(crate) make: fn() -> Vec<f32>,
}

const fn once(name: &'static str, make: fn() -> Vec<f32>) -> Sound {
    Sound {
        name,
        repeats: false,
        make,
    }
}

const fn repeating(name: &'static str, make: fn() -> Vec<f32>) -> Sound {
    Sound {
        name,
        repeats: true,
        make,
    }
}

pub(crate) const SOUNDS: [Sound; 48] = [
    once("rat_squeak", rat_squeak),
    once("rat_steps", rat_steps),
    once("roach_steps", roach_steps),
    once("roach_crunch", roach_crunch),
    once("worm_rise", worm_rise),
    once("worm_attack", worm_attack),
    once("worm_sink", worm_sink),
    once("spider_steps", spider_steps),
    once("spider_hiss", spider_hiss),
    once("bat_chirp", bat_chirp),
    once("bat_flap", bat_flap),
    once("slime_hop", slime_hop),
    once("slime_burst", slime_burst),
    once("bones_step", bones_step),
    once("bones_fall", bones_fall),
    once("sword_swing", sword_swing),
    once("shield_hit", shield_hit),
    once("chest_open", chest_open),
    once("mimic_wake", mimic_wake),
    once("mimic_bite", mimic_bite),
    once("jailer_snore", jailer_snore),
    once("jailer_roar", jailer_roar),
    once("jailer_step", jailer_step),
    once("jailer_swing", jailer_swing),
    once("jailer_slam", jailer_slam),
    once("jailer_hurt", jailer_hurt),
    once("jailer_groan", jailer_groan),
    once("jailer_fall", jailer_fall),
    once("lock_break", lock_break),
    once("lantern_out", lantern_out),
    once("stone_hit", stone_hit),
    once("flesh_hit", flesh_hit),
    once("wood_break", wood_break),
    once("pot_break", pot_break),
    once("door_open", door_open),
    once("gate_rise", gate_rise),
    once("spikes_out", spikes_out),
    once("brazier_light", brazier_light),
    once("prize", prize),
    once("drip", drip),
    once("ripple", ripple),
    once("water_hit", water_hit),
    repeating("sewer_air", sewer_air),
    repeating("dungeon_air", dungeon_air),
    repeating("music_dungeon", music::dungeon),
    repeating("music_dungeon_drums", music::dungeon_drums),
    repeating("music_sewer", music::sewer),
    repeating("music_sewer_drums", music::sewer_drums),
];

/// A sound that a clip makes: the creature, the clip, the time in seconds, and the sound.
pub(crate) const CUES: [(&str, &str, f32, &str); 38] = [
    ("rat", "idle", 0.5, "rat_squeak"),
    ("rat", "run", 0.0, "rat_steps"),
    ("rat", "die", 0.0, "rat_squeak"),
    ("roach", "run", 0.0, "roach_steps"),
    ("roach", "die", 0.0, "roach_crunch"),
    ("worm", "rise", 0.0, "worm_rise"),
    ("worm", "attack", 0.2, "worm_attack"),
    ("worm", "die", 0.4, "worm_sink"),
    ("spider", "walk", 0.0, "spider_steps"),
    ("spider", "attack", 0.0, "spider_hiss"),
    ("spider", "die", 0.0, "roach_crunch"),
    ("bat", "fly", 0.0, "bat_flap"),
    ("bat", "die", 0.0, "bat_chirp"),
    ("slime", "hop", 0.05, "slime_hop"),
    ("slime", "die", 0.0, "slime_burst"),
    ("skeleton", "walk", 0.1, "bones_step"),
    ("skeleton", "walk", 0.65, "bones_step"),
    ("skeleton", "attack", 0.5, "sword_swing"),
    ("skeleton", "die", 0.05, "bones_fall"),
    ("chest", "open", 0.0, "chest_open"),
    ("chest", "wake", 0.0, "mimic_wake"),
    ("chest", "bite", 0.45, "mimic_bite"),
    ("chest", "die", 0.4, "mimic_bite"),
    ("jailer", "sleep", 0.0, "jailer_snore"),
    ("jailer", "wake", 0.95, "jailer_roar"),
    ("jailer", "walk", 0.38, "jailer_step"),
    ("jailer", "walk", 1.13, "jailer_step"),
    ("jailer", "slam", 0.1, "jailer_groan"),
    ("jailer", "slam", 1.45, "jailer_swing"),
    ("jailer", "slam", 1.68, "jailer_slam"),
    ("jailer", "sweep", 0.1, "jailer_groan"),
    ("jailer", "sweep", 1.35, "jailer_swing"),
    ("jailer", "stagger", 0.05, "jailer_hurt"),
    ("jailer", "stagger", 0.75, "jailer_step"),
    ("jailer", "die", 0.0, "jailer_hurt"),
    ("jailer", "die", 0.84, "jailer_step"),
    ("jailer", "die", 1.0, "jailer_groan"),
    ("jailer", "die", 1.8, "jailer_fall"),
];

/// Rises for the share `rise` of the time, and then dies away.
fn swell(t: f32, rise: f32) -> f32 {
    if t < rise {
        (t / rise * PI / 2.0).sin()
    } else {
        ((t - rise) / (1.0 - rise) * PI / 2.0).cos().powi(2)
    }
}

fn mix(from: f32, to: f32, t: f32) -> f32 {
    from + (to - from) * t.clamp(0.0, 1.0)
}

/// Lets through what is near one frequency. `width` is relative: 1 is wide, and 0.05 rings.
#[derive(Default)]
struct Band(f32, f32);

impl Band {
    fn pass(&mut self, input: f32, hz: f32, width: f32) -> f32 {
        let g = (PI * hz.clamp(15.0, RATE * 0.45) / RATE).tan();
        let middle = (self.0 + g * (input - self.1)) / (1.0 + g * (g + width));
        let low = self.1 + g * middle;
        self.0 = 2.0 * middle - self.0;
        self.1 = 2.0 * low - self.1;
        middle * width
    }
}

struct Mix {
    samples: Vec<f32>,
    random: u32,
}

/// The peaks of a throat: frequency, relative width, and loudness.
type Throat = [(f32, f32, f32)];

const OGRE: [(f32, f32, f32); 5] = [
    (190.0, 0.5, 1.0),
    (430.0, 0.3, 1.0),
    (820.0, 0.25, 0.7),
    (1500.0, 0.25, 0.4),
    (2700.0, 0.3, 0.22),
];
const WOOD: [(f32, f32, f32); 4] = [
    (240.0, 0.2, 0.7),
    (560.0, 0.12, 1.0),
    (1150.0, 0.1, 0.8),
    (2300.0, 0.12, 0.5),
];
/// The tones of an iron plate, as shares of its lowest one.
const PLATE: [f32; 8] = [1.0, 1.48, 2.09, 2.56, 3.39, 4.08, 5.38, 6.71];

impl Mix {
    fn new(seconds: f32, seed: u32) -> Self {
        Self {
            samples: vec![0.0; (seconds * RATE) as usize],
            random: seed.wrapping_mul(0x9e37_79b9) | 1,
        }
    }

    /// A random value from -1 to 1.
    fn noise(&mut self) -> f32 {
        self.random ^= self.random << 13;
        self.random ^= self.random >> 17;
        self.random ^= self.random << 5;
        self.random as f32 / u32::MAX as f32 * 2.0 - 1.0
    }

    fn between(&mut self, low: f32, high: f32) -> f32 {
        mix(low, high, self.noise() * 0.5 + 0.5)
    }

    /// Adds `wave` over some seconds. It gets the share of the time that has passed, and noise.
    fn add(&mut self, at: f32, seconds: f32, mut wave: impl FnMut(f32, f32) -> f32) {
        let first = (at.max(0.0) * RATE) as usize;
        let count = (seconds * RATE) as usize;
        for index in 0..count.min(self.samples.len().saturating_sub(first)) {
            let noise = self.noise();
            self.samples[first + index] += wave(index as f32 / count as f32, noise);
        }
    }

    /// Air or water that rushes past. `hz` gives the middle of the band.
    fn rush(
        &mut self,
        at: f32,
        seconds: f32,
        level: f32,
        width: f32,
        rise: f32,
        hz: impl Fn(f32) -> f32,
    ) {
        let (mut first, mut second) = (Band::default(), Band::default());
        self.add(at, seconds, |t, noise| {
            let once = first.pass(noise, hz(t), width);
            // Noise loses loudness as its band gets narrower.
            second.pass(once, hz(t), width) * swell(t, rise) * level * 2.5 / width.sqrt()
        });
    }

    /// A struck body. Every tone has a frequency, the time in which it dies, and a loudness.
    fn strike(&mut self, at: f32, level: f32, tones: &[(f32, f32, f32)]) {
        for &(hz, dies, loud) in tones {
            let start = self.between(0.0, 0.3);
            self.add(at, dies * 1.5, |t, _| {
                let seconds = t * dies * 1.5;
                let soft = (seconds * 2500.0).min(1.0) * (1.0 - t);
                (seconds * hz * TAU + start).sin()
                    * (-5.0 * seconds / dies).exp()
                    * soft
                    * level
                    * loud
            });
        }
    }

    /// Iron that rings. `low` is its lowest tone, and `dies` the time in which that tone dies.
    fn iron(&mut self, at: f32, level: f32, low: f32, dies: f32) {
        for (index, share) in PLATE.into_iter().enumerate() {
            let hz = low * share * self.between(0.985, 1.015);
            let dies = dies / (1.0 + index as f32 * 0.35);
            let loud = 0.42 / (1.0 + index as f32 * 0.22);
            // Two tones that are almost the same beat against each other, as in a real plate.
            self.strike(
                at,
                level,
                &[(hz, dies, loud), (hz * 1.004, dies * 0.8, loud * 0.6)],
            );
        }
        self.click(at, level * 0.5, low * 5.0, 0.006);
    }

    /// A short knock of noise.
    fn click(&mut self, at: f32, level: f32, hz: f32, seconds: f32) {
        self.rush(at, seconds, level, 0.9, 0.05, |t| hz * (1.0 - 0.4 * t));
    }

    /// A bone that knocks on something.
    fn bone(&mut self, at: f32, level: f32) {
        let hz = self.between(750.0, 1500.0);
        self.strike(
            at,
            level,
            &[
                (hz, 0.045, 0.8),
                (hz * 1.83, 0.035, 0.6),
                (hz * 2.71, 0.025, 0.45),
                (hz * 4.2, 0.012, 0.3),
            ],
        );
        self.click(at, level * 0.35, hz * 2.5, 0.004);
    }

    /// A deep blow.
    fn thud(&mut self, at: f32, level: f32, hz: f32, seconds: f32) {
        self.add(at, seconds, |t, _| {
            let phase = hz * seconds * (t + 0.35 * (1.0 - (-9.0 * t).exp()));
            (phase * TAU).sin() * swell(t, 0.015) * level
        });
        self.rush(at, seconds * 0.5, level * 0.5, 0.9, 0.03, |t| {
            mix(hz * 7.0, hz * 2.0, t * 3.0)
        });
    }

    /// A bubble that rises. Small bubbles sound high.
    fn bubble(&mut self, at: f32, level: f32, hz: f32) {
        let seconds = 26.0 / hz + 0.012;
        self.add(at, seconds, |t, _| {
            let phase = hz * seconds * (t + 0.32 * t * t);
            (phase * TAU).sin() * swell(t, 0.06) * level
        });
    }

    fn bubbles(&mut self, count: usize, from: f32, to: f32, level: f32, low: f32, high: f32) {
        for _ in 0..count {
            let at = self.between(from, to);
            let share = self.between(0.0, 1.0);
            let level = level * self.between(0.25, 1.0);
            self.bubble(
                at,
                level * (1.0 - 0.6 * share),
                low * (high / low).powf(share),
            );
        }
    }

    /// Pulses that ring in a throat or in wood. `breath` is the share of noise in them.
    fn voice(
        &mut self,
        at: f32,
        seconds: f32,
        level: f32,
        breath: f32,
        throat: &Throat,
        rise: f32,
        pitch: impl Fn(f32) -> f32,
    ) {
        let mut bands: Vec<Band> = throat.iter().map(|_| Band::default()).collect();
        let (mut phase, mut uneven, mut offset) = (0.0_f32, 1.0, 0.0);
        self.add(at, seconds, |t, noise| {
            phase += pitch(t) * uneven / RATE;
            if phase >= 1.0 {
                phase -= 1.0;
                uneven = 1.0 + 0.09 * noise;
            }
            let pulse = (1.0 - phase).powi(6) * 2.0 - 0.28;
            let air = noise * (0.35 + (1.0 - phase).powi(3));
            let from = mix(pulse, air, breath);
            let sum: f32 = bands
                .iter_mut()
                .zip(throat)
                .map(|(band, &(hz, width, loud))| band.pass(from, hz, width) * loud)
                .sum();
            let loud = (sum * 5.0).tanh() * swell(t, rise) * level;
            // The pulses are not even, and would push the speaker to one side.
            offset += (loud - offset) * 0.004;
            loud - offset
        });
    }

    /// Many small knocks at random times. They come less often toward the end.
    fn scatter(
        &mut self,
        count: usize,
        from: f32,
        to: f32,
        level: f32,
        mut knock: impl FnMut(&mut Self, f32, f32),
    ) {
        for _ in 0..count {
            let late = self.between(0.0, 1.0).powi(2);
            let level = level * self.between(0.3, 1.0) * (1.0 - 0.75 * late);
            knock(self, mix(from, to, late), level);
        }
    }

    /// Adds the echo of stone walls, and time for it to die.
    fn room(mut self, wet: f32, seconds: f32) -> Self {
        let dry = self.samples.len();
        self.samples.resize(dry + (seconds * RATE) as usize, 0.0);
        let mut echo = vec![0.0; self.samples.len()];
        for delay in [0.0297_f32, 0.0371, 0.0411, 0.0437, 0.0533, 0.0617] {
            let mut line = vec![0.0; (delay * RATE) as usize];
            let keep = 0.001_f32.powf(delay / seconds);
            let (mut at, mut dull) = (0, 0.0);
            for (sample, out) in self.samples.iter().zip(&mut echo) {
                dull += (line[at] - dull) * 0.45;
                *out += line[at] / 6.0;
                line[at] = sample + dull * keep;
                at = (at + 1) % line.len();
            }
        }
        for delay in [0.0050_f32, 0.0017] {
            let mut line = vec![0.0; (delay * RATE) as usize];
            let mut at = 0;
            for sample in &mut echo {
                let held = line[at];
                line[at] = *sample + held * 0.6;
                *sample = held - line[at] * 0.6;
                at = (at + 1) % line.len();
            }
        }
        for (sample, echo) in self.samples.iter_mut().zip(echo) {
            *sample += echo * wet;
        }
        self
    }

    /// Folds the last `seconds` into the first ones, so that the sound can repeat.
    fn seamless(mut self, seconds: f32) -> Self {
        let fold = (seconds * RATE) as usize;
        let rest = self.samples.len() - fold;
        for index in 0..fold {
            let t = index as f32 / fold as f32;
            self.samples[index] =
                self.samples[index] * t.sqrt() + self.samples[rest + index] * (1.0 - t).sqrt();
        }
        self.samples.truncate(rest);
        self
    }

    /// Lets the last `seconds` continue at the start, so that notes ring across the seam.
    fn looped(mut self, seconds: f32) -> Self {
        let rest = self.samples.len() - (seconds * RATE) as usize;
        for index in rest..self.samples.len() {
            self.samples[index - rest] += self.samples[index];
        }
        self.samples.truncate(rest);
        self
    }

    /// Brings the loudest sample to `peak`, without fading the ends.
    fn leveled(mut self, peak: f32) -> Vec<f32> {
        let loudest = self
            .samples
            .iter()
            .fold(1e-6_f32, |most, s| most.max(s.abs()));
        for sample in &mut self.samples {
            *sample *= peak / loudest;
        }
        self.samples
    }

    fn finish(self, peak: f32) -> Vec<f32> {
        let mut samples = self.leveled(peak);
        let fade = 0.02 * RATE;
        for (index, sample) in samples.iter_mut().rev().enumerate() {
            let left = index as f32 / fade;
            if left >= 1.0 {
                break;
            }
            *sample *= left;
        }
        samples
    }
}

fn chirp(mix_: &mut Mix, at: f32, seconds: f32, level: f32, hz: impl Fn(f32) -> f32) {
    let mut phase = 0.0;
    mix_.add(at, seconds, |t, noise| {
        phase += hz(t) / RATE;
        let tone = (phase * TAU).sin() + 0.35 * (phase * 2.0 * TAU).sin() + 0.08 * noise;
        tone * swell(t, 0.25) * level
    });
}

fn rat_squeak() -> Vec<f32> {
    let mut m = Mix::new(0.42, 1);
    for (at, long, level, hz) in [
        (0.0, 0.07, 0.7, 2900.0),
        (0.1, 0.06, 0.6, 3300.0),
        (0.19, 0.14, 1.0, 3100.0),
    ] {
        chirp(&mut m, at, long, level, |t| {
            hz * (1.0 + 0.28 * (t * PI).sin() + 0.02 * (t * long * 38.0 * TAU).sin())
        });
    }
    m.room(0.35, 0.4).finish(0.5)
}

fn rat_steps() -> Vec<f32> {
    let mut m = Mix::new(0.36, 2);
    for (index, at) in [0.0, 0.035, 0.16, 0.2, 0.29].into_iter().enumerate() {
        let level = 0.6 + 0.4 * (index as f32 * 2.3).sin().abs();
        m.click(at, level * 0.5, 420.0, 0.022);
        for claw in 0..3 {
            let hz = m.between(2600.0, 5200.0);
            m.strike(at + claw as f32 * 0.004, level * 0.4, &[(hz, 0.009, 1.0)]);
        }
    }
    m.room(0.2, 0.2).finish(0.7)
}

fn roach_steps() -> Vec<f32> {
    let mut m = Mix::new(0.24, 3);
    for index in 0..18 {
        let (hz, late) = (m.between(3800.0, 7600.0), m.between(0.0, 0.006));
        let level = m.between(0.3, 1.0);
        m.strike(
            index as f32 * 0.0125 + late,
            level,
            &[(hz, 0.005, 1.0), (hz * 0.43, 0.006, 0.5)],
        );
    }
    m.room(0.15, 0.15).finish(0.7)
}

fn roach_crunch() -> Vec<f32> {
    let mut m = Mix::new(0.4, 4);
    m.scatter(34, 0.0, 0.3, 1.0, |m, at, level| {
        let hz = m.between(1200.0, 4200.0);
        m.click(at, level, hz, 0.012);
    });
    m.rush(0.0, 0.16, 0.5, 0.6, 0.1, |t| mix(900.0, 350.0, t));
    m.bubbles(6, 0.03, 0.2, 0.3, 500.0, 1400.0);
    m.room(0.2, 0.3).finish(0.6)
}

fn worm_rise() -> Vec<f32> {
    let mut m = Mix::new(1.5, 5);
    m.rush(0.0, 0.55, 0.7, 0.7, 0.4, |t| mix(180.0, 420.0, t));
    m.rush(0.18, 1.1, 1.0, 1.1, 0.12, |t| mix(1500.0, 3200.0, t));
    m.bubbles(90, 0.0, 1.2, 0.6, 260.0, 2200.0);
    m.voice(0.25, 0.9, 0.5, 0.35, &OGRE, 0.3, |t| mix(48.0, 92.0, t));
    m.scatter(40, 0.5, 1.45, 0.3, |m, at, level| {
        let hz = m.between(1400.0, 3800.0);
        m.bubble(at, level, hz);
    });
    m.room(0.6, 1.1).finish(0.85)
}

fn worm_attack() -> Vec<f32> {
    let mut m = Mix::new(0.8, 6);
    let throat = [
        (320.0, 0.4, 1.0),
        (900.0, 0.3, 0.9),
        (2100.0, 0.3, 0.6),
        (3900.0, 0.35, 0.45),
    ];
    m.voice(0.0, 0.75, 1.0, 0.5, &throat, 0.35, |t| {
        mix(62.0, 150.0, t * 2.0) - 60.0 * (t - 0.5).max(0.0)
    });
    m.rush(0.1, 0.6, 0.5, 0.7, 0.3, |t| {
        2600.0 + 1400.0 * (t * PI).sin()
    });
    m.room(0.5, 0.9).finish(0.85)
}

fn worm_sink() -> Vec<f32> {
    let mut m = Mix::new(1.4, 7);
    m.rush(0.0, 0.8, 0.8, 0.9, 0.15, |t| mix(1300.0, 380.0, t));
    m.bubbles(70, 0.15, 1.3, 0.8, 170.0, 900.0);
    m.voice(0.0, 0.6, 0.35, 0.4, &OGRE, 0.1, |t| mix(85.0, 38.0, t));
    m.room(0.6, 0.9).finish(0.75)
}

fn spider_steps() -> Vec<f32> {
    let mut m = Mix::new(0.5, 8);
    for index in 0..8 {
        let at = index as f32 * 0.058 + m.between(0.0, 0.012);
        let (hz, level) = (m.between(850.0, 1500.0), m.between(0.4, 1.0));
        m.strike(at, level, &[(hz, 0.016, 1.0), (hz * 2.6, 0.01, 0.5)]);
        m.click(at, level * 0.3, 3200.0, 0.006);
    }
    m.room(0.3, 0.3).finish(0.75)
}

fn spider_hiss() -> Vec<f32> {
    let mut m = Mix::new(0.75, 9);
    let mut band = Band::default();
    m.add(0.0, 0.7, |t, noise| {
        let rattle = 0.55 + 0.45 * (t * 0.7 * 46.0 * TAU).sin();
        band.pass(noise, 5200.0 - 1500.0 * t, 0.5) * rattle * swell(t, 0.3)
    });
    for index in 0..9 {
        m.click(0.02 + index as f32 * 0.021, 0.5, 2400.0, 0.006);
    }
    m.room(0.3, 0.4).finish(0.6)
}

fn bat_chirp() -> Vec<f32> {
    let mut m = Mix::new(0.34, 10);
    for (index, at) in [0.0, 0.06, 0.11, 0.2].into_iter().enumerate() {
        let top = 7600.0 - index as f32 * 500.0;
        chirp(&mut m, at, 0.045, 1.0, |t| mix(top, 4100.0, t.sqrt()));
    }
    m.room(0.45, 0.5).finish(0.42)
}

fn bat_flap() -> Vec<f32> {
    let mut m = Mix::new(0.2, 11);
    m.rush(0.0, 0.13, 1.0, 0.8, 0.35, |t| {
        260.0 + 420.0 * (t * PI).sin()
    });
    m.click(0.055, 0.35, 1500.0, 0.02);
    m.room(0.15, 0.2).finish(0.35)
}

/// Wet matter that is pressed out and sucked back.
fn squelch(m: &mut Mix, at: f32, seconds: f32, level: f32) {
    m.rush(at, seconds, level, 0.22, 0.3, |t| {
        330.0 + 900.0 * (t * PI).sin().powi(2) + 160.0 * (t * 21.0).sin()
    });
    m.rush(at, seconds * 0.8, level * 0.6, 0.5, 0.15, |t| {
        mix(260.0, 120.0, t)
    });
}

fn slime_hop() -> Vec<f32> {
    let mut m = Mix::new(0.85, 12);
    squelch(&mut m, 0.0, 0.26, 0.7);
    squelch(&mut m, 0.52, 0.22, 1.0);
    m.thud(0.54, 0.7, 75.0, 0.16);
    m.bubbles(16, 0.05, 0.75, 0.4, 280.0, 1100.0);
    m.room(0.25, 0.4).finish(0.65)
}

fn slime_burst() -> Vec<f32> {
    let mut m = Mix::new(0.9, 13);
    m.thud(0.0, 0.8, 90.0, 0.2);
    squelch(&mut m, 0.0, 0.5, 1.0);
    m.rush(0.02, 0.3, 0.8, 1.0, 0.05, |t| mix(2400.0, 700.0, t));
    m.bubbles(46, 0.05, 0.85, 0.6, 240.0, 1700.0);
    m.room(0.35, 0.5).finish(0.8)
}

fn bones_step() -> Vec<f32> {
    let mut m = Mix::new(0.22, 14);
    for (at, level) in [(0.0, 1.0), (0.028, 0.45), (0.07, 0.6), (0.11, 0.25)] {
        m.bone(at, level);
    }
    m.room(0.3, 0.35).finish(0.75)
}

fn bones_fall() -> Vec<f32> {
    let mut m = Mix::new(1.35, 15);
    m.scatter(20, 0.0, 0.5, 0.4, Mix::bone);
    m.scatter(34, 0.42, 1.25, 1.0, Mix::bone);
    // The skull bounces, faster each time.
    for (at, level) in [
        (0.62, 1.0),
        (0.88, 0.6),
        (1.03, 0.4),
        (1.12, 0.25),
        (1.17, 0.15),
    ] {
        m.strike(
            at,
            level,
            &[(520.0, 0.07, 1.0), (1190.0, 0.05, 0.7), (2050.0, 0.03, 0.4)],
        );
    }
    m.iron(0.58, 0.45, 610.0, 0.5);
    m.room(0.45, 0.7).finish(0.8)
}

fn sword_swing() -> Vec<f32> {
    let mut m = Mix::new(0.32, 16);
    m.rush(0.0, 0.3, 1.0, 0.35, 0.55, |t| {
        480.0 + 1700.0 * (t * PI).sin().powi(2)
    });
    m.room(0.2, 0.3).finish(0.55)
}

fn shield_hit() -> Vec<f32> {
    let mut m = Mix::new(0.9, 17);
    m.thud(0.0, 0.5, 130.0, 0.12);
    m.iron(0.0, 1.0, 415.0, 0.8);
    m.click(0.0, 0.8, 3600.0, 0.012);
    m.room(0.35, 0.6).finish(0.8)
}

/// Wood that sticks and slips on a rusty hinge.
fn creak(m: &mut Mix, at: f32, seconds: f32, level: f32, low: f32, high: f32) {
    m.voice(at, seconds, level, 0.12, &WOOD, 0.3, |t| {
        mix(low, high, (t * PI).sin()) * (1.0 + 0.2 * (t * 17.0).sin())
    });
}

fn chest_open() -> Vec<f32> {
    let mut m = Mix::new(1.1, 18);
    m.iron(0.0, 0.35, 900.0, 0.16);
    creak(&mut m, 0.08, 0.6, 0.8, 34.0, 105.0);
    for (at, hz) in [
        (0.5, 3100.0),
        (0.58, 3900.0),
        (0.63, 3400.0),
        (0.74, 4600.0),
        (0.83, 3700.0),
    ] {
        m.strike(at, 0.3, &[(hz, 0.3, 1.0), (hz * 1.52, 0.2, 0.6)]);
    }
    m.room(0.4, 0.6).finish(0.65)
}

fn mimic_wake() -> Vec<f32> {
    let mut m = Mix::new(1.0, 19);
    for index in 0..6 {
        let level = 0.7 - index as f32 * 0.08;
        m.strike(
            index as f32 * 0.066,
            level,
            &[(190.0, 0.06, 1.0), (430.0, 0.05, 0.8)],
        );
    }
    creak(&mut m, 0.05, 0.5, 0.4, 40.0, 90.0);
    m.voice(0.2, 0.75, 1.0, 0.25, &OGRE, 0.35, |t| {
        74.0 + 26.0 * (t * PI).sin()
    });
    m.room(0.4, 0.6).finish(0.8)
}

fn mimic_bite() -> Vec<f32> {
    let mut m = Mix::new(0.4, 20);
    m.thud(0.0, 0.9, 110.0, 0.14);
    m.strike(
        0.0,
        1.0,
        &[(260.0, 0.09, 1.0), (590.0, 0.07, 0.8), (1240.0, 0.04, 0.6)],
    );
    m.scatter(12, 0.0, 0.1, 0.7, Mix::bone);
    m.iron(0.01, 0.3, 780.0, 0.2);
    m.room(0.4, 0.5).finish(0.85)
}

fn jailer_snore() -> Vec<f32> {
    let mut m = Mix::new(3.7, 21);
    let nose = [
        (140.0, 0.5, 0.5),
        (310.0, 0.3, 1.0),
        (640.0, 0.3, 0.8),
        (1300.0, 0.4, 0.5),
    ];
    m.voice(0.0, 1.9, 1.0, 0.45, &nose, 0.7, |t| {
        mix(21.0, 33.0, t) * (1.0 + 0.12 * (t * 23.0).sin())
    });
    m.rush(2.05, 1.5, 0.45, 0.5, 0.25, |t| mix(620.0, 300.0, t));
    m.voice(2.05, 1.2, 0.35, 0.7, &nose, 0.2, |t| mix(44.0, 30.0, t));
    m.room(0.5, 0.25).finish(0.6)
}

fn jailer_roar() -> Vec<f32> {
    let mut m = Mix::new(1.35, 22);
    let pitch = |t: f32| {
        let arc = 58.0 + 52.0 * (t.powf(0.6) * PI).sin();
        arc * (1.0 + 0.05 * (t * 1.3 * 27.0 * TAU).sin())
    };
    m.voice(0.0, 1.3, 1.0, 0.22, &OGRE, 0.22, pitch);
    m.voice(0.02, 1.25, 0.6, 0.3, &OGRE, 0.25, |t| pitch(t) * 0.503);
    m.rush(0.05, 1.1, 0.4, 0.8, 0.3, |t| {
        1500.0 + 900.0 * (t * PI).sin()
    });
    m.room(0.7, 1.4).finish(0.97)
}

fn jailer_step() -> Vec<f32> {
    let mut m = Mix::new(0.55, 23);
    // Small speakers cannot play the deep part, so a slap and the chains carry the step too.
    m.thud(0.0, 0.7, 46.0, 0.3);
    m.click(0.0, 2.4, 420.0, 0.09);
    m.scatter(10, 0.01, 0.2, 0.5, |m, at, level| {
        m.click(at, level, 2600.0, 0.008);
    });
    m.scatter(9, 0.04, 0.4, 0.45, |m, at, level| {
        let low = m.between(1300.0, 2300.0);
        m.iron(at, level, low, 0.12);
    });
    m.room(0.45, 0.7).finish(0.8)
}

fn jailer_swing() -> Vec<f32> {
    let mut m = Mix::new(0.5, 24);
    m.rush(0.0, 0.45, 1.0, 0.4, 0.6, |t| {
        170.0 + 620.0 * (t * PI).sin().powi(2)
    });
    m.rush(0.05, 0.4, 0.35, 0.3, 0.6, |t| {
        700.0 + 1300.0 * (t * PI).sin().powi(2)
    });
    m.room(0.3, 0.4).finish(0.75)
}

fn jailer_slam() -> Vec<f32> {
    let mut m = Mix::new(1.3, 25);
    m.thud(0.0, 0.7, 38.0, 0.6);
    m.thud(0.0, 0.6, 85.0, 0.18);
    m.click(0.0, 2.0, 1900.0, 0.04);
    m.click(0.0, 2.6, 520.0, 0.22);
    m.iron(0.0, 0.9, 205.0, 1.1);
    m.scatter(50, 0.03, 1.2, 1.1, |m, at, level| {
        let hz = m.between(700.0, 3600.0);
        m.click(at, level, hz, 0.012);
    });
    m.room(0.7, 1.5).finish(0.98)
}

fn jailer_hurt() -> Vec<f32> {
    let mut m = Mix::new(0.6, 26);
    m.voice(0.0, 0.55, 1.0, 0.25, &OGRE, 0.12, |t| mix(118.0, 58.0, t));
    m.scatter(8, 0.02, 0.4, 0.15, |m, at, level| {
        m.iron(at, level, 1700.0, 0.12);
    });
    m.room(0.5, 0.8).finish(0.88)
}

fn jailer_groan() -> Vec<f32> {
    let mut m = Mix::new(1.0, 27);
    m.voice(0.0, 0.95, 1.0, 0.35, &OGRE, 0.45, |t| {
        52.0 + 22.0 * t + 4.0 * (t * 31.0).sin()
    });
    m.room(0.5, 0.7).finish(0.6)
}

fn jailer_fall() -> Vec<f32> {
    let mut m = Mix::new(1.5, 28);
    m.thud(0.0, 0.7, 36.0, 0.65);
    m.thud(0.12, 0.45, 52.0, 0.3);
    m.click(0.0, 2.6, 440.0, 0.2);
    m.iron(0.02, 0.8, 260.0, 0.9);
    m.scatter(22, 0.02, 1.1, 0.7, |m, at, level| {
        let low = m.between(500.0, 2100.0);
        m.iron(at, level, low, 0.25);
    });
    m.voice(0.1, 0.8, 0.3, 0.8, &OGRE, 0.1, |t| mix(50.0, 26.0, t));
    m.room(0.7, 1.4).finish(0.95)
}

fn lock_break() -> Vec<f32> {
    let mut m = Mix::new(1.1, 29);
    m.click(0.0, 1.0, 3000.0, 0.015);
    m.iron(0.0, 1.0, 690.0, 0.7);
    m.strike(0.0, 0.5, &[(2790.0, 0.8, 1.0), (4180.0, 0.5, 0.6)]);
    for (at, level) in [(0.55, 0.6), (0.72, 0.35), (0.81, 0.2)] {
        m.iron(at, level, 940.0, 0.22);
    }
    m.room(0.4, 0.8).finish(0.85)
}

fn lantern_out() -> Vec<f32> {
    let mut m = Mix::new(1.2, 30);
    m.iron(0.0, 0.9, 540.0, 0.45);
    m.thud(0.02, 0.5, 95.0, 0.2);
    m.rush(0.04, 1.0, 0.7, 1.0, 0.06, |t| mix(1200.0, 5200.0, t));
    m.scatter(12, 0.05, 0.7, 0.3, |m, at, level| {
        m.click(at, level, 3400.0, 0.006);
    });
    m.room(0.4, 0.8).finish(0.75)
}

fn stone_hit() -> Vec<f32> {
    let mut m = Mix::new(0.45, 31);
    m.click(0.0, 1.0, 2800.0, 0.014);
    m.strike(0.0, 0.6, &[(1320.0, 0.03, 1.0), (2450.0, 0.02, 0.7)]);
    m.thud(0.0, 0.4, 140.0, 0.07);
    m.scatter(16, 0.03, 0.42, 0.25, |m, at, level| {
        let hz = m.between(2200.0, 5600.0);
        m.click(at, level, hz, 0.006);
    });
    m.room(0.35, 0.5).finish(0.65)
}

fn flesh_hit() -> Vec<f32> {
    let mut m = Mix::new(0.22, 32);
    m.thud(0.0, 1.0, 105.0, 0.11);
    m.rush(0.0, 0.09, 0.9, 0.5, 0.08, |t| mix(1100.0, 320.0, t));
    m.bubbles(4, 0.01, 0.1, 0.3, 500.0, 1100.0);
    m.room(0.2, 0.3).finish(0.7)
}

fn wood_break() -> Vec<f32> {
    let mut m = Mix::new(0.9, 33);
    m.thud(0.0, 0.7, 120.0, 0.12);
    m.scatter(18, 0.0, 0.14, 1.0, |m, at, level| {
        let hz = m.between(900.0, 3000.0);
        m.click(at, level, hz, 0.012);
    });
    m.scatter(16, 0.12, 0.85, 0.7, |m, at, level| {
        let hz = m.between(330.0, 1000.0);
        m.strike(at, level, &[(hz, 0.05, 1.0), (hz * 2.4, 0.03, 0.6)]);
    });
    m.room(0.35, 0.5).finish(0.8)
}

fn pot_break() -> Vec<f32> {
    let mut m = Mix::new(0.8, 34);
    m.strike(0.0, 0.8, &[(610.0, 0.07, 1.0), (1370.0, 0.05, 0.8)]);
    m.click(0.0, 1.0, 3400.0, 0.02);
    m.scatter(30, 0.01, 0.75, 0.8, |m, at, level| {
        let hz = m.between(1700.0, 5200.0);
        m.strike(at, level, &[(hz, 0.05, 1.0), (hz * 1.61, 0.035, 0.6)]);
    });
    m.room(0.35, 0.5).finish(0.75)
}

fn door_open() -> Vec<f32> {
    let mut m = Mix::new(2.0, 35);
    m.iron(0.0, 0.5, 330.0, 0.3);
    creak(&mut m, 0.15, 1.45, 0.8, 19.0, 58.0);
    m.rush(0.15, 1.5, 0.35, 0.8, 0.3, |_| 210.0);
    m.thud(1.62, 1.0, 58.0, 0.3);
    m.room(0.6, 1.1).finish(0.75)
}

fn gate_rise() -> Vec<f32> {
    let mut m = Mix::new(1.9, 36);
    for index in 0..11 {
        let at = index as f32 * 0.14;
        let low = m.between(560.0, 700.0);
        m.iron(at, 0.6, low, 0.16);
        m.scatter(4, at, at + 0.12, 0.25, |m, at, level| {
            m.iron(at, level, 1900.0, 0.08);
        });
    }
    m.rush(0.0, 1.55, 0.25, 0.4, 0.2, |t| {
        520.0 + 90.0 * (t * 71.0).sin()
    });
    m.thud(1.58, 1.0, 62.0, 0.25);
    m.iron(1.58, 0.7, 240.0, 0.5);
    m.room(0.5, 0.9).finish(0.75)
}

fn spikes_out() -> Vec<f32> {
    let mut m = Mix::new(0.8, 37);
    m.thud(0.0, 0.7, 80.0, 0.12);
    m.rush(0.0, 0.14, 0.8, 0.3, 0.7, |t| mix(1500.0, 5200.0, t));
    for hz in [2150.0, 2480.0, 3020.0, 3390.0] {
        m.strike(0.08, 0.35, &[(hz, 0.5, 1.0), (hz * 1.71, 0.3, 0.5)]);
    }
    m.room(0.4, 0.6).finish(0.8)
}

fn brazier_light() -> Vec<f32> {
    let mut m = Mix::new(1.5, 38);
    m.rush(0.0, 0.7, 1.0, 0.9, 0.18, |t| 190.0 + 520.0 * (t * PI).sin());
    m.rush(0.2, 1.25, 0.35, 0.8, 0.2, |t| {
        260.0 + 70.0 * (t * 43.0).sin()
    });
    m.scatter(34, 0.1, 1.45, 0.45, |m, at, level| {
        let hz = m.between(1400.0, 4200.0);
        m.click(at, level, hz, 0.005);
    });
    m.room(0.35, 0.5).finish(0.65)
}

fn prize() -> Vec<f32> {
    let mut m = Mix::new(1.1, 39);
    for (index, hz) in [587.3, 740.0, 880.0, 1174.7].into_iter().enumerate() {
        m.strike(
            index as f32 * 0.075,
            0.7,
            &[(hz, 0.9, 1.0), (hz * 2.0, 0.5, 0.35), (hz * 2.76, 0.3, 0.2)],
        );
    }
    m.room(0.4, 0.8).finish(0.5)
}

fn drip() -> Vec<f32> {
    let mut m = Mix::new(0.2, 40);
    m.click(0.0, 0.25, 3000.0, 0.004);
    m.bubble(0.012, 1.0, 1050.0);
    m.bubble(0.05, 0.35, 1720.0);
    m.room(0.9, 1.3).finish(0.4)
}

/// Bubbles that come faster, before a worm rises.
fn ripple() -> Vec<f32> {
    let mut m = Mix::new(1.05, 43);
    m.bubbles(10, 0.0, 0.5, 0.6, 300.0, 700.0);
    m.bubbles(34, 0.35, 0.95, 1.0, 260.0, 1100.0);
    m.rush(0.1, 0.9, 0.35, 0.6, 0.8, |t| mix(160.0, 340.0, t));
    m.room(0.6, 0.8).finish(0.7)
}

fn water_hit() -> Vec<f32> {
    let mut m = Mix::new(0.6, 44);
    m.click(0.0, 0.8, 2600.0, 0.02);
    m.rush(0.0, 0.32, 1.0, 1.1, 0.06, |t| mix(2600.0, 900.0, t));
    m.bubbles(14, 0.03, 0.5, 0.6, 420.0, 1700.0);
    m.room(0.6, 0.8).finish(0.6)
}

fn sewer_air() -> Vec<f32> {
    let mut m = Mix::new(9.0, 41);
    let (mut deep, mut stream) = (Band::default(), Band::default());
    m.add(0.0, 9.0, |t, noise| {
        let drift = 0.75 + 0.25 * (t * 5.0 * TAU).sin();
        deep.pass(noise, 95.0, 0.8) * 1.6 * drift + stream.pass(noise, 780.0, 0.7) * 0.12
    });
    m.bubbles(260, 0.0, 8.8, 0.05, 380.0, 1900.0);
    m.seamless(1.0).leveled(0.3)
}

fn dungeon_air() -> Vec<f32> {
    let mut m = Mix::new(9.0, 42);
    let (mut deep, mut whine) = (Band::default(), Band::default());
    m.add(0.0, 9.0, |t, noise| {
        let gust = 0.6 + 0.4 * (t * 3.0 * TAU).sin();
        let howl = 330.0 + 90.0 * (t * 4.0 * TAU).sin();
        deep.pass(noise, 130.0, 0.9) * 1.4 + whine.pass(noise, howl, 0.05) * 1.8 * gust
    });
    m.seamless(1.0).leveled(0.28)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    #[test]
    fn every_sound_is_audible_and_ends_quietly() {
        for sound in &SOUNDS {
            let (name, samples) = (sound.name, (sound.make)());
            let peak = samples.iter().fold(0.0_f32, |most, s| most.max(s.abs()));
            assert!(samples.iter().all(|s| s.is_finite()), "{name}");
            assert!((0.25..=0.99).contains(&peak), "{name} peaks at {peak}");
            let last = samples[samples.len() - 1];
            if sound.repeats {
                assert!(samples.len() >= 8 * wav::RATE as usize, "{name}");
                let step = (last - samples[0]).abs();
                assert!(step < 0.05, "{name} jumps by {step} when it repeats");
            } else {
                assert!(last.abs() < 0.001, "{name} ends at {last}");
            }
        }
    }

    /// The names and lengths of the clips in a model.
    pub(crate) fn clips(model: &str) -> Vec<(String, f64)> {
        let path = format!("{}/assets/{model}.glb", env!("CARGO_MANIFEST_DIR"));
        let file = std::fs::read(path).unwrap();
        let size = u32::from_le_bytes(file[12..16].try_into().unwrap()) as usize;
        let json: serde_json::Value = serde_json::from_slice(&file[20..20 + size]).unwrap();
        let end = |sampler: &serde_json::Value| {
            let times = sampler["input"].as_u64().unwrap() as usize;
            json["accessors"][times]["max"][0].as_f64().unwrap()
        };
        let animations = json["animations"].as_array().unwrap();
        let read = animations.iter().map(|clip| {
            let samplers = clip["samplers"].as_array().unwrap();
            let long = samplers.iter().map(end).fold(0.0, f64::max);
            (clip["name"].as_str().unwrap().to_owned(), long)
        });
        read.collect()
    }

    #[test]
    fn every_cue_names_a_sound_and_a_moment_of_a_clip() {
        for cue @ (model, clip, at, name) in CUES {
            assert!(SOUNDS.iter().any(|sound| sound.name == name), "{cue:?}");
            let clips = clips(model);
            let found = clips.iter().find(|(name, _)| name == clip);
            assert!(
                found.is_some_and(|(_, long)| f64::from(at) < *long),
                "{cue:?}"
            );
        }
    }
}
