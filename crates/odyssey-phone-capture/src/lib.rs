//! Takes calibration photos with a phone on the same network, with no internet and no app.
//!
//! [`run`] serves one web page on a private address. The screen shows its address as a QR code in
//! the middle of the dot pattern. The page asks for three photos with the phone's own camera
//! app, from the left, the middle and the right, and each one is checked as it arrives. When the
//! three fit together, [`Event::Solved`] carries the calibration.
//!
//! Browsers allow a live camera only on a page from a secure address, which a computer on a home
//! network doesn't have without a certificate warning. That is why this page opens the camera
//! app instead.
//!
//! The address holds a random key, so only someone who can see the screen can open the page. It
//! accepts photos and nothing else, and the photos are never written to disk. The connection is
//! not encrypted.

mod capture;
mod server;

use std::sync::Arc;

pub use capture::{Place, Report};
use image::RgbImage;
use odyssey_autocalib::pattern::Pattern;
use odyssey_autocalib::phone::PhoneFit;
pub use server::run;

/// The screen to calibrate.
#[derive(Debug, Clone)]
pub struct Screen {
    /// Width and height of the picture in meters.
    pub size_m: [f64; 2],
    /// What the screen shows, from [`Pattern::with_code`].
    pub pattern: Pattern,
    /// Whether `size_m` is the size of the panel. The screen must then show the whole picture,
    /// because a TV that crops the picture also enlarges it.
    pub whole_picture: bool,
}

/// What happens on the phone.
#[derive(Debug)]
pub enum Event {
    /// The page is ready at this address, for the QR code.
    Ready { url: String },
    /// A phone opened the page.
    Opened,
    /// A photo arrived and was checked.
    Photo(Report),
    /// All three photos are good, but they give no calibration. Says why and what to do.
    Refused(String),
    /// The three photos give a calibration. A photo taken again can bring another one.
    Solved(Box<Solved>),
}

/// A calibration and the photos it comes from.
#[derive(Debug)]
pub struct Solved {
    pub fit: PhoneFit,
    /// The photos from the left, the middle and the right, with the picked lights in
    /// [`Report::lights`] in the order of [`PhoneFit::markers_m`].
    pub photos: [(Arc<RgbImage>, Report); 3],
}
