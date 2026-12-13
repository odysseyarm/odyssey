//! Firmware image integrity header and streaming corruption checks.
//!
//! The header is [`DFU_HEADER_LEN`] (56) bytes, little endian: an 18-byte domain tag, the
//! [`Component`] byte, the payload size as `u32`, the payload SHA-256 and one reserved zero
//! byte. Radio OTA devices build it themselves from the staged readback; hosts build it with
//! [`dfu_header`] for USB DFU and factory images.
//!
//! SHA-256 detects damaged payloads; these images have no signature and do not
//! authenticate their publisher. Authenticated future hardware batches require
//! a different stage1 installed during physical provisioning.
#![no_std]

mod dfu;
mod hash;
pub mod manufacturing;
mod message;

pub use dfu::{DFU_HEADER_LEN, DfuError, DfuVerifier, dfu_header};
pub use hash::Sha256;
pub use message::Component;
