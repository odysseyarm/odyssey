//! Step 1: a phone or a depth camera, what is being calibrated, which screen,
//! which camera, how big it is (known from the display, typed in, or left
//! to the camera), and from how many spots the camera measures.

mod camera_picker;
mod choice_cards;
mod flat_size;
mod kind_chooser;
mod method_chooser;
mod projector_size;
mod setup_step;
mod size_box;
mod size_section;
mod spots_chooser;

pub(super) use setup_step::SetupStep;
