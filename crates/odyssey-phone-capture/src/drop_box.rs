//! Hands a result over through the website, for a phone and a computer that both have internet
//! but can't reach each other, such as on guest Wi-Fi.
//!
//! The phone leaves the result at an address that only the QR code gives away, and the computer
//! looks there every other second. The result is encrypted with a key that also comes from the
//! QR code, so the website can't read it. The website forgets it once the computer has it, or
//! after ten minutes. Its side is in the website's repository, in `worker/drop-box/`.

use aes_gcm::aead::{Aead as _, KeyInit as _, Payload};
use aes_gcm::{Aes256Gcm, Key};
use base64::Engine as _;
use base64::prelude::BASE64_URL_SAFE_NO_PAD;
use hkdf::Hkdf;
use sha2::Sha256;

use crate::invite::VERSION;

pub(crate) type Nonce = [u8; 12];

/// What is at the start of the encrypted part: the length of the line.
const LENGTH_BYTES: usize = 4;

/// Where one QR code's result goes, and the key to it.
pub(crate) struct DropBox {
    id: String,
    cipher: Aes256Gcm,
}

/// Why something from the drop box can't be used.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub(crate) enum OpenError {
    #[error("not encrypted with this key")]
    Damaged,
    #[error("left by a page of the newer version {0}")]
    Newer(u8),
}

impl DropBox {
    /// Takes both secrets of an invite. The website never sees either: `key` alone would be short
    /// enough to guess for someone who has the result.
    pub(crate) fn new(key: [u8; 6], fingerprint: &[u8; 32]) -> Self {
        let secret = [key.as_slice(), fingerprint].concat();
        let secret = Hkdf::<Sha256>::new(None, &secret);
        let derive = |purpose: &[u8], bytes: &mut [u8]| {
            secret
                .expand(purpose, bytes)
                .expect("a short output is always possible");
        };
        let mut id = [0; 16];
        derive(b"odyssey drop box: address", &mut id);
        let mut key = [0; 32];
        derive(b"odyssey drop box: key", &mut key);
        Self {
            id: BASE64_URL_SAFE_NO_PAD.encode(id),
            cipher: Aes256Gcm::new(&Key::<Aes256Gcm>::from(key)),
        }
    }

    pub(crate) fn id(&self) -> &str {
        &self.id
    }

    /// Encrypts a message and the photo that goes with it.
    pub(crate) fn seal(&self, line: &str, photo: &[u8], nonce: Nonce) -> Vec<u8> {
        let length = line.len() as u32;
        let content = [&length.to_be_bytes(), line.as_bytes(), photo].concat();
        let payload = Payload {
            msg: &content,
            aad: &[VERSION],
        };
        let sealed = self
            .cipher
            .encrypt(&nonce.into(), payload)
            .expect("a photo is never too long");
        [&[VERSION], nonce.as_slice(), &sealed].concat()
    }

    /// The message and the photo in what [`DropBox::seal`] made.
    pub(crate) fn open(&self, sealed: &[u8]) -> Result<(String, Vec<u8>), OpenError> {
        let (&version, rest) = sealed.split_first().ok_or(OpenError::Damaged)?;
        let (nonce, sealed) = rest
            .split_first_chunk::<{ size_of::<Nonce>() }>()
            .ok_or(OpenError::Damaged)?;
        if version > VERSION {
            return Err(OpenError::Newer(version));
        }
        let payload = Payload {
            msg: sealed,
            aad: &[version],
        };
        let content = self
            .cipher
            .decrypt(&(*nonce).into(), payload)
            .map_err(|_error| OpenError::Damaged)?;
        let split = || {
            let (length, rest) = content.split_first_chunk::<LENGTH_BYTES>()?;
            let (line, photo) = rest.split_at_checked(u32::from_be_bytes(*length) as usize)?;
            Some((str::from_utf8(line).ok()?.to_owned(), photo.to_vec()))
        };
        split().ok_or(OpenError::Damaged)
    }
}

#[cfg(feature = "drop-box")]
pub(crate) use collect::collect;

#[cfg(feature = "drop-box")]
mod collect {
    use std::sync::Arc;
    use std::time::Duration;

    use reqwest::{Client, StatusCode, header};
    use tokio::sync::mpsc;
    use tokio::task::spawn_blocking;
    use tokio::time::sleep;

    use super::{DropBox, OpenError};
    use crate::message::{UPDATE, receive};
    use crate::{Event, Target};

    const LOOK_EVERY: Duration = Duration::from_secs(2);
    /// While the website can't be reached or says that this is too often.
    const WAIT_AFTER_ERROR: Duration = Duration::from_secs(10);
    const TIMEOUT: Duration = Duration::from_secs(20);
    /// The website takes no more than this.
    const MAX_BYTES: usize = 1024 * 1024;

