//! Calibrates a screen with a phone, with no app.
//!
//! The screen shows a dot pattern with a QR code in the middle. The code opens a web page that
//! guides the person to three photos, from the left, the middle and the right. When the three
//! fit together, [`Event::Solved`] carries the calibration.
//!
//! One page does this in two places:
//!
//! - **On the website** ([`invite::PAGE_URL`]). A page from a secure address may use the live
//!   camera, so it takes the photos by itself. It measures on the phone ([`Phone`]) and sends the
//!   result over a direct, encrypted link to the computer. If the two can't reach each other, it
//!   leaves the result encrypted on the website for the computer to fetch. Without internet it
//!   shows a code to type instead ([`code`]). It saves itself on the phone, for a place without
//!   internet.
//! - **On this computer**, for a phone that never opened the website and has no internet.
//!   Browsers allow no live camera there, so the page opens the phone's camera app, and the
//!   computer measures. This connection is not encrypted.
//!
//! The person can also copy photos from the camera app to this computer and choose them there
//! ([`Chosen`]). That needs no connection at all.
//!
//! Both pages need the random key in the QR code, so only someone who sees the screen gets in.
//! Desktop never writes photos to disk. The website gets one only in encrypted form, and only
//! without a direct link.
//!
//! The website builds its page from here too: [`WEB_FILES`] and, with the `web` feature,
//! [`Phone`] for the browser. What the two sides say to each other has a version, see
//! [`invite::VERSION`].

mod capture;
pub mod code;
#[cfg_attr(
    not(any(feature = "drop-box", test)),
    expect(dead_code, reason = "only the computer opens a result")
)]
mod drop_box;
pub mod invite;
#[cfg(feature = "server")]
mod link;
mod live;
#[cfg_attr(
    not(feature = "server"),
    expect(dead_code, reason = "a phone only sends messages")
)]
mod message;
mod phone;
#[cfg(feature = "server")]
mod server;
mod solved;
#[cfg(feature = "web")]
pub mod web;

#[cfg(feature = "server")]
pub use capture::files::{Checked, Chosen, Lights, Unusable};
pub use capture::{Outcome, Place, Progress, Report, Taken};
pub use live::{Look, Way};
use odyssey_autocalib::pattern::Pattern;
pub use odyssey_autocalib::pattern::Picture;
pub use odyssey_autocalib::phone::Held;
pub use phone::Phone;
#[cfg(feature = "server")]
pub use server::{Reach, run};
pub use solved::{Accuracy, Implausible, Solved, Target};

/// The markers of a screen.
pub const MARKERS: usize = 6;

/// The page, for the website and for this computer.
const PAGE: &str = include_str!("web/index.html");

/// The files of the page on the website. `worker.js` also needs `calibrate.js` and
/// `calibrate_bg.wasm` next to it, which `wasm-bindgen` makes from the `web` feature.
pub const WEB_FILES: [(&str, &str); 3] = [
    ("index.html", PAGE),
    ("worker.js", include_str!("web/worker.js")),
    ("sw.js", include_str!("web/sw.js")),
];

/// The screen to calibrate.
#[derive(Debug, Clone)]
pub struct Screen {
    /// Width and height of the picture in meters. About, for a projected one, whose shape is
    /// measured.
    pub size_m: [f64; 2],
    /// What the screen shows, from [`Pattern::with_code`].
    pub pattern: Pattern,
    /// Whether `size_m` is the size of the panel. The screen must then show the whole picture,
    /// because a TV that crops the picture also enlarges it.
    pub whole_picture: bool,
}

impl Screen {
    pub fn target(&self) -> Target {
        Target {
            size_m: self.size_m,
            picture: self.pattern.picture(),
        }
    }
}

/// What happens on the phone and with its photos.
#[derive(Debug)]
pub enum Event {
    /// Phones can connect. Comes again when the computer joins or leaves a network.
    Ready {
        /// The page on the website, for the QR code.
        url: String,
        /// The page on this computer, one address for each network. They are short enough to
        /// type.
        local_urls: Vec<String>,
    },
    /// A phone opened the page, or connected from the website's page.
    Opened,
    /// A photo arrived and was checked.
    Photo(Report),
    /// What the person chose on this computer is checked.
    #[cfg(feature = "server")]
    Checked(Checked),
    /// All three photos are good, but they give no calibration. Says why and what to do.
    Refused(String),
    /// The three photos give a calibration. A photo taken again can bring another one.
    Solved(Box<Solved>),
}
