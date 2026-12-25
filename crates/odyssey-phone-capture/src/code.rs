//! A calibration as a short code to type, for a phone that can't reach the computer at all.
//!
//! The code is [`LENGTH`] letters and digits without I, L, O and U, which are easy to mistake. To
//! be this short, it leaves out whatever the computer knows: how big the picture is, that the
//! markers sit close around it, and that it finds their order itself. What is left says which of
//! many small boxes around the picture each marker is in. The boxes are as small as the length
//! allows, usually 2 to 4 mm across the screen and twice that away from the glass. In simulations
//! that moves the aim by 0.7 mm typically, and by less than 2 mm in 95 of 100 cases.
//!
//! A checksum covers the positions and the picture's size, because positions measured for
//! another size would be wrong. It catches every wrong character and every two neighbors that
//! are swapped.

use nalgebra::Point3;

use crate::MARKERS;
use crate::invite::hundredths;

/// Characters in a code, without the spaces.
pub const LENGTH: usize = 20;
/// Characters between two spaces.
const GROUP: usize = 5;
/// Crockford's Base32.
const ALPHABET: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
const BITS_PER_CHARACTER: usize = 5;
/// The first bit is 0. A newer format has a 1 there, and may be longer or shorter.
const NEWER_BITS: usize = 1;
const CHECK_BITS: usize = 10;
const VALUE_BITS: usize = LENGTH * BITS_PER_CHARACTER - NEWER_BITS - CHECK_BITS;

/// How many times deeper than wide a box is. A marker's distance from the glass matters less.
const DEEPER: u32 = 2;
/// How far from the glass a marker can be, in hundredths of a millimeter.
const DEPTH: u32 = 6_000;
/// How far outside the picture markers are looked for: this much, or this share of its height.
const BAND: u32 = 12_000;
const BAND_SHARE: f64 = 0.15;
/// A light this far inside the picture's edge still counts as next to it.
const INSIDE: i64 = 500;
/// Widths of the narrower bands that all six markers often fit in, which allow smaller boxes.
const BANDS: [u32; 2] = [6_400, 3_200];
const DEPTHS: [u32; 1] = [2_400];

/// Why a typed code gives no calibration.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum CodeError {
    #[error("{0} characters instead of {LENGTH}")]
    Length(usize),
    #[error("{0:?} is never part of a code")]
    Character(char),
    #[error("a code of a newer version")]
    Newer,
    #[error("the checksum doesn't fit")]
    Mismatch,
}

/// The code for `markers_m` around a picture of `size_m`, in groups with spaces between them.
/// `None` if a marker is farther from the picture than one can be.
pub fn encode(size_m: [f64; 2], markers_m: &[Point3<f64>; MARKERS]) -> Option<String> {
    let markers = markers_m.map(|m| [m.x, m.y, m.z].map(|v| (v * 1e5).round() as i64));
    let layouts = Layout::all(size_m);
    let share = share(layouts.len());
    let (index, boxes, cells) = layouts
        .iter()
        .enumerate()
        .filter_map(|(index, layout)| {
            let boxes = Boxes::new(layout, share);
            let mut cells = [0; MARKERS];
            for (cell, marker) in cells.iter_mut().zip(markers) {
                *cell = boxes.cell(marker)?;
            }
            Some((index, boxes, cells))
        })
        .min_by_key(|(_, boxes, _)| boxes.step)?;
    debug_assert!(boxes.arrangements() <= share, "the boxes were made to fit");

    let mut bits = Bits::default();
    bits.push(0, NEWER_BITS);
    bits.push(index as u128 * share + rank(cells), VALUE_BITS);
    bits.push(checksum(&bits, size_m).into(), CHECK_BITS);
    let mut code = String::new();
    for (i, character) in bits.0.chunks(BITS_PER_CHARACTER).enumerate() {
        if i > 0 && i % GROUP == 0 {
            code.push(' ');
        }
        code.push(char::from(ALPHABET[number(character) as usize]));
    }
    Some(code)
}

/// The markers that `text` holds for a picture of `size_m`, in no particular order. Spaces,
/// hyphens and lowercase letters are fine, and so are the letters that look like a digit.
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
    if bits.0.first() == Some(&true) {
        return Err(CodeError::Newer);
    }
    if length != LENGTH {
        return Err(CodeError::Length(length));
    }
    let check = number(&bits.0.split_off(NEWER_BITS + VALUE_BITS));
    if check != u128::from(checksum(&bits, size_m)) {
        return Err(CodeError::Mismatch);
    }
    let value = number(&bits.0[NEWER_BITS..]);
    let layouts = Layout::all(size_m);
    let share = share(layouts.len());
    let layout = usize::try_from(value / share).ok();
    let layout = layout.and_then(|i| layouts.get(i));
    let boxes = Boxes::new(layout.ok_or(CodeError::Mismatch)?, share);
    let rank = value % share;
    if rank >= boxes.arrangements() {
        return Err(CodeError::Mismatch);
    }
    Ok(unrank(rank, boxes.count()).map(|cell| boxes.center(cell)))
}

