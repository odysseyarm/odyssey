//! Building the image integrity header and checking a streamed image against it.

use crate::hash::Sha256;
use crate::message::{Component, DOMAIN, MESSAGE_LEN, message};

/// Bytes in the image integrity header: the message plus one reserved zero byte that pads the
/// header to a multiple of four so flash writes of it stay word aligned.
pub const DFU_HEADER_LEN: usize = MESSAGE_LEN + 1;
const DOMAIN_LEN: usize = DOMAIN.len();
const _: () = assert!(DFU_HEADER_LEN == 56 && DFU_HEADER_LEN.is_multiple_of(4));

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DfuError {
    Header,
    Component,
    Length,
    Overflow,
    Truncated,
    ExtraPayload,
    Hash,
}

impl core::fmt::Display for DfuError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(match self {
            Self::Header => "invalid firmware image header",
            Self::Component => "DFU component is not allowed",
            Self::Length => "DFU image is smaller than its vector table",
            Self::Overflow => "DFU image length overflowed",
            Self::Truncated => "DFU image is incomplete",
            Self::ExtraPayload => "DFU payload exceeds its declared length",
            Self::Hash => "DFU image hash does not match its metadata",
        })
    }
}

impl core::error::Error for DfuError {}

/// Builds the integrity header for an image: component, payload size and SHA-256.
///
/// The result is [`DFU_HEADER_LEN`] bytes, which [`DfuVerifier::new`] parses. The device build
/// of the radio updater and the host packer both call this, so the layout has one definition.
#[must_use]
pub fn dfu_header(component: Component, size: u32, sha256: &[u8; 32]) -> [u8; DFU_HEADER_LEN] {
    let metadata = message(component, size, sha256);
    let mut header = [0; DFU_HEADER_LEN];
    header[..MESSAGE_LEN].copy_from_slice(&metadata);
    header
}

#[derive(Debug)]
pub struct DfuVerifier {
    expected_size: u32,
    received: u32,
    expected_hash: [u8; 32],
    hash: Sha256,
}

impl DfuVerifier {
    /// Starts checking a download against its image metadata.
    ///
    /// # Errors
    /// Returns [`DfuError`] when the header is malformed or names another component.
    pub fn new(component: Component, header: &[u8]) -> Result<Self, DfuError> {
        let header: &[u8; DFU_HEADER_LEN] = header.try_into().map_err(|_| DfuError::Header)?;
        if &header[..DOMAIN_LEN] != DOMAIN || header[DFU_HEADER_LEN - 1] != 0 {
            return Err(DfuError::Header);
        }
        let id = header[DOMAIN_LEN];
        if id != component as u8 {
            return Err(DfuError::Component);
        }
        let size = u32::from_le_bytes(header[19..23].try_into().map_err(|_| DfuError::Header)?);
        if size < 8 {
            return Err(DfuError::Length);
        }
        let expected_hash: [u8; 32] = header[23..55].try_into().map_err(|_| DfuError::Header)?;
        Ok(Self {
            expected_size: size,
            received: 0,
            expected_hash,
            hash: Sha256::new(),
        })
    }

    #[must_use]
    pub const fn image_size(&self) -> u32 {
        self.expected_size
    }

    /// Feeds the next payload chunk into the image hash.
    ///
    /// # Errors
    /// Returns [`DfuError`] when the chunk would exceed the declared image length.
    pub fn update(&mut self, payload: &[u8]) -> Result<(), DfuError> {
        let amount = u32::try_from(payload.len()).map_err(|_| DfuError::Overflow)?;
        let received = self
            .received
            .checked_add(amount)
            .ok_or(DfuError::Overflow)?;
        if received > self.expected_size {
            return Err(DfuError::ExtraPayload);
        }
        self.hash.update(payload);
        self.received = received;
        Ok(())
    }

    /// Checks that the whole image arrived and matches the declared hash.
    ///
    /// # Errors
    /// Returns [`DfuError`] when the image is short or its hash differs.
    pub fn finish(self) -> Result<(), DfuError> {
        if self.received != self.expected_size {
            return Err(DfuError::Truncated);
        }
        if self.hash.finalize() != self.expected_hash {
            return Err(DfuError::Hash);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::{DFU_HEADER_LEN, DfuError, DfuVerifier, dfu_header};
    use crate::hash::Sha256;
    use crate::message::Component;

    fn fixture() -> [u8; DFU_HEADER_LEN] {
        let data = [0x5a; 8];
        let mut hash = Sha256::new();
        hash.update(&data);
        let digest = hash.finalize();
        dfu_header(Component::Lite1App, 8, &digest)
    }

    #[test]
    fn validates_reserved_domain_role_and_length() {
        let mut header = fixture();
        header[0] ^= 1;
        assert_eq!(
            DfuVerifier::new(Component::Lite1App, &header).err(),
            Some(DfuError::Header)
        );
        header = fixture();
        header[DFU_HEADER_LEN - 1] = 1;
        assert_eq!(
            DfuVerifier::new(Component::Lite1App, &header).err(),
            Some(DfuError::Header)
        );
        header = fixture();
        assert_eq!(
            DfuVerifier::new(Component::Lite1NetCore, &header).err(),
            Some(DfuError::Component)
        );
        assert_eq!(
            DfuVerifier::new(Component::Lite1App, &header[..DFU_HEADER_LEN - 1]).err(),
            Some(DfuError::Header)
        );
    }

    #[test]
    fn rejects_truncated_extra_and_hash_mismatch() {
        let header = fixture();
        let verifier = DfuVerifier::new(Component::Lite1App, &header).unwrap();
        assert_eq!(verifier.finish().err(), Some(DfuError::Truncated));
        let mut verifier = DfuVerifier::new(Component::Lite1App, &header).unwrap();
        assert_eq!(verifier.update(&[0; 9]), Err(DfuError::ExtraPayload));
        let mut verifier = DfuVerifier::new(Component::Lite1App, &header).unwrap();
        verifier.update(&[0; 8]).unwrap();
        assert_eq!(verifier.finish().err(), Some(DfuError::Hash));
    }

    #[test]
    fn rejects_zero_length_images() {
        let mut header = fixture();
        header[19..23].copy_from_slice(&0u32.to_le_bytes());
        assert_eq!(
            DfuVerifier::new(Component::Lite1App, &header).err(),
            Some(DfuError::Length)
        );
    }
    #[test]
    fn accepts_complete_payload_matching_metadata() {
        let header = fixture();
        let mut verifier = DfuVerifier::new(Component::Lite1App, &header).unwrap();
        assert_eq!(verifier.image_size(), 8);
        verifier.update(&[0x5a; 8]).unwrap();
        assert_eq!(verifier.finish(), Ok(()));
    }
}
