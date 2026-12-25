//! Sounds that are computed instead of loaded.

use bevy::audio::AudioSource;

pub(crate) const RATE: u32 = 44_100;

/// A mono WAV file with 16 bits per sample. Samples outside -1 to 1 are cut off.
pub(crate) fn encode(samples: impl ExactSizeIterator<Item = f32>) -> AudioSource {
    let size = samples.len() as u32 * 2;
    let mut bytes = Vec::with_capacity(44 + size as usize);
    bytes.extend(b"RIFF");
    bytes.extend((36 + size).to_le_bytes());
    bytes.extend(b"WAVEfmt ");
    bytes.extend(16u32.to_le_bytes());
    bytes.extend([1, 0, 1, 0]);
    bytes.extend(RATE.to_le_bytes());
    bytes.extend((RATE * 2).to_le_bytes());
    bytes.extend([2, 0, 16, 0]);
    bytes.extend(b"data");
    bytes.extend(size.to_le_bytes());
    for sample in samples {
        let sample = sample.clamp(-1.0, 1.0) * f32::from(i16::MAX);
        bytes.extend((sample as i16).to_le_bytes());
    }
    AudioSource {
        bytes: bytes.into(),
    }
}
