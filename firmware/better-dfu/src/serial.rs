//! The USB serial number of a board.

/// Letters used for the hexadecimal digits of a serial number.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Digits {
    /// `a` to `f`.
    Lowercase,
    /// `A` to `F`.
    Uppercase,
}

/// Writes a chip id to `buf` as hexadecimal digits, two for each byte.
///
/// A host finds a board again by this text when the board restarts from its application into DFU
/// mode and back, so both have to pass the same bytes and digits.
#[inline]
pub fn serial_number<const BYTES: usize, const LEN: usize>(
    id: [u8; BYTES],
    digits: Digits,
    buf: &mut [u8; LEN],
) -> &str {
    const { core::assert!(LEN == 2 * BYTES) };
    let digits = match digits {
        Digits::Lowercase => b"0123456789abcdef",
        Digits::Uppercase => b"0123456789ABCDEF",
    };
    for (i, byte) in id.into_iter().enumerate() {
        buf[i * 2] = digits[usize::from(byte >> 4)];
        buf[i * 2 + 1] = digits[usize::from(byte & 0xf)];
    }
    #[expect(
        unsafe_code,
        reason = "checking the digits written above would only cost flash in a bootloader"
    )]
    // SAFETY: the loop filled all of `buf` with ASCII digits.
    unsafe {
        core::str::from_utf8_unchecked(buf)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Hosts know the boards in the field by these texts: uppercase digits for a dongle, lowercase
    /// ones for a tracker.
    #[test]
    fn serial_numbers_keep_their_text() {
        let id = [0x01, 0x23, 0x45, 0x67, 0x89, 0xab, 0xcd, 0xef];
        let short = [0x01, 0x23, 0x45, 0x67, 0x89, 0xab];
        assert_eq!(
            serial_number(id, Digits::Uppercase, &mut [0; 16]),
            "0123456789ABCDEF"
        );
        assert_eq!(
            serial_number(short, Digits::Lowercase, &mut [0; 12]),
            "0123456789ab"
        );
    }
}
