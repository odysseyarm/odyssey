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
//! The website builds its page from here too: [`web_files`], [`service_worker`] and, with the
//! `web` feature, [`Phone`] for the browser. What the two sides say to each other has a version, see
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

use base64::Engine as _;
use base64::prelude::BASE64_STANDARD;
#[cfg(feature = "server")]
pub use capture::files::{Checked, Chosen, Lights, Unusable};
pub use capture::{Outcome, Place, Progress, Report, Taken};
pub use live::{Look, Way};
use odyssey_autocalib::pattern::Pattern;
pub use odyssey_autocalib::pattern::Picture;
pub use odyssey_autocalib::phone::Held;
pub use phone::Phone;
use serde_json::Value;
#[cfg(feature = "server")]
pub use server::{Reach, run};
use sha2::{Digest as _, Sha256};
pub use solved::{Accuracy, Implausible, Solved, Target};

/// The markers of a screen.
pub const MARKERS: usize = 6;

/// The page, for the website and for this computer.
const PAGE: &str = include_str!("web/index.html");

macro_rules! scripts {
    ($($name:literal),*) => {
        [$(($name, include_str!(concat!("web/", $name)))),*]
    };
}

/// The scripts that the page loads on this computer. The website has them too.
const SCRIPTS: [(&str, &str); 5] =
    scripts!["chooser.js", "computer.js", "dom.js", "page.js", "steps.js"];

/// The scripts for measuring on the phone.
const PHONE_SCRIPTS: [(&str, &str); 8] = scripts![
    "camera.js",
    "kept.js",
    "link.js",
    "offline.js",
    "outbox.js",
    "pace.js",
    "phone.js",
    "worker.js"
];

/// The files of the page on the website, by name.
///
/// `worker.js` also needs `calibrate.js` and `calibrate_bg.wasm` next to it, which `wasm-bindgen`
/// makes from the `web` feature. [`service_worker`] goes with them as `sw.js`.
pub fn web_files() -> impl Iterator<Item = (&'static str, &'static str)> {
    [("index.html", PAGE)]
        .into_iter()
        .chain(SCRIPTS)
        .chain(PHONE_SCRIPTS)
}

/// The script that keeps the page on the phone.
///
/// `files` are all others that the website has, with their content.
pub fn service_worker<'a>(files: impl IntoIterator<Item = (&'a str, &'a [u8])>) -> String {
    let files: Value = files
        .into_iter()
        .map(|(name, content)| {
            // The page itself opens without its name.
            let name = if name == "index.html" { "./" } else { name };
            let hash = BASE64_STANDARD.encode(Sha256::digest(content));
            vec![name.to_owned(), format!("sha256-{hash}")]
        })
        .collect();
    let files = files.to_string();
    let version = hex::encode(&Sha256::digest(&files)[..8]);
    include_str!("web/sw.js")
        .replace("VERSION = '';", &format!("VERSION = '{version}';"))
        .replace("FILES = [];", &format!("FILES = {files};"))
}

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

#[cfg(test)]
mod tests {
    use ts_rs::{Config, TS};

    use super::*;

    /// The page is checked against these types, so they have to be what the page really gets.
    #[test]
    fn the_page_knows_the_types_of_its_messages() {
        fn declare<T: TS>() -> String {
            format!("\nexport {}\n", T::decl(&Config::default()))
        }
        let types = [
            "// Written by the test `the_page_knows_the_types_of_its_messages` in lib.rs.\n".into(),
            declare::<Place>(),
            declare::<Report>(),
            declare::<Outcome>(),
            declare::<Progress>(),
            declare::<Look>(),
            declare::<invite::Connection>(),
            declare::<message::Answer>(),
        ]
        .concat();
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/src/web/types.ts");
        if std::env::var_os("WRITE_TYPES").is_some() {
            std::fs::write(path, &types).unwrap();
        }
        assert_eq!(
            include_str!("web/types.ts"),
            types,
            "run this test with WRITE_TYPES=1, then build again"
        );
    }

    #[test]
    fn the_saved_page_has_every_file() {
        let files = || web_files().map(|(name, content)| (name, content.as_bytes()));
        let script = service_worker(files());
        for (name, content) in web_files().skip(1) {
            assert!(script.contains(&format!("[\"{name}\",\"sha256-")), "{name}");
            // Whatever a script loads has to be there too.
            for line in content.lines() {
                let Some((_, rest)) = line.split_once("from './") else {
                    continue;
                };
                let (loaded, _) = rest.split_once('\'').unwrap();
                let known = web_files().any(|(name, _)| name == loaded);
                assert!(known || loaded == "calibrate.js", "{name} loads {loaded}");
            }
        }
        // SHA-256 of nothing.
        let empty = service_worker([("index.html", &b""[..])]);
        assert!(empty.contains(
            r#"FILES = [["./","sha256-47DEQpj8HBSa+/TImW+5JCeuQeRkm5NMpJWZG3hSuFU="]];"#
        ));
        let version = |script: &str| {
            let (_, rest) = script.split_once("VERSION = '").unwrap();
            rest.split_once('\'').unwrap().0.to_owned()
        };
        assert_eq!(version(&empty).len(), 16);
        assert_ne!(version(&empty), version(&script));
    }
}