    /// Looks for results at `website` until the receiver of `events` is dropped.
    pub(crate) async fn collect(
        drop_box: DropBox,
        website: String,
        target: Target,
        events: mpsc::Sender<Event>,
    ) {
        let client = Client::builder()
            .timeout(TIMEOUT)
            .redirect(reqwest::redirect::Policy::none())
            .build();
        let client = match client {
            Ok(client) => client,
            Err(error) => {
                tracing::warn!("couldn't look for the phone's result online: {error}");
                return;
            }
        };
        let url = format!("{website}drop/{}", drop_box.id());
        let drop_box = Arc::new(drop_box);
        let mut said = false;
        while !events.is_closed() {
            let wait = match look(&client, &url).await {
                Ok(None) => LOOK_EVERY,
                Ok(Some(sealed)) => {
                    let drop_box = Arc::clone(&drop_box);
                    let read = spawn_blocking(move || read(&drop_box, target, &sealed));
                    if let Ok(Some(event)) = read.await {
                        let _ = events.send(event).await;
                    }
                    // Lets the phone know, and removes what can't be read.
                    if let Err(error) = client.delete(&url).send().await {
                        tracing::warn!("couldn't clear the drop box: {}", error.without_url());
                    }
                    LOOK_EVERY
                }
                Err(error) => {
                    if !said {
                        tracing::info!("no phone results from the internet: {error}");
                        said = true;
                    }
                    WAIT_AFTER_ERROR
                }
            };
            sleep(wait).await;
        }
    }

    /// What the phone left, if it did. The error says why the website is no help, without its
    /// address, which is a secret.
    async fn look(client: &Client, url: &str) -> Result<Option<Vec<u8>>, String> {
        let plain = |error: reqwest::Error| error.without_url().to_string();
        let mut response = client.get(url).send().await.map_err(plain)?;
        // Without the drop box, the website answers with its page for a wrong address.
        let is_drop_box = response.headers().contains_key("x-drop-box");
        match response.status() {
            StatusCode::NOT_FOUND if is_drop_box => return Ok(None),
            StatusCode::OK if is_drop_box => {}
            status => return Err(format!("the website answered {status}")),
        }
        let length = response.headers().get(header::CONTENT_LENGTH).cloned();
        tracing::info!("a phone left a result of {length:?} bytes online");
        let mut sealed = Vec::new();
        while let Some(piece) = response.chunk().await.map_err(plain)? {
            sealed.extend(piece);
            if sealed.len() > MAX_BYTES {
                return Err("too much in the drop box".into());
            }
        }
        Ok(Some(sealed))
    }

    fn read(drop_box: &DropBox, target: Target, sealed: &[u8]) -> Option<Event> {
        match drop_box.open(sealed) {
            Ok((line, photo)) => receive(target, &line, &photo).0,
            Err(OpenError::Newer(_)) => Some(Event::Refused(UPDATE.into())),
            Err(error) => {
                tracing::warn!("couldn't read what was in the drop box: {error}");
                None
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_key_from_the_code_opens_a_result() {
        let drop_box = DropBox::new([1; 6], &[2; 32]);
        let sealed = drop_box.seal("a line", b"a photo", [3; 12]);
        let opened = drop_box.open(&sealed);
        assert_eq!(opened, Ok(("a line".to_owned(), b"a photo".to_vec())));
        for other in [
            DropBox::new([1; 6], &[9; 32]),
            DropBox::new([9; 6], &[2; 32]),
        ] {
            assert_ne!(other.id(), drop_box.id());
            assert_eq!(other.open(&sealed), Err(OpenError::Damaged));
        }
        // The website only sees where it is and how long.
        assert!(!sealed.windows(4).any(|part| part == b"line"));
        assert_eq!(drop_box.id().len(), 22);
    }

    #[test]
    fn notices_changes_and_newer_pages() {
        let drop_box = DropBox::new([1; 6], &[2; 32]);
        let sealed = drop_box.seal("a line", b"a photo", [3; 12]);
        for i in 1..sealed.len() {
            let mut changed = sealed.clone();
            changed[i] ^= 1;
            assert_eq!(drop_box.open(&changed), Err(OpenError::Damaged));
            assert_eq!(drop_box.open(&sealed[..i]), Err(OpenError::Damaged));
        }
        let mut newer = sealed;
        newer[0] = VERSION + 1;
        assert_eq!(drop_box.open(&newer), Err(OpenError::Newer(VERSION + 1)));
    }
}
