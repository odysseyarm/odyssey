//! Per-unit data on the manufacturing page, independent of firmware updates.
//!
//! USB reads the tagged serial in place. Only the provisioning tool interprets
//! the CBOR metadata, so its fields can grow without changing the flash reader.

use core::fmt;
use core::mem::offset_of;

use bytemuck::{Pod, Zeroable};

/// Size in bytes of the checksummed region at the start of the page.
pub const RECORD_LEN: usize = 256;
const USB_PREFIX: &str = "ODY-SN:";
const SERIAL_END: usize = USB_PREFIX.len() + 64;
const CRC: usize = RECORD_LEN - 4;
const VERSION: u8 = 1;

/// Bytes `0..75`, which firmware reads without a CBOR decoder.
#[derive(Clone, Copy, Pod, Zeroable)]
#[repr(C)]
struct Header {
    label: [u8; SERIAL_END],
    product: u8,
    version: u8,
    metadata_offset: u8,
    metadata_len: u8,
}

const PRODUCT: usize = offset_of!(Header, product);
const SCHEMA: usize = offset_of!(Header, version);
const METADATA_OFFSET: usize = offset_of!(Header, metadata_offset);
const METADATA_LEN: usize = offset_of!(Header, metadata_len);
/// Writers append fields between here and the CBOR offset without bumping [`VERSION`].
const FIXED_END: usize = size_of::<Header>();
// Moving any of these breaks records already provisioned; that needs a new VERSION.
const _: () = assert!(
    PRODUCT == 71
        && SCHEMA == 72
        && METADATA_OFFSET == 73
        && METADATA_LEN == 74
        && FIXED_END == 75
        && CRC == 252
);

fn header(bytes: &[u8; RECORD_LEN]) -> &Header {
    bytemuck::from_bytes(&bytes[..FIXED_END])
}

/// The product that may use a record.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum Product {
    Lite1 = 1,
    Marker = 2,
}

/// The factory input or flash contents failed validation.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Error(&'static str);

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.0)
    }
}

impl core::error::Error for Error {}

/// Returns the tagged USB string without decoding factory metadata.
///
/// # Errors
/// Returns [`Error`] for damaged records, foreign products, unsupported versions, and unsafe USB
/// text.
pub fn usb_serial(product: Product, bytes: &[u8; RECORD_LEN]) -> Result<&str, Error> {
    let header = header(bytes);
    let (offset, len) = (
        usize::from(header.metadata_offset),
        usize::from(header.metadata_len),
    );
    if header.version != VERSION
        || header.product != product as u8
        || offset < FIXED_END
        || len == 0
        || offset + len > CRC
        || bytes[CRC..] != crc32(&bytes[..CRC]).to_le_bytes()
    {
        return Err(Error("invalid manufacturing record, product or checksum"));
    }
    let label = core::str::from_utf8(&header.label)
        .map_err(|_| Error("invalid serial encoding"))?
        .trim_end_matches('\0');
    let serial = label
        .strip_prefix(USB_PREFIX)
        .ok_or(Error("missing serial prefix"))?;
    if !printable(serial) {
        return Err(Error("invalid serial text"));
    }
    Ok(label)
}

/// Returns the product label descriptor only for a valid record on this board.
#[cfg(all(target_arch = "arm", target_os = "none"))]
#[expect(
    unsafe_code,
    reason = "read-only page supplied by the board linker script"
)]
pub fn usb_serial_from_flash(product: Product) -> Option<&'static str> {
    unsafe extern "C" {
        static __manufacturing_start: [u8; RECORD_LEN];
    }
    // SAFETY: both maps reserve a full flash page, written only by SWD while offline.
    usb_serial(product, unsafe { &__manufacturing_start }).ok()
}

#[cfg(feature = "provisioning")]
pub use provisioning::Record;

#[cfg(feature = "provisioning")]
mod provisioning {
    use minicbor::encode::write::Cursor;
    use minicbor::{Decode, Encode};

