//! The fullscreen window that shows the calibration dot pattern on the target
//! monitor.
//!
//! The pattern is an SVG in the pattern's own unit space (`Pattern::dots`), so
//! it fills whatever resolution the monitor has. A view keeps its window in a
//! [`PatternSlot`].

mod display;
mod guide;
mod marker_art;
mod mode;
mod pictures;
mod placement;
mod screen;
mod slot;

pub(crate) use mode::{BrightnessView, PatternEvent, PatternLoss, PatternMode};
pub(crate) use slot::PatternSlot;
