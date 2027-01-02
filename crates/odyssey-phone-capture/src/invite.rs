//! What the QR code tells the phone.
//!
//! The code opens [`PAGE_URL`] with an [`Invite`] after the `#`. A browser never sends that part
//! to the website, so only the phone learns it.

use std::net::{Ipv4Addr, SocketAddrV4};

use base64::Engine as _;
use base64::prelude::BASE64_URL_SAFE_NO_PAD;
use odyssey_autocalib::pattern::{Pattern, Picture};
use serde::Serialize;

use crate::Screen;
use crate::drop_box::DropBox;

/// The page with the live camera. Phones allow a live camera only on a page from a secure
/// address, which a computer on a home network doesn't have.
pub const PAGE_URL: &str = "https://odysseyarm.com/tools/calibrate/";

/// The format of an invite and of the messages over the link and in the drop box.
///
/// All of them change together. The page on the website works only with an app of the same version,
/// and says which of the two needs an update.
pub const VERSION: u8 = 2;

/// More addresses than this would make the QR code too fine to scan from a distance.
#[cfg(feature = "server")]
pub(crate) const MAX_ADDRESSES: usize = 4;

/// The picture's size is sent in hundredths of a millimeter.
const PER_METER: f64 = 1e5;

/// Shapes of a screen that make sense.
const ASPECTS: std::ops::RangeInclusive<f64> = 0.1..=10.0;

const KEY_BYTES: usize = 6;
const FINGERPRINT_BYTES: usize = 32;
const SIZE_BYTES: usize = 3;
const ADDRESS_BYTES: usize = 6;
const WHOLE_PICTURE: u8 = 1;
const DROP_BOX: u8 = 2;
const PROJECTED: u8 = 4;

/// Which screen to measure and how to reach the computer.
#[derive(Debug, Clone, PartialEq)]
pub struct Invite {
    /// Width and height of the picture in meters. Both sides use the size as it is here.
    pub size_m: [f64; 2],
    /// Width of the picture over its height in pixels, which places the dots. Exact, because a
    /// tiny difference can change how many dots fit. A measured size gives a slightly different
    /// shape.
    pub aspect: f64,
    /// How the picture lies on the screen, which also places the dots.
    pub picture: Picture,
    /// See [`Screen::whole_picture`].
    pub whole_picture: bool,
    /// Whether the computer looks for the result in the [drop box](crate::drop_box) too.
    pub drop_box: bool,
    /// Lets a phone in. Short enough to type.
    pub key: [u8; KEY_BYTES],
    /// SHA-256 of the certificate the computer proves itself with.
    pub fingerprint: [u8; FINGERPRINT_BYTES],
    /// Where the computer can be reached. Empty if it is on no network.
    pub addresses: Vec<SocketAddrV4>,
}

/// Why an address holds no invite this version can read.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum InviteError {
    #[error("the invite is damaged")]
    Damaged,
    #[error("the invite is of the newer version {0}")]
    Newer(u8),
    #[error("the invite is of the older version {0}")]
    Older(u8),
}

/// What a phone has to know to connect, in WebRTC's terms.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IceLogin {
    pub name: String,
    pub password: String,
}

/// How the page finds the computer and knows it is the right one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct Connection {
    /// The computer's `ice-ufrag` and `ice-pwd`.
    pub name: String,
    pub password: String,
    /// SHA-256 of the computer's certificate, as SDP writes it.
    pub fingerprint: String,
    /// IP addresses with their ports.
    pub addresses: Vec<(Ipv4Addr, u16)>,
    /// Where to leave the result if there is no link, under the page's own address.
    pub drop_box: Option<String>,
}

impl Invite {
    /// The address for the QR code.
    pub fn url(&self) -> String {
        format!("{PAGE_URL}#{}", self.encode())
    }

