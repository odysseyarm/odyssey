//! Release numbers that firmware publishes and the host reads.
//!
//! A leaf crate with no dependency on the protocol, so a net core or a
//! bootloader can use it without pulling in the rest of Odyssey.
#![cfg_attr(not(any(feature = "std", test)), no_std)]

#[cfg(any(feature = "std", test))]
#[expect(clippy::print_stdout, reason = "build scripts talk to cargo on stdout")]
mod build_stamp;
#[cfg(any(feature = "std", test))]
pub use build_stamp::{component_version_for, track_build_inputs, version_for};
mod cargo_version;
mod legacy_bootloader_version;
#[cfg(kani)]
mod proofs;
mod usb_revision;

/// Since: Odyssey Desktop (unreleased).
pub use cargo_version::parse_cargo_version;
/// Since: Odyssey Desktop (unreleased).
pub use legacy_bootloader_version::{
    legacy_bootloader_counter, legacy_bootloader_version, legacy_netcore_counter,
};
/// Since: Odyssey Desktop (unreleased).
pub use usb_revision::firmware_bcd_device;
