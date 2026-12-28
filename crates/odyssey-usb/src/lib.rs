//! Host client for trackers and dongles: connects over USB, Bluetooth or a dongle relay and
//! speaks the `odyssey_protocol` wire protocol, re-exported here as `vm`.
pub mod device;
mod error;
pub mod find;
pub mod image;

pub use error::{Error, Refusal, Result};
pub use odyssey_protocol as vm;
