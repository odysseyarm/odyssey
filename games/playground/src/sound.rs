//! Sound effects, each synthesized when it first plays, so the game ships no audio files.

use std::f32::consts::TAU;

use bevy::audio::Volume;
use bevy::platform::collections::HashMap;
use bevy::prelude::*;

use crate::settings::Settings;
use crate::wav::{RATE, encode};

#[derive(Message, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Sound {
    Shot,
    Hit,
    /// A hit off the water.
    Skip,
    Splash,
    Select,
    Tick,
    Start,
    Finish,
    /// A trap throws a clay.
    Throw,
    /// A clay breaks.
    Break,
}

impl Sound {
    fn make(self) -> AudioSource {
        let bell = |t: f32, hz: f32| {
            ((t * hz * TAU).sin() + 0.4 * (t * hz * 2.76 * TAU).sin()) * (-7.0 * t).exp()
        };
        match self {
            Self::Shot => wav(0.25, |t, n| {
                n * (-38.0 * t).exp() * 0.8 + (t * 95.0 * TAU).sin() * (-22.0 * t).exp() * 0.7
            }),
            Self::Hit => wav(0.5, |t, _| bell(t, 880.0) * 0.5),
            Self::Skip => wav(0.8, |t, _| {
                (bell(t, 880.0) + bell((t - 0.09).max(0.0), 1318.5)) * 0.4
            }),
            Self::Splash => wav(0.35, |t, n| {
                n * (-11.0 * t).exp() * (1.0 - (-60.0 * t).exp()) * 0.35
            }),
            Self::Select => wav(0.12, |t, _| {
                (t * 620.0 * TAU).sin() * (-30.0 * t).exp() * 0.5
            }),
            Self::Tick => wav(0.15, |t, _| {
                (t * 440.0 * TAU).sin() * (-20.0 * t).exp() * 0.5
            }),
            Self::Start => wav(0.5, |t, _| bell(t, 660.0) * 0.6),
            Self::Finish => wav(1.4, |t, _| {
                [523.3, 659.3, 784.0]
                    .iter()
                    .enumerate()
                    .fold(0.0, |sum, (i, hz)| {
                        let at = t - 0.14 * i as f32;
                        sum + if at > 0.0 { bell(at, *hz) * 0.3 } else { 0.0 }
                    })
            }),
            Self::Throw => wav(0.35, |t, n| {
                let arm = (t * (180.0 + 500.0 * t) * TAU).sin() * (-14.0 * t).exp() * 0.5;
                arm + n * (-45.0 * t).exp() * 0.4
            }),
            Self::Break => wav(0.4, |t, n| {
                let crack = n * (-30.0 * t).exp() * 0.7;
                let pieces = (t * 2_900.0 * TAU).sin() * (t * 41.0 * TAU).sin().abs();
                crack + pieces * (-13.0 * t).exp() * 0.25
            }),
        }
    }
}

pub(crate) struct SoundPlugin;

impl Plugin for SoundPlugin {
    fn build(&self, app: &mut App) {
        app.add_message::<Sound>().add_systems(PostUpdate, play);
    }
}

fn play(
    mut commands: Commands,
    mut made: Local<HashMap<Sound, Handle<AudioSource>>>,
    mut sources: ResMut<Assets<AudioSource>>,
    settings: Res<Settings>,
    mut sounds: MessageReader<Sound>,
) {
    for sound in sounds.read() {
        let source = made
            .entry(*sound)
            .or_insert_with(|| sources.add(sound.make()));
        let volume = Volume::Linear(settings.loudness());
        commands.spawn((
            AudioPlayer::new(source.clone()),
            PlaybackSettings::DESPAWN.with_volume(volume),
        ));
    }
}

/// `wave` gives the sample at a time in seconds and gets white noise to shape.
fn wav(seconds: f32, wave: impl Fn(f32, f32) -> f32) -> AudioSource {
    let mut random = 0x2545_f491_u32;
    encode((0..(seconds * RATE as f32) as u32).map(|i| {
        random ^= random << 13;
        random ^= random >> 17;
        random ^= random << 5;
        let noise = random as f32 / u32::MAX as f32 * 2.0 - 1.0;
        wave(i as f32 / RATE as f32, noise)
    }))
}
