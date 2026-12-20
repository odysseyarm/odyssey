//! Firmware slot checks for the lite1 bootloader: integrity metadata, padding and vector table
//! of an application or net core image in a slot, and a SHA-256 self-test.

#![no_std]

#[cfg(test)]
extern crate std;

use core::fmt;

use firmware_image::{Component, DFU_HEADER_LEN, DfuError, DfuVerifier, Sha256};

/// Unsigned slot prefix containing integrity metadata and erased padding.
pub const SLOT_HEADER_LEN: usize = 512;
const APP_STACK_RANGE: core::ops::RangeInclusive<u32> = 0x2000_2000..=0x2004_2000;
const NET_STACK_RANGE: core::ops::RangeInclusive<u32> = 0x2100_0000..=0x2101_0000;

/// Firmware slot validation failure.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    Slot,
    Padding,
    AddressOverflow,
    Vector,
    Dfu(DfuError),
    SelfTest,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{self:?}")
    }
}

impl core::error::Error for Error {
    fn source(&self) -> Option<&(dyn core::error::Error + 'static)> {
        match self {
            Self::Dfu(error) => Some(error),
            _ => None,
        }
    }
}

const KAT_SHA256_ABC: [u8; 32] = [
    0xba, 0x78, 0x16, 0xbf, 0x8f, 0x01, 0xcf, 0xea, 0x41, 0x41, 0x40, 0xde, 0x5d, 0xae, 0x22, 0x23,
    0xb0, 0x03, 0x61, 0xa3, 0x96, 0x17, 0x7a, 0x9c, 0xb4, 0x10, 0xff, 0x61, 0xf2, 0x00, 0x15, 0xad,
];

/// Checks a SHA-256 known-answer vector.
pub fn self_test() -> Result<(), Error> {
    let mut hash = Sha256::new();
    hash.update(b"abc");
    if hash.finalize() != KAT_SHA256_ABC {
        return Err(Error::SelfTest);
    }
    Ok(())
}

/// Checks slot metadata, payload integrity, padding, vectors, and mapped address.
pub fn verify_slot(slot: &[u8], slot_address: u32, component: Component) -> Result<(), Error> {
    if slot.len() < SLOT_HEADER_LEN {
        return Err(Error::Slot);
    }
    if slot[DFU_HEADER_LEN..SLOT_HEADER_LEN]
        .iter()
        .any(|byte| *byte != 0xff)
    {
        return Err(Error::Padding);
    }
    let mut verifier = DfuVerifier::new(component, &slot[..DFU_HEADER_LEN]).map_err(Error::Dfu)?;
    let image_size = verifier.image_size();
    let image_len = usize::try_from(image_size).map_err(|_| Error::Slot)?;
    let payload_end = SLOT_HEADER_LEN.checked_add(image_len).ok_or(Error::Slot)?;
    let image = slot.get(SLOT_HEADER_LEN..payload_end).ok_or(Error::Slot)?;
    verifier.update(image).map_err(Error::Dfu)?;
    verifier.finish().map_err(Error::Dfu)?;
    if image.len() < 8 {
        return Err(Error::Vector);
    }

    let stack_pointer = u32::from_le_bytes(image[..4].try_into().map_err(|_| Error::Vector)?);
    let reset_vector = u32::from_le_bytes(image[4..8].try_into().map_err(|_| Error::Vector)?);
    let stack_range = match component {
        Component::Lite1SecureApp | Component::Lite1SecureBootloader => &APP_STACK_RANGE,
        Component::Lite1SecureNetCore => &NET_STACK_RANGE,
        _ => return Err(Error::Vector),
    };
    if !stack_range.contains(&stack_pointer) || stack_pointer & 7 != 0 || reset_vector & 1 == 0 {
        return Err(Error::Vector);
    }
    let image_start = slot_address
        .checked_add(u32::try_from(SLOT_HEADER_LEN).map_err(|_| Error::AddressOverflow)?)
        .ok_or(Error::AddressOverflow)?;
    let image_end = image_start
        .checked_add(image_size)
        .ok_or(Error::AddressOverflow)?;
    let reset_address = reset_vector & !1;
    if reset_address < image_start || reset_address >= image_end {
        return Err(Error::Vector);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use firmware_image::{Component, Sha256, dfu_header};

    use super::{Error, SLOT_HEADER_LEN, verify_slot};

    fn slot(component: Component, reset: u32) -> std::vec::Vec<u8> {
        let mut image = [0u8; 16];
        image[..4].copy_from_slice(&0x2000_4000u32.to_le_bytes());
        image[4..8].copy_from_slice(&reset.to_le_bytes());
        let mut hash = Sha256::new();
        hash.update(&image);
        let header = dfu_header(component, image.len() as u32, &hash.finalize());
        let mut slot = std::vec![0xff; SLOT_HEADER_LEN + image.len()];
        slot[..header.len()].copy_from_slice(&header);
        slot[SLOT_HEADER_LEN..].copy_from_slice(&image);
        slot
    }

    #[test]
    fn validates_slot_integrity_role_padding_vectors_and_address() {
        let valid = slot(Component::Lite1SecureApp, 0x1209);
        assert_eq!(
            verify_slot(&valid, 0x1000, Component::Lite1SecureApp),
            Ok(())
        );

        let mut corrupt = valid.clone();
        corrupt[SLOT_HEADER_LEN + 8] ^= 1;
        assert!(matches!(
            verify_slot(&corrupt, 0x1000, Component::Lite1SecureApp),
            Err(Error::Dfu(_))
        ));

        assert!(matches!(
            verify_slot(&valid, 0x1000, Component::Lite1SecureBootloader),
            Err(Error::Dfu(_))
        ));
        let mut padding = valid.clone();
        padding[firmware_image::DFU_HEADER_LEN] = 0;
        assert_eq!(
            verify_slot(&padding, 0x1000, Component::Lite1SecureApp),
            Err(Error::Padding)
        );
        let invalid_vector = slot(Component::Lite1SecureApp, 0x1409);
        assert_eq!(
            verify_slot(&invalid_vector, 0x1000, Component::Lite1SecureApp),
            Err(Error::Vector)
        );
        assert!(verify_slot(&valid, u32::MAX, Component::Lite1SecureApp).is_err());
    }
}
