//! Per-unit data at the start of the manufacturing page, independent of firmware updates.
//! The first 27 bytes double as the optional USB string, without reformatting in firmware.

use core::fmt;

/// Bytes programmed at the start of an otherwise erased page.
pub const RECORD_LEN: usize = 64;
const MAGIC: &[u8; 7] = b"ODY-SN:";
const SCHEMA: u8 = 1;

/// The product that may use a record.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum Product {
    Lite1 = 1,
    Marker = 2,
}

/// A validated record with zero-padded fields and a little-endian CRC-32.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Record([u8; RECORD_LEN]);

/// The factory input or flash contents failed validation.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Error(&'static str);

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.0)
    }
}

impl core::error::Error for Error {}

impl Record {
    /// Encodes a label, hardware revision, batch, and Gregorian date (`YYYY-MM-DD`).
    ///
    /// # Errors
    /// Rejects invalid labels, fields that do not fit, and nonexistent dates.
    pub fn new(
        product: Product,
        serial: &str,
        revision: &str,
        batch: &str,
        date: &str,
    ) -> Result<Self, Error> {
        let mut bytes = [0; RECORD_LEN];
        bytes[..7].copy_from_slice(MAGIC);
        put(&mut bytes[7..27], serial, false)
            .map_err(|()| Error("invalid serial (1-20 uppercase letters, digits or hyphens)"))?;
        put(&mut bytes[27..35], revision, true)
            .map_err(|()| Error("invalid hardware revision (1-8 characters)"))?;
        put(&mut bytes[35..51], batch, true)
            .map_err(|()| Error("invalid batch (1-16 characters)"))?;
        let invalid = Error("expected a valid manufacturing date (YYYY-MM-DD)");
        if date.len() != 10 || !date.is_ascii() || &date[4..5] != "-" || &date[7..8] != "-" {
            return Err(invalid);
        }
        let number = |s: &str| s.bytes().all(|b| b.is_ascii_digit());
        if !number(&date[..4]) || !number(&date[5..7]) || !number(&date[8..]) {
            return Err(invalid);
        }
        let year: u16 = date[..4].parse().map_err(|_| invalid)?;
        bytes[51..53].copy_from_slice(&year.to_le_bytes());
        bytes[53] = date[5..7].parse().map_err(|_| invalid)?;
        bytes[54] = date[8..].parse().map_err(|_| invalid)?;
        bytes[55] = SCHEMA;
        bytes[56] = product as u8;
        validate_date(&bytes)?;
        let crc = crc32(&bytes[..60]);
        bytes[60..].copy_from_slice(&crc.to_le_bytes());
        Ok(Self(bytes))
    }

    /// Checks the page before exposing its serial to USB or retaining it on reprovision.
    ///
    /// # Errors
    /// Rejects erased, damaged, malformed, foreign, and unknown-format records.
    pub fn decode(product: Product, bytes: &[u8; RECORD_LEN]) -> Result<Self, Error> {
        if &bytes[..7] != MAGIC
            || bytes[55] != SCHEMA
            || bytes[56] != product as u8
            || bytes[57..60] != [0; 3]
            || bytes[60..] != crc32(&bytes[..60]).to_le_bytes()
        {
            return Err(Error("invalid manufacturing record, product or checksum"));
        }
        // Format rules live in the provisioning tool so they can change without firmware.
        if [&bytes[7..27], &bytes[27..35], &bytes[35..51]]
            .iter()
            .any(|field| !printable(trim(field)))
        {
            return Err(Error("invalid manufacturing fields"));
        }
        validate_date(bytes)?;
        Ok(Self(*bytes))
    }

    /// Reads the factory page on boards with a dedicated manufacturing region.
    #[cfg(all(target_arch = "arm", target_os = "none"))]
    #[expect(
        unsafe_code,
        reason = "read-only page supplied by the board linker script"
    )]
    pub fn from_flash(product: Product) -> Option<Self> {
        unsafe extern "C" {
            static __manufacturing_start: [u8; RECORD_LEN];
        }
        // SAFETY: both maps reserve a full flash page, written only by SWD while offline.
        Self::decode(product, unsafe { &__manufacturing_start }).ok()
    }

    /// The exact flash representation.
    pub const fn as_bytes(&self) -> &[u8; RECORD_LEN] {
        &self.0
    }

    /// Serial printed on the product and box.
    pub fn serial(&self) -> &str {
        &self.usb_serial()[MAGIC.len()..]
    }

    /// Tagged serial for the optional USB descriptor, not the USB hardware ID.
    ///
    /// # Panics
    /// Only if the record contains non-ASCII serial bytes, which both constructors reject.
    pub fn usb_serial(&self) -> &str {
        core::str::from_utf8(trim(&self.0[..27])).expect("validated ASCII serial")
    }
}

