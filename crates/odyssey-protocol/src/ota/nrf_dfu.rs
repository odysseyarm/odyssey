//! Nordic Secure DFU data objects use separate control point and packet writes.
//! USB adds one byte to identify the characteristic. The values follow Nordic's
//! [Android client](https://github.com/NordicSemiconductor/Android-DFU-Library/blob/main/lib/dfu/src/main/java/no/nordicsemi/android/dfu/SecureDfuImpl.java).

/// The USB payload carries a control point write.
pub const CONTROL: u8 = 0;
/// The USB payload carries a packet write.
pub const PACKET: u8 = 1;
/// One nRF5340 flash page, in bytes.
pub const OBJECT_SIZE: usize = 4096;
/// The USB sender requests a receipt every eight packets within an object.
pub const PRN: u16 = 8;

/// Create object opcode.
pub const CREATE: u8 = 0x01;
/// Set packet receipt notification interval opcode.
pub const SET_PRN: u8 = 0x02;
/// Requests the cumulative offset and CRC-32.
pub const CHECKSUM: [u8; 1] = [0x03];
/// Finishes the current object.
pub const EXECUTE: [u8; 1] = [0x04];
/// Select object opcode.
pub const SELECT: u8 = 0x06;
/// Firmware data object type.
pub const DATA: u8 = 0x02;
/// Control point notification opcode.
pub const RESPONSE: u8 = 0x60;
/// Successful operation result code.
pub const SUCCESS: u8 = 0x01;

/// A control point notification. Select has the longest response.
pub type Reply = crate::List<u8, 15>;

/// Yields each object's starting offset, its bytes, and the image CRC through its last byte.
pub fn objects(bytes: &[u8]) -> impl Iterator<Item = (usize, &[u8], u32)> {
    let mut crc = super::Crc32::new();
    bytes
        .chunks(OBJECT_SIZE)
        .enumerate()
        .map(move |(index, data)| {
            crc.update(data);
            (index * OBJECT_SIZE, data, crc.finish())
        })
}

/// Selects firmware data rather than the init packet.
pub const fn select() -> [u8; 2] {
    [SELECT, DATA]
}

/// Opens a data object of `size` bytes.
pub const fn create(size: u32) -> [u8; 6] {
    let [a, b, c, d] = size.to_le_bytes();
    [CREATE, DATA, a, b, c, d]
}

/// Sets the packet receipt notification interval. An interval of zero disables automatic
/// receipts.
pub const fn set_prn(interval: u16) -> [u8; 3] {
    let [lo, hi] = interval.to_le_bytes();
    [SET_PRN, lo, hi]
}

fn notification(op: u8, result: u8, words: &[u32]) -> Reply {
    let mut bytes = heapless::Vec::from_slice(&[RESPONSE, op, result]).expect("header fits");
    for word in words {
        bytes
            .extend_from_slice(&word.to_le_bytes())
            .expect("at most three response words");
    }
    crate::List(bytes)
}

/// Encodes a status without a payload.
pub fn response(op: u8, result: u8) -> Reply {
    notification(op, result, &[])
}

/// Encodes a packet receipt or a checksum response. Both cover the full image prefix.
pub fn checksum(offset: u32, crc: u32) -> Reply {
    notification(CHECKSUM[0], SUCCESS, &[offset, crc])
}

/// Reports the maximum object size and the cumulative image prefix.
pub fn selected(offset: u32, crc: u32) -> Reply {
    notification(SELECT, SUCCESS, &[OBJECT_SIZE as u32, offset, crc])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nordic_data_object_wire_values() {
        assert_eq!(select(), [6, 2]);
        assert_eq!(set_prn(258), [2, 2, 1]);
        assert_eq!(create(4096), [1, 2, 0, 16, 0, 0]);
        assert_eq!(
            &*selected(4096, 0x1234_5678),
            &[0x60, 6, 1, 0, 16, 0, 0, 0, 16, 0, 0, 0x78, 0x56, 0x34, 0x12]
        );
        assert_eq!(
            &*checksum(9, 0xcbf4_3926),
            &[0x60, 3, 1, 9, 0, 0, 0, 0x26, 0x39, 0xf4, 0xcb]
        );
        assert_eq!(&*response(EXECUTE[0], SUCCESS), &[0x60, 4, 1]);
    }

    #[test]
    fn short_final_object_covers_both_pages_in_its_crc() {
        let image = [0x5a; OBJECT_SIZE + 1];
        let mut chunks = objects(&image);
        let first = &image[..OBJECT_SIZE];
        assert_eq!(chunks.next(), Some((0, first, crate::ota::crc32(first))));
        assert_eq!(
            chunks.next(),
            Some((
                OBJECT_SIZE,
                &image[OBJECT_SIZE..],
                crate::ota::crc32(&image)
            ))
        );
        assert_eq!(chunks.next(), None);
    }
}
