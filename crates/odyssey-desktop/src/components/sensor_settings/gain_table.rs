//! The PAJ sensor's gains as the dropdown lists them.

use odyssey_protocol::paj7025::Gain;

/// The text of every gain, from the lowest to the highest.
pub(super) fn gain_labels() -> impl Iterator<Item = String> {
    Gain::all().map(|gain| format!("{:.4}", gain.factor()))
}

/// Which gain of the list a register pair selects. 2x and 4x have two pairs each.
///
/// An unknown pair gives `None` instead of a different gain that would be silently written back
/// on save.
pub(super) fn gain_index_from_reg(b_global: u8, b_ggh: u8) -> Option<usize> {
    // The sensor has no coarse gain at 1, the same as at 0.
    let coarse = if b_ggh == 1 { 0 } else { b_ggh };
    let gain = Gain::from_registers(b_global, coarse)?;
    Gain::all().position(|listed| listed.sixteenths() == gain.sixteenths())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn supported_gains_and_boundary_aliases_decode_without_clamping() {
        for (index, gain) in Gain::all().enumerate() {
            let (b_global, b_ggh) = gain.registers();
            assert_eq!(gain_index_from_reg(b_global, b_ggh), Some(index));
        }
        assert_eq!(gain_index_from_reg(16, 0), Some(16));
        assert_eq!(gain_index_from_reg(16, 2), Some(32));
        assert_eq!(gain_index_from_reg(17, 3), None);
        assert_eq!(gain_index_from_reg(255, 0), None);
        assert_eq!(gain_index_from_reg(0, 1), Some(0));
        assert_eq!(gain_index_from_reg(0, 4), None);
    }

    #[test]
    fn a_gain_reads_as_its_factor() {
        let labels: Vec<_> = gain_labels().collect();
        assert_eq!(labels[..2], ["1.0000", "1.0625"]);
        assert_eq!((&*labels[16], &*labels[48]), ("2.0000", "8.0000"));
    }
}
