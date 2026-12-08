/// Since: Odyssey Desktop 0.6.0.
pub mod device;
mod error;
/// Since: Odyssey Desktop 0.7.0.
pub mod image;

/// Since: Odyssey Desktop 0.7.0.
pub use error::{Error, Result};
/// Since: Odyssey Desktop 0.7.0.
pub use odyssey_protocol as vm;
