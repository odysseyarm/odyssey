//! Host-testable parts of the marker board firmware: owner bond storage, output state, the power
//! button and image vector checks.

#![no_std]

mod output_state;
mod power_button;
pub mod security;
mod valid_vectors;

pub use output_state::{Led, OutputState};
pub use power_button::{ButtonAction, PowerButton};
pub use valid_vectors::valid_vectors;