/// Where all six markers are, roughly. The code names one of these first.
#[derive(Debug, Clone, Copy)]
struct Layout {
    size: [u32; 2],
    sides: Sides,
    /// How far outside the picture the markers begin, and how much farther they reach.
    band: [u32; 2],
    /// The same for their distance from the glass, counted from [`DEPTH`] behind it.
    depth: [u32; 2],
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Sides {
    AboveAndBelow,
    LeftAndRight,
    All,
}

impl Layout {
    fn all(size_m: [f64; 2]) -> Vec<Self> {
        let size = size_m.map(hundredths);
        let widest = BAND.max((BAND_SHARE * f64::from(size[1])).ceil() as u32);
        let mut all = Vec::new();
        for sides in [Sides::AboveAndBelow, Sides::LeftAndRight, Sides::All] {
            for band in windows(widest, &BANDS) {
                for depth in windows(2 * DEPTH, &DEPTHS) {
                    all.push(Self {
                        size,
                        sides,
                        band,
                        depth,
                    });
                }
            }
        }
        all
    }
}

/// The start and width of overlapping windows of each of `widths`, and of all of `whole`.
fn windows(whole: u32, widths: &[u32]) -> Vec<[u32; 2]> {
    let mut windows = vec![[0, whole]];
    for &width in widths.iter().filter(|width| **width < whole) {
        let last = whole - width;
        let count = last.div_ceil(width / 2);
        windows.extend((0..=count).map(|i| [(i * width / 2).min(last), width]));
    }
    windows
}

/// The boxes that a marker can be in: rows along each side, one behind the other.
#[derive(Debug)]
struct Boxes {
    layout: Layout,
    /// The most a box may be wide.
    step: u32,
}

/// The strip along one side of the picture.
#[derive(Debug, Clone, Copy)]
struct Strip {
    /// Whether the strip runs along the top or bottom.
    across: bool,
    /// Whether it is at the right or bottom.
    far: bool,
    /// Where it starts along that side, and how long it is.
    start: i64,
    length: u32,
}

impl Boxes {
    /// The smallest boxes whose arrangements all fit into `share` numbers.
    fn new(layout: &Layout, share: u128) -> Self {
        // One box as big as a room always fits.
        let [mut too_small, mut fits]: [u32; 2] = [0, 1 << 24];
        while fits - too_small > 1 {
            let step = too_small.midpoint(fits);
            let boxes = Self {
                layout: *layout,
                step,
            };
            if boxes.arrangements() <= share {
                fits = step;
            } else {
                too_small = step;
            }
        }
        Self {
            layout: *layout,
            step: fits,
        }
    }

    fn strips(&self) -> Vec<Strip> {
        let [width, height] = self.layout.size;
        let [start, reach] = self.layout.band;
        let out = start + reach;
        let mut strips = Vec::new();
        for (across, side) in [(true, width), (false, height)] {
            let corners = match (self.layout.sides, across) {
                (Sides::AboveAndBelow, false) | (Sides::LeftAndRight, true) => continue,
                // The strips above and below have the corners.
                (Sides::All, false) => 0,
                _ => out,
            };
            strips.extend([false, true].map(|far| Strip {
                across,
                far,
                start: -i64::from(corners),
                length: side + 2 * corners,
            }));
        }
        strips
    }

    /// How many boxes there are along `strip`, away from the picture and away from the glass.
    fn counts(&self, strip: &Strip) -> [u64; 3] {
        let [_, band] = self.layout.band;
        let [_, depth] = self.layout.depth;
        [
            strip.length.div_ceil(self.step),
            band.div_ceil(self.step),
            depth.div_ceil(DEEPER * self.step),
        ]
        .map(u64::from)
    }

    fn count(&self) -> u64 {
        let strips = self.strips();
        strips
            .iter()
            .map(|strip| self.counts(strip).iter().product::<u64>())
            .sum()
    }

    /// In how many ways six markers can be in the boxes, in any order.
    fn arrangements(&self) -> u128 {
        let count = u128::from(self.count());
        // More would not fit into the number, and is too many anyway.
        if count >> 20 > 0 {
            return u128::MAX;
        }
        choose(count + MARKERS as u128 - 1, MARKERS)
    }

    /// The box that `marker` is in, in hundredths of a millimeter.
    fn cell(&self, [x, y, z]: [i64; 3]) -> Option<u64> {
        let [width, height] = self.layout.size.map(i64::from);
        let mut first = 0;
        for strip in self.strips() {
            let (along, out) = match (strip.across, strip.far) {
                (true, false) => (x, -y),
                (true, true) => (x, y - height),
                (false, false) => (y, -x),
                (false, true) => (y, x - width),
            };
            let counts = self.counts(&strip);
            let out = if (-INSIDE..0).contains(&out) { 0 } else { out };
            let [band, reach] = self.layout.band;
            let [depth, thick] = self.layout.depth;
            let places = [
                place(along - strip.start, strip.length, counts[0]),
                place(out - i64::from(band), reach, counts[1]),
                place(z + i64::from(DEPTH) - i64::from(depth), thick, counts[2]),
            ];
            if let [Some(a), Some(b), Some(c)] = places {
                return Some(first + (a * counts[1] + b) * counts[2] + c);
            }
            first += counts.iter().product::<u64>();
        }
        None
    }