    use super::{
        CRC, Error, FIXED_END, Header, METADATA_LEN, Product, RECORD_LEN, SERIAL_END, USB_PREFIX,
        VERSION, crc32, printable, usb_serial,
    };
    #[cfg(test)]
    use super::{METADATA_OFFSET, SCHEMA};

    #[derive(Encode, Decode)]
    #[cbor(map)]
    struct Fields<'a> {
        #[b(0)]
        revision: &'a str,
        #[b(1)]
        batch: &'a str,
        #[b(2)]
        date: &'a str,
    }

    /// A manufacturing record as stored in flash.
    ///
    /// The programmer keeps the original bytes, including unknown metadata keys.
    #[derive(Debug, Eq, PartialEq)]
    pub struct Record([u8; RECORD_LEN]);

    impl Record {
        /// Encodes a label, hardware revision, batch, and Gregorian date (`YYYY-MM-DD`).
        ///
        /// # Errors
        /// Returns [`Error`] for labels outside the production format, fields that are too
        /// long, and nonexistent dates.
        pub fn new(
            product: Product,
            serial: &str,
            revision: &str,
            batch: &str,
            date: &str,
        ) -> Result<Self, Error> {
            if !conforms(serial, SERIAL_END - USB_PREFIX.len(), false) {
                return Err(Error(
                    "invalid serial (1-64 uppercase letters, digits or hyphens)",
                ));
            }
            if !conforms(revision, 8, true) {
                return Err(Error("invalid hardware revision (1-8 characters)"));
            }
            if !conforms(batch, 16, true) {
                return Err(Error("invalid batch (1-16 characters)"));
            }
            validate_date(date)?;
            let fields = Fields {
                revision,
                batch,
                date,
            };
            let mut bytes = [0; RECORD_LEN];
            let header: &mut Header = bytemuck::from_bytes_mut(&mut bytes[..FIXED_END]);
            header.label[..USB_PREFIX.len()].copy_from_slice(USB_PREFIX.as_bytes());
            header.label[USB_PREFIX.len()..USB_PREFIX.len() + serial.len()]
                .copy_from_slice(serial.as_bytes());
            header.product = product as u8;
            header.version = VERSION;
            header.metadata_offset = FIXED_END as u8;
            let mut body = Cursor::new(&mut bytes[FIXED_END..CRC]);
            minicbor::encode(fields, &mut body)
                .map_err(|_| Error("manufacturing metadata too large"))?;
            bytes[METADATA_LEN] = body.position() as u8;
            let crc = crc32(&bytes[..CRC]).to_le_bytes();
            bytes[CRC..].copy_from_slice(&crc);
            Ok(Self(bytes))
        }

        /// Validates a backup without re-encoding its metadata.
        ///
        /// # Errors
        /// Returns [`Error`] for erased, damaged, malformed, foreign, and unknown-format records.
        pub fn decode(product: Product, bytes: [u8; RECORD_LEN]) -> Result<Self, Error> {
            usb_serial(product, &bytes)?;
            fields(&bytes)?;
            Ok(Self(bytes))
        }

        /// Whether both records carry the same serial and known metadata.
        /// Unknown fields from a later writer do not count.
        pub fn same_identity(&self, other: &Self) -> bool {
            self.serial() == other.serial() && identity(&self.0) == identity(&other.0)
        }

        /// The exact flash representation.
        pub const fn as_bytes(&self) -> &[u8; RECORD_LEN] {
            &self.0
        }

        /// Serial printed on the product and box.
        ///
        /// # Panics
        /// Both constructors require an ASCII label, so the conversion cannot fail.
        pub fn serial(&self) -> &str {
            core::str::from_utf8(&self.0[USB_PREFIX.len()..SERIAL_END])
                .expect("validated ASCII serial")
                .trim_end_matches('\0')
        }
    }

    fn identity(bytes: &[u8; RECORD_LEN]) -> [&str; 3] {
        let fields = fields(bytes).expect("constructors validate metadata");
        [fields.revision, fields.batch, fields.date]
    }

    /// Decodes known metadata. Keys must be unique unsigned integers so every reader agrees.
    fn fields(bytes: &[u8; RECORD_LEN]) -> Result<Fields<'_>, Error> {
        let header = super::header(bytes);
        let offset = usize::from(header.metadata_offset);
        let metadata = &bytes[offset..offset + usize::from(header.metadata_len)];
        let invalid = Error("invalid manufacturing metadata");
        let mut decoder = minicbor::Decoder::new(metadata);
        // A definite map of single-byte entries cannot exceed the metadata size.
        let mut keys = [0u64; CRC - FIXED_END];
        let count = decoder.map().ok().flatten().ok_or(invalid)?;
        let count = usize::try_from(count).map_err(|_| invalid)?;
        if count > keys.len() {
            return Err(invalid);
        }
        for index in 0..count {
            let key = decoder.u64().map_err(|_| invalid)?;
            if keys[..index].contains(&key) {
                return Err(Error("duplicate manufacturing metadata key"));
            }
            keys[index] = key;
            decoder.skip().map_err(|_| invalid)?;
        }
        if decoder.position() != metadata.len() {
            return Err(invalid);
        }
        let fields: Fields<'_> = minicbor::decode(metadata).map_err(|_| invalid)?;
        if !printable(fields.revision) || !printable(fields.batch) || !printable(fields.date) {
            return Err(invalid);
        }
        Ok(fields)
    }

    fn conforms(value: &str, max: usize, metadata: bool) -> bool {
        (1..=max).contains(&value.len())
            && value.bytes().all(|b| {
                b.is_ascii_uppercase()
                    || b.is_ascii_digit()
                    || b == b'-'
                    || (metadata && (b.is_ascii_lowercase() || matches!(b, b'.' | b'_')))
            })
    }

    fn validate_date(date: &str) -> Result<(), Error> {
        let invalid = Error("expected a valid manufacturing date (YYYY-MM-DD)");
        let bytes = date.as_bytes();
        if bytes.len() != 10
            || bytes[4] != b'-'
            || bytes[7] != b'-'
            || !bytes
                .iter()
                .enumerate()
                .all(|(i, b)| i == 4 || i == 7 || b.is_ascii_digit())
        {
            return Err(invalid);
        }
        let number = |range: core::ops::Range<usize>| {
            bytes[range]
                .iter()
                .fold(0u16, |n, b| n * 10 + u16::from(b - b'0'))
        };
        let (year, month, day) = (number(0..4), number(5..7), number(8..10));
        let leap =
            year.is_multiple_of(4) && (!year.is_multiple_of(100) || year.is_multiple_of(400));
        let days = match month {
            2 => 28 + u16::from(leap),
            4 | 6 | 9 | 11 => 30,
            1..=12 => 31,
            _ => 0,
        };
        if year == 0 || !(1..=days).contains(&day) {
            return Err(invalid);
        }
        Ok(())
    }

    #[cfg(test)]
    mod tests {
        use Product::{Lite1, Marker};

        use super::*;

        #[test]
        fn serial_is_bound_to_product_and_all_record_bytes() {
            assert_eq!(crc32(b"123456789"), 0xcbf4_3926);
            let record =
                Record::new(Marker, "M-0001", "A.2", "lot_4", "2028-02-29").expect("valid label");
            let read = Record::decode(Marker, *record.as_bytes()).expect("valid readback");
            assert_eq!(read, record);
            assert_eq!(read.serial(), "M-0001");
            assert_eq!(usb_serial(Marker, read.as_bytes()), Ok("ODY-SN:M-0001"));
            assert!(usb_serial(Lite1, record.as_bytes()).is_err());
            assert!(usb_serial(Marker, &[0xff; RECORD_LEN]).is_err());
            let bytes = record.as_bytes();
            for index in 0..bytes.len() {
                let mut damaged = *bytes;
                damaged[index] ^= 1;
                assert!(usb_serial(Marker, &damaged).is_err());
            }
        }

        #[test]
        fn later_writer_may_grow_fixed_fields_and_add_metadata_keys() {
            let mut bytes = [0; 256];
            bytes[..13].copy_from_slice(b"ODY-SN:m-0001");
            bytes[71..77].copy_from_slice(&[2, 1, 77, 33, 3, 0]);
            bytes[77..110]
                .copy_from_slice(b"\xa4\x00\x63A.2\x01\x65lot_4\x02\x6a2028-02-29\x03\x66future");
            bytes[252..].copy_from_slice(&0x7adb_9fd3_u32.to_le_bytes());
            assert_eq!(usb_serial(Marker, &bytes), Ok("ODY-SN:m-0001"));
            let retained = Record::decode(Marker, bytes).expect("unknown key 3");
            assert_eq!(retained.as_bytes(), &bytes);
            let mut upper = bytes;
            upper[7] = b'M';
            let crc = crc32(&upper[..CRC]).to_le_bytes();
            upper[CRC..].copy_from_slice(&crc);
            let existing = Record::decode(Marker, upper).expect("uppercase copy");
            let supplied =
                Record::new(Marker, "M-0001", "A.2", "lot_4", "2028-02-29").expect("same labels");
            assert!(existing.same_identity(&supplied));
            assert_ne!(existing, supplied);
            let mut duplicate = bytes;
            duplicate[77] = 0xa5;
            duplicate[74] = 36;
            duplicate[110..113].copy_from_slice(b"\x00\x61B");
            let crc = crc32(&duplicate[..CRC]).to_le_bytes();
            duplicate[CRC..].copy_from_slice(&crc);
            assert_eq!(usb_serial(Marker, &duplicate), Ok("ODY-SN:m-0001"));
            assert!(Record::decode(Marker, duplicate).is_err());
        }

        #[test]
        fn rejects_invalid_fields_even_with_a_matching_checksum() {
            let record = Record::new(Lite1, "L1", "A", "1", "2028-01-01").expect("valid label");
            for (offset, value) in [
                (0, b'?'),
                (7, b'\n'),
                (SCHEMA, 2),
                (METADATA_OFFSET, FIXED_END as u8 - 1),
                (METADATA_OFFSET, 250),
                (METADATA_LEN, 0),
                (METADATA_LEN, 255),
            ] {
                let mut bytes = *record.as_bytes();
                bytes[offset] = value;
                let crc = crc32(&bytes[..CRC]).to_le_bytes();
                bytes[CRC..].copy_from_slice(&crc);
                assert!(usb_serial(Lite1, &bytes).is_err(), "offset {offset}");
                assert!(Record::decode(Lite1, bytes).is_err(), "offset {offset}");
            }
        }

        #[test]
        fn programmer_rejects_invalid_dates_and_labels() {
            for date in [
                "2100-02-29",
                "2028-04-31",
                "2028-01-00",
                "2028-+1-01",
                "2028-1-01",
                "0000-01-01",
            ] {
                assert!(Record::new(Lite1, "L1", "A", "1", date).is_err());
            }
            let longest = "1".repeat(64);
            let record =
                Record::new(Lite1, &longest, "A", "1", "2028-01-01").expect("maximum serial");
            assert_eq!(record.serial(), longest);
            for serial in ["", &"1".repeat(65), "L\0", "L\n2", "l1", "é"] {
                assert!(Record::new(Lite1, serial, "A", "1", "2028-01-01").is_err());
            }
        }
    }
}

fn printable(value: &str) -> bool {
    !value.is_empty() && value.bytes().all(|b| matches!(b, b' '..=b'~'))
}

fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = !0u32;
    for &byte in bytes {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            crc = (crc >> 1) ^ (0xedb8_8320 & (crc & 1).wrapping_neg());
        }
    }
    !crc
}