fn trim(mut field: &[u8]) -> &[u8] {
    while let [rest @ .., 0] = field {
        field = rest;
    }
    field
}
fn printable(value: &[u8]) -> bool {
    !value.is_empty() && value.iter().all(|b| matches!(b, b' '..=b'~'))
}

fn valid(value: &[u8], metadata: bool) -> bool {
    !value.is_empty()
        && value.iter().all(|&b| {
            b.is_ascii_uppercase()
                || b.is_ascii_digit()
                || b == b'-'
                || (metadata && (b.is_ascii_lowercase() || matches!(b, b'.' | b'_')))
        })
}

fn put(field: &mut [u8], value: &str, metadata: bool) -> Result<(), ()> {
    if value.len() > field.len() || !valid(value.as_bytes(), metadata) {
        return Err(());
    }
    field[..value.len()].copy_from_slice(value.as_bytes());
    Ok(())
}

fn validate_date(bytes: &[u8; RECORD_LEN]) -> Result<(), Error> {
    let year = u16::from_le_bytes([bytes[51], bytes[52]]);
    let leap = year.is_multiple_of(4) && (!year.is_multiple_of(100) || year.is_multiple_of(400));
    let days = match bytes[53] {
        2 => 28 + u8::from(leap),
        4 | 6 | 9 | 11 => 30,
        1..=12 => 31,
        _ => 0,
    };
    if !(1..=9999).contains(&year) || !(1..=days).contains(&bytes[54]) {
        return Err(Error("invalid manufacturing date"));
    }
    Ok(())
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

#[cfg(test)]
mod tests {
    use super::Product::{Lite1, Marker};
    use super::{Record, crc32};

    #[test]
    fn serial_is_bound_to_product_and_all_record_bytes() {
        assert_eq!(crc32(b"123456789"), 0xcbf4_3926);
        let record =
            Record::new(Marker, "M-0001", "A.2", "lot_4", "2028-02-29").expect("valid label");
        let read = Record::decode(Marker, record.as_bytes()).expect("valid readback");
        assert_eq!(read.serial(), "M-0001");
        assert_eq!(read.usb_serial(), "ODY-SN:M-0001");
        assert!(Record::decode(Lite1, record.as_bytes()).is_err());
        for index in 0..record.0.len() {
            let mut damaged = record.0;
            damaged[index] ^= 1;
            assert!(Record::decode(Marker, &damaged).is_err());
        }
    }

    #[test]
    fn decode_accepts_any_printable_serial_but_not_control_bytes() {
        let record = Record::new(Lite1, "L1-1", "A", "1", "2028-01-01").expect("valid label");
        let reseal = |serial: &[u8]| {
            let mut bytes = record.0;
            bytes[7..7 + serial.len()].copy_from_slice(serial);
            let crc = crc32(&bytes[..60]).to_le_bytes();
            bytes[60..].copy_from_slice(&crc);
            Record::decode(Lite1, &bytes)
        };
        assert_eq!(reseal(b"l1-a").expect("newer tool format").serial(), "l1-a");
        assert!(reseal(b"L\n-1").is_err());
    }

    #[test]
    fn rejects_truncation_invalid_dates_and_hidden_characters() {
        for date in [
            "2100-02-29",
            "2028-04-31",
            "2028-01-00",
            "2028-+1-01",
            "2028-1-01",
        ] {
            assert!(Record::new(Lite1, "L1", "A", "1", date).is_err());
        }
        for serial in ["", "123456789012345678901", "L\0", "L\n2", "é"] {
            assert!(Record::new(Lite1, serial, "A", "1", "2028-01-01").is_err());
        }
    }
}
