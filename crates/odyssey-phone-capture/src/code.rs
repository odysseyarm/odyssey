//! A calibration as a code to type, for a phone that can't reach the computer.
//!
//! The code is [`LENGTH`] letters and digits without I, L, O and U, which are easy to mistake.
//! It holds the format's version, each marker's position and a checksum. The checksum also covers
//! the picture's size, because positions measured for another size would be wrong.

use nalgebra::Point3;

use crate::MARKERS;
use crate::invite::{VERSION, hundredths};

/// Characters in a code, without the spaces.
pub const LENGTH: usize = 45;
/// Characters between two spaces.
const GROUP: usize = 5;
/// Crockford's Base32.
const ALPHABET: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
const BITS_PER_CHARACTER: usize = 5;

/// Bits for a marker's position across, down and away from the glass.
const BITS: [usize; 3] = [13, 13, 8];
/// How far from the glass a marker can be, in meters. The solver allows 6 cm.
const DEPTH_M: f64 = 0.064;
const CHECK_BITS: usize = 16;

/// Why a typed code gives no calibration.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum CodeError {
    #[error("{0} characters instead of {LENGTH}")]
    Length(usize),
    #[error("{0:?} is never part of a code")]
    Character(char),
    #[error("a code of the newer version {0}")]
    Newer(u8),
    #[error("the checksum doesn't fit")]
    Mismatch,
}

/// What a position on each axis can be, in meters: from the top left corner of the picture to the
/// markers around it.
fn ranges(size_m: [f64; 2]) -> [(f64, f64); 3] {
    // Markers are looked for within 12 cm or 0.15 screen heights of the picture.
    let around = 0.2 + 0.2 * size_m[1];
    let [width, height] = size_m;
    [
        (-around, width + around),
        (-around, height + around),
        (-DEPTH_M, DEPTH_M),
    ]
}

/// The code for `markers_m` around a picture of `size_m`, in groups with spaces between them.
/// `None` if a marker is farther from the picture than one can be.
pub fn encode(size_m: [f64; 2], markers_m: &[Point3<f64>; MARKERS]) -> Option<String> {
    let mut bits = Bits::default();
    bits.push(VERSION.into(), BITS_PER_CHARACTER);
    for marker in markers_m {
        for ((value, (low, high)), size) in marker.iter().zip(ranges(size_m)).zip(BITS) {
            let share = (value - low) / (high - low);
            if !(0.0..=1.0).contains(&share) {
                return None;
            }
            bits.push((share * steps(size)).round() as u32, size);
        }
    }
    let check = checksum(&bits, size_m);
    bits.push(check.into(), CHECK_BITS);
    let characters = bits.0.chunks(BITS_PER_CHARACTER).map(|character| {
        let value = character
            .iter()
            .fold(0, |value, bit| value << 1 | usize::from(*bit));
        char::from(ALPHABET[value])
    });
    let mut code = String::new();
    for (i, character) in characters.enumerate() {
        if i > 0 && i % GROUP == 0 {
            code.push(' ');
        }
        code.push(character);
    }
    Some(code)
}

/// The markers that `text` holds for a picture of `size_m`. Spaces, hyphens and lowercase letters
/// are fine, and so are the letters that look like a digit.
///
/// # Errors
///
/// Returns [`CodeError`] when the text is not a code for this screen.
pub fn decode(size_m: [f64; 2], text: &str) -> Result<[Point3<f64>; MARKERS], CodeError> {
    let mut bits = Bits::default();
    let mut length = 0;
    let mut wrong = None;
    for character in text.chars() {
        if character.is_whitespace() || matches!(character, '-' | '\u{2013}' | '\u{2014}') {
            continue;
        }
        length += 1;
        match value_of(character) {
            Some(value) => bits.push(value, BITS_PER_CHARACTER),
            None => wrong = wrong.or(Some(character)),
        }
    }
    if let Some(character) = wrong {
        return Err(CodeError::Character(character));
    }
    // The first character alone tells the version, whatever a newer code holds after it.
    let mut reader = bits.0.iter();
    let version = read(&mut reader, BITS_PER_CHARACTER) as u8;
    if length > 0 && version > VERSION {
        return Err(CodeError::Newer(version));
    }
    if length != LENGTH {
        return Err(CodeError::Length(length));
    }
    let content = Bits(bits.0[..bits.0.len() - CHECK_BITS].to_vec());
    let ranges = ranges(size_m);
    let markers = std::array::from_fn(|_| {
        Point3::from(std::array::from_fn(|axis| {
            let (low, high) = ranges[axis];
            let step = (high - low) / steps(BITS[axis]);
            low + f64::from(read(&mut reader, BITS[axis])) * step
        }))
    });
    let check = read(&mut reader, CHECK_BITS);
    if version != VERSION || check != u32::from(checksum(&content, size_m)) {
        return Err(CodeError::Mismatch);
    }
    Ok(markers)
}