    /// The login that belongs to `key`.
    pub fn login(key: [u8; KEY_BYTES]) -> IceLogin {
        // WebRTC asks for at least 22 characters. The key's own strength is what counts.
        IceLogin {
            name: "odyssey".to_owned(),
            password: format!("odyssey+{}", hex::encode(key)).repeat(2),
        }
    }

    /// What the page needs to connect to the computer.
    pub fn connection(&self) -> Connection {
        let IceLogin { name, password } = Self::login(self.key);
        let bytes = self.fingerprint.map(|byte| format!("{byte:02X}"));
        Connection {
            name,
            password,
            fingerprint: bytes.join(":"),
            addresses: self.addresses.iter().map(|a| (*a.ip(), a.port())).collect(),
            drop_box: self
                .drop_box
                .then(|| format!("drop/{}", DropBox::new(self.key, &self.fingerprint).id())),
        }
    }

    /// What follows the `#` in the page's address.
    pub fn encode(&self) -> String {
        let mut flags = 0;
        for (set, flag) in [
            (self.whole_picture, WHOLE_PICTURE),
            (self.drop_box, DROP_BOX),
            (self.picture == Picture::Projected, PROJECTED),
        ] {
            flags |= u8::from(set) * flag;
        }
        let mut bytes = vec![VERSION, flags];
        for side in self.size_m {
            let [_, rest @ ..] = hundredths(side).to_be_bytes();
            bytes.extend(rest);
        }
        bytes.extend(self.aspect.to_be_bytes());
        bytes.extend(self.key);
        bytes.extend(self.fingerprint);
        for address in &self.addresses {
            bytes.extend(address.ip().octets());
            bytes.extend(address.port().to_be_bytes());
        }
        BASE64_URL_SAFE_NO_PAD.encode(bytes)
    }

    /// Reads what [`Invite::encode`] wrote.
    ///
    /// # Errors
    ///
    /// Returns [`InviteError`] when the text is not an invite of this version.
    pub fn decode(text: &str) -> Result<Self, InviteError> {
        let bytes = BASE64_URL_SAFE_NO_PAD
            .decode(text)
            .map_err(|_error| InviteError::Damaged)?;
        let mut rest = bytes.as_slice();
        let [version, flags] = take(&mut rest)?;
        match version {
            0 => return Err(InviteError::Damaged),
            1..VERSION => return Err(InviteError::Older(version)),
            VERSION => {}
            _ => return Err(InviteError::Newer(version)),
        }
        let mut side = || -> Result<f64, InviteError> {
            let [a, b, c] = take::<SIZE_BYTES>(&mut rest)?;
            Ok(f64::from(u32::from_be_bytes([0, a, b, c])) / PER_METER)
        };
        let size_m = [side()?, side()?];
        let aspect = f64::from_be_bytes(take(&mut rest)?);
        let key = take(&mut rest)?;
        let fingerprint = take(&mut rest)?;
        let mut addresses = Vec::new();
        while !rest.is_empty() {
            let [a, b, c, d, high, low] = take::<ADDRESS_BYTES>(&mut rest)?;
            let port = u16::from_be_bytes([high, low]);
            addresses.push(SocketAddrV4::new(Ipv4Addr::new(a, b, c, d), port));
        }
        if size_m.contains(&0.0) || !ASPECTS.contains(&aspect) {
            return Err(InviteError::Damaged);
        }
        Ok(Self {
            size_m,
            aspect,
            picture: if flags & PROJECTED != 0 {
                Picture::Projected
            } else {
                Picture::Flat
            },
            whole_picture: flags & WHOLE_PICTURE != 0,
            drop_box: flags & DROP_BOX != 0,
            key,
            fingerprint,
            addresses,
        })
    }

    /// The screen to measure, as the phone knows it.
    pub fn screen(&self) -> Screen {
        Screen {
            size_m: self.size_m,
            pattern: Pattern::with_code(self.aspect, self.picture),
            whole_picture: self.whole_picture,
        }
    }
}

