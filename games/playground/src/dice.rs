//! Random numbers for the rules. A round has to replay the same way from the same seed.

#[derive(Debug, Clone)]
pub(crate) struct Dice(u32);

impl Dice {
    pub(crate) const fn new(seed: u32) -> Self {
        // Xorshift needs an odd start, and seeds next to each other would begin alike.
        Self(seed.wrapping_mul(0x9e37_79b9) | 1)
    }

    /// Starts from the seed itself, as Skim and the steel targets always have, so that a seed still
    /// gives the same targets. Seeds next to each other begin alike.
    pub(crate) const fn unmixed(seed: u32) -> Self {
        Self(seed | 1)
    }

    const fn next(&mut self) -> u32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 17;
        self.0 ^= self.0 << 5;
        self.0
    }

    /// A number from 0 up to `sides`.
    pub(crate) const fn roll(&mut self, sides: u32) -> u32 {
        self.next() % sides
    }

    /// A number from 0 up to 1.
    pub(crate) const fn unit(&mut self) -> f32 {
        (self.next() >> 8) as f32 / 16_777_216.0
    }

    pub(crate) fn shuffle<T>(&mut self, items: &mut [T]) {
        for last in (1..items.len()).rev() {
            items.swap(last, self.roll(last as u32 + 1) as usize);
        }
    }
}
