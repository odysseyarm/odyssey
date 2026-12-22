// SPDX-License-Identifier: MIT OR Apache-2.0

//! Native H4 sockets and cooperative discrete-time execution.
//!
//! Copied from XiaoMi/bsworld 4d78a95, tests/integration/trouble/source/src/bsim/,
//! changed only by rustfmt.
//!
//! This module supplies the process-wide Embassy time driver. Application
//! futures run on one thread, without Tokio or an I/O worker.

pub mod babblesim;
mod executor;
mod time;
pub mod unix;

pub use executor::{Clock, Executor};