/// A length in hundredths of a millimeter, at most what three bytes hold (168 m).
pub(crate) fn hundredths(meters: f64) -> u32 {
    const MOST: f64 = 16_777_215.0;
    (meters * PER_METER).round().clamp(0.0, MOST) as u32
}

/// `size_m` as an invite holds it.
pub(crate) fn rounded(size_m: [f64; 2]) -> [f64; 2] {
    size_m.map(|side| f64::from(hundredths(side)) / PER_METER)
}

fn take<const N: usize>(bytes: &mut &[u8]) -> Result<[u8; N], InviteError> {
    let (first, rest) = bytes.split_first_chunk().ok_or(InviteError::Damaged)?;
    *bytes = rest;
    Ok(*first)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn invite(addresses: usize) -> Invite {
        let address = |i| SocketAddrV4::new(Ipv4Addr::new(192, 168, 1, 20 + i), 8766);
        Invite {
            size_m: [1.43921, 0.80956],
            aspect: 16.0 / 9.0,
            picture: if addresses % 3 == 0 {
                Picture::Projected
            } else {
                Picture::Flat
            },
            whole_picture: true,
            drop_box: addresses % 2 == 0,
            key: [1, 2, 3, 250, 251, 252],
            fingerprint: std::array::from_fn(|i| i as u8 * 7),
            addresses: (0..addresses as u8).map(address).collect(),
        }
    }

    #[test]
    fn a_phone_reads_what_the_code_holds() {
        for addresses in 0..=MAX_ADDRESSES {
            let invite = invite(addresses);
            assert_eq!(Invite::decode(&invite.encode()), Ok(invite));
        }
    }

    #[test]
    fn the_format_stays_the_same() {
        // The website's page and Desktop only fit together with the same format. If this has to
        // change, `VERSION` has to change too.
        for (addresses, text) in [
            (
                2,
                "AgMCMjEBPDw__HHHHHHHHAECA_r7_AAHDhUcIyoxOD9GTVRbYmlwd36FjJOaoaivtr3Ey9LZwKgBFCI-wKgBFSI-",
            ),
            (
                3,
                "AgUCMjEBPDw__HHHHHHHHAECA_r7_AAHDhUcIyoxOD9GTVRbYmlwd36FjJOaoaivtr3Ey9LZwKgBFCI-wKgBFSI-wKgBFiI-",
            ),
        ] {
            assert_eq!(invite(addresses).encode(), text);
        }
    }

    #[test]
    fn refuses_other_text_and_other_versions() {
        let text = invite(1).encode();
        for damaged in [
            "",
            "AQ",
            "not an invite",
            &text[1..],
            &text[..text.len() - 3],
        ] {
            assert_eq!(
                Invite::decode(damaged),
                Err(InviteError::Damaged),
                "{damaged}"
            );
        }
        let mut bytes = BASE64_URL_SAFE_NO_PAD.decode(text).unwrap();
        for (version, error) in [
            (VERSION + 1, InviteError::Newer(VERSION + 1)),
            (VERSION - 1, InviteError::Older(VERSION - 1)),
        ] {
            bytes[0] = version;
            let other = BASE64_URL_SAFE_NO_PAD.encode(&bytes);
            assert_eq!(Invite::decode(&other), Err(error));
        }
    }

    #[test]
    fn the_phone_expects_the_dots_the_screen_shows() {
        for (width, height) in [
            (1920, 1080),
            (1366, 768),
            (1024, 768),
            (3440, 1440),
            (1080, 1920),
        ] {
            for picture in [Picture::Flat, Picture::Projected] {
                let shown = Pattern::with_code(f64::from(width) / f64::from(height), picture);
                let invite = Invite {
                    // Measured by hand, so not quite the shape of the pixels.
                    size_m: [0.601, 0.337],
                    aspect: shown.aspect(),
                    picture,
                    ..invite(0)
                };
                let expected = Invite::decode(&invite.encode()).unwrap().screen().pattern;
                assert_eq!(expected, shown);
            }
        }
    }
}
