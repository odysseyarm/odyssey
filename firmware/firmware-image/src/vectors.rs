/// Returns whether the stack pointer and reset vector of an image that runs at `active` can be
/// booted.
///
/// Rejects erased or truncated vectors, a stack pointer that is not aligned to 8 bytes, non-Thumb
/// entry points, and addresses outside the image or RAM.
// Inlined, so that a bootloader compiles to the same instructions as with its own copy.
#[inline]
pub fn valid_vectors(
    sp: u32,
    reset: u32,
    active: core::ops::Range<u32>,
    ram: core::ops::Range<u32>,
) -> bool {
    let Some(first_instruction) = active.start.checked_add(8) else {
        return false;
    };
    sp > ram.start
        && sp <= ram.end
        && sp % 8 == 0
        && reset & 1 != 0
        && reset & !1 >= first_instruction
        && reset & !1 < active.end
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vector_bounds_reject_missing_and_unbootable_app() {
        let valid = |sp, pc| valid_vectors(sp, pc, 0x11000..0x48000, 0x2000_0000..0x2002_0000);
        assert!(valid(0x2002_0000, 0x11009));
        for (sp, pc) in [
            (u32::MAX, u32::MAX),
            (0x2002_0008, 0x11009),
            (0x2000_0000, 0x11009),
            (0x2001_0004, 0x11009),
            (0x2001_0000, 0x11008),
            (0x2001_0000, 0x11001),
            (0x2001_0000, 0x48001),
        ] {
            assert!(!valid(sp, pc), "sp={sp:#x}, pc={pc:#x}");
        }
        assert!(!valid_vectors(
            0x2002_0000,
            0x11009,
            u32::MAX..u32::MAX,
            0x2000_0000..0x2002_0000
        ));
    }
}
