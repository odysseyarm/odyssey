//! Step 5: the result, and the success screen once it is saved.
//!
//! The review shows the camera picture with the fitted screen outline and marker positions, the
//! measured size, a green, amber or red verdict, and Save. The success screen says what to do
//! next.

mod notices;
mod phone_review;
mod result_overlay;
mod review_step;
mod saved_step;

pub(super) use phone_review::phone_review;
pub(super) use review_step::review_step;
pub(super) use saved_step::saved_step;