fn steps(bits: usize) -> f64 {
    f64::from((1_u32 << bits) - 1)
}

fn value_of(character: char) -> Option<u32> {
    let character = match character.to_ascii_uppercase() {
        'O' => '0',
        'I' | 'L' => '1',
        other => other,
    };
    let place = ALPHABET.iter().position(|a| char::from(*a) == character)?;
    Some(place as u32)
}

#[derive(Debug, Default)]
struct Bits(Vec<bool>);

impl Bits {
    /// Adds the lowest `size` bits of `value`, the highest of them first.
    fn push(&mut self, value: u32, size: usize) {
        self.0
            .extend((0..size).rev().map(|bit| value >> bit & 1 == 1));
    }
}

/// The next `size` bits as a number.
fn read<'a>(bits: &mut impl Iterator<Item = &'a bool>, size: usize) -> u32 {
    bits.take(size)
        .fold(0, |value, bit| value << 1 | u32::from(*bit))
}

/// CRC-16 (CCITT) of the content and the picture's size. It catches every wrong character and
/// every two neighbors that are swapped.
fn checksum(content: &Bits, size_m: [f64; 2]) -> u16 {
    let mut all = Bits(content.0.clone());
    for side in size_m {
        all.push(hundredths(side), 24);
    }
    all.0.iter().fold(u16::MAX, |sum, bit| {
        let carry = (sum >> 15 == 1) != *bit;
        sum << 1 ^ if carry { 0x1021 } else { 0 }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const SIZE_M: [f64; 2] = [1.44, 0.81];

    fn markers() -> [Point3<f64>; MARKERS] {
        [
            [0.27, -0.032, 0.004],
            [0.73, -0.045, -0.006],
            [1.16, -0.030, 0.008],
            [1.14, 0.846, -0.003],
            [0.70, 0.851, 0.010],
            [0.30, 0.842, -0.008],
        ]
        .map(Point3::from)
    }

    #[test]
    fn a_typed_code_gives_the_markers_back() {
        let code = encode(SIZE_M, &markers()).unwrap();
        assert_eq!(code.split(' ').count(), LENGTH / GROUP);
        assert_eq!(code.chars().filter(|c| *c != ' ').count(), LENGTH);
        let typed = code
            .to_lowercase()
            .replace(' ', "-")
            .replace('0', "o")
            .replace('1', "l");
        for text in [code, typed] {
            for (got, sent) in decode(SIZE_M, &text).unwrap().iter().zip(markers()) {
                assert!((got - sent).norm() < 4e-4, "{got} instead of {sent}");
            }
        }
    }

    #[test]
    fn notices_every_wrong_or_swapped_character() {
        let code: Vec<char> = encode(SIZE_M, &markers())
            .unwrap()
            .chars()
            .filter(|c| *c != ' ')
            .collect();
        for i in 0..code.len() {
            for other in ALPHABET.map(char::from) {
                let mut typed = code.clone();
                typed[i] = other;
                if typed != code {
                    decode(SIZE_M, &String::from_iter(typed)).unwrap_err();
                }
            }
            if i > 0 && code[i] != code[i - 1] {
                let mut typed = code.clone();
                typed.swap(i - 1, i);
                decode(SIZE_M, &String::from_iter(typed)).unwrap_err();
            }
        }
    }

    #[test]
    fn says_what_is_wrong_with_a_code() {
        let code = encode(SIZE_M, &markers()).unwrap();
        assert_eq!(decode(SIZE_M, ""), Err(CodeError::Length(0)));
        assert_eq!(
            decode(SIZE_M, &code[..code.len() - 1]),
            Err(CodeError::Length(LENGTH - 1))
        );
        assert_eq!(
            decode(SIZE_M, &code.replacen(' ', "?", 1)),
            Err(CodeError::Character('?'))
        );
        // For a screen of another size.
        assert_eq!(decode([1.44, 0.82], &code), Err(CodeError::Mismatch));
        // A newer format may be longer or shorter.
        let newer = format!("{}ABC", char::from(ALPHABET[usize::from(VERSION) + 1]));
        assert_eq!(decode(SIZE_M, &newer), Err(CodeError::Newer(VERSION + 1)));
        let mut far = markers();
        far[2].x = 3.0;
        assert_eq!(encode(SIZE_M, &far), None);
    }
}
