//! Conversions between generated protobuf types and `odyssey-hub-common`.
//!
//! Inbound messages with required fields use `TryFrom`, so malformed wire data is reported
//! to the caller instead of panicking. A value a newer peer added, such as an enum value,
//! converts to an `Unknown` variant, or is left out where none exists, so it does not fail the
//! message around it.

mod accessory;
mod device;
mod event;
mod exposure;
mod hardware_address;
mod image;
mod math;
mod screen;
mod screen_group;
mod zero;

pub use device::version_from_wire;
pub use image::{camera_from_wire, camera_to_wire};

/// Wire value of a common enum's `Unknown` variant. No proto enum defines it.
const UNRECOGNIZED: i32 = -1;