    /// The middle of box `cell`, in meters.
    fn center(&self, mut cell: u64) -> Point3<f64> {
        let [width, height] = self.layout.size.map(f64::from);
        let strips = self.strips();
        for strip in &strips {
            let counts = self.counts(strip);
            let here = counts.iter().product::<u64>();
            if cell >= here {
                cell -= here;
                continue;
            }
            let middle = |i: u64, length: u32, count: u64| {
                (i as f64 + 0.5) / count as f64 * f64::from(length)
            };
            let [band, reach] = self.layout.band;
            let [depth, thick] = self.layout.depth;
            let (row, column) = (cell / counts[2], cell % counts[2]);
            let along = strip.start as f64 + middle(row / counts[1], strip.length, counts[0]);
            let out = f64::from(band) + middle(row % counts[1], reach, counts[1]);
            let z = f64::from(depth) + middle(column, thick, counts[2]) - f64::from(DEPTH);
            let (x, y) = match (strip.across, strip.far) {
                (true, false) => (along, -out),
                (true, true) => (along, height + out),
                (false, false) => (-out, along),
                (false, true) => (width + out, along),
            };
            return Point3::new(x, y, z) / 1e5;
        }
        unreachable!("only cells below the count are asked for")
    }
}

/// Which of `count` equal parts of `length` has `at`.
fn place(at: i64, length: u32, count: u64) -> Option<u64> {
    let at = u64::try_from(at).ok()?;
    let length = u64::from(length);
    (at <= length).then(|| (at * count / length).min(count - 1))
}

/// How many numbers each layout gets.
fn share(layouts: usize) -> u128 {
    (1 << VALUE_BITS) / layouts as u128
}

/// `n` over `k`, for `n` up to a few million.
fn choose(n: u128, k: usize) -> u128 {
    (0..k as u128).fold(1, |product, i| product * n.saturating_sub(i) / (i + 1))
}

/// The number of an arrangement among all of them (the combinatorial number system). Two markers
/// may share a box.
fn rank(mut cells: [u64; MARKERS]) -> u128 {
    cells.sort_unstable();
    let numbered = cells.iter().enumerate();
    numbered
        .map(|(i, cell)| choose(u128::from(*cell) + i as u128, i + 1))
        .sum()
}

/// The arrangement that [`rank`] gave `rank`, out of `count` boxes.
fn unrank(mut rank: u128, count: u64) -> [u64; MARKERS] {
    let mut cells = [0; MARKERS];
    let mut below = count;
    for (i, cell) in cells.iter_mut().enumerate().rev() {
        // The last box whose arrangements come before `rank`.
        let [mut low, mut high] = [0, below];
        while high - low > 1 {
            let middle = low.midpoint(high);
            if choose(u128::from(middle) + i as u128, i + 1) <= rank {
                low = middle;
            } else {
                high = middle;
            }
        }
        *cell = low;
        below = low + 1;
        rank -= choose(u128::from(low) + i as u128, i + 1);
    }
    cells
}

fn value_of(character: char) -> Option<u128> {
    let character = match character.to_ascii_uppercase() {
        'O' => '0',
        'I' | 'L' => '1',
        other => other,
    };
    let place = ALPHABET.iter().position(|a| char::from(*a) == character)?;
    Some(place as u128)
}

#[derive(Debug, Default)]
struct Bits(Vec<bool>);

impl Bits {
    /// Adds the lowest `size` bits of `value`, the highest of them first.
    fn push(&mut self, value: u128, size: usize) {
        self.0
            .extend((0..size).rev().map(|bit| value >> bit & 1 == 1));
    }
}

fn number(bits: &[bool]) -> u128 {
    bits.iter()
        .fold(0, |value, bit| value << 1 | u128::from(*bit))
}

/// CRC-10 of the picture's size and the content.
fn checksum(content: &Bits, size_m: [f64; 2]) -> u16 {
    const POLYNOMIAL: u16 = 0x233;
    let mut all = Bits::default();
    for side in size_m {
        all.push(hundredths(side).into(), 24);
    }
    all.0.extend(&content.0);
    let mask = (1 << CHECK_BITS) - 1;
    all.0.iter().fold(mask, |sum, bit| {
        let carry = (sum >> (CHECK_BITS - 1) == 1) != *bit;
        (sum << 1 ^ if carry { POLYNOMIAL } else { 0 }) & mask
    })
}

#[cfg(test)]
mod tests;
