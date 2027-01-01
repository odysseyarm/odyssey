//! [`Phone`] for JavaScript. Pictures come in as RGBA pixels, and every answer is JSON, as
//! `web/worker.js` passes it on to the page.

use image::RgbImage;
use wasm_bindgen::prelude::*;

use crate::invite::InviteError;
use crate::{Held, MARKERS, Phone, Place, Taken};

/// One screen being measured.
#[wasm_bindgen]
#[derive(Debug)]
pub struct Session(Phone);

#[wasm_bindgen]
impl Session {
    /// Starts from what follows the `#` in the page's address.
    ///
    /// # Errors
    ///
    /// Throws `newer` for a code that this page is too old for, `older` for one from an app that is
    /// too old for this page, and `damaged` for anything else.
    #[wasm_bindgen(constructor)]
    pub fn new(invite: &str) -> Result<Self, JsError> {
        Phone::new(invite).map(Self).map_err(|error| {
            JsError::new(match error {
                InviteError::Newer(_) => "newer",
                InviteError::Older(_) => "older",
                InviteError::Damaged => "damaged",
            })
        })
    }

    pub fn connection(&self) -> String {
        json(&self.0.connection())
    }

    /// Looks at a picture from the live camera. `again` says that it is the last one in more
    /// detail.
    pub fn look(&mut self, rgba: &[u8], width: u32, again: bool) -> String {
        json(&self.0.look(&picture(rgba, width), again))
    }

    /// Takes a photo from `place` and returns the lines to send to the computer. Pictures that
    /// were taken right after it follow it in `rgba`, each `width` by `height` pixels too. `held`
    /// has `beta` and `gamma` of a `DeviceOrientationEvent` for each picture, or NaN.
    ///
    /// # Errors
    ///
    /// Throws if there is no such place or no photo.
    pub fn add(
        &mut self,
        place: &str,
        rgba: &[u8],
        width: u32,
        height: u32,
        held: &[f64],
    ) -> Result<String, JsError> {
        let size = 4 * width as usize * height as usize;
        let (held, _) = held.as_chunks::<2>();
        let mut pictures = rgba.chunks(size.max(1)).enumerate().map(|(i, rgba)| Taken {
            image: picture(rgba, width),
            held: held.get(i).copied().and_then(self::held),
        });
        let photo = pictures.next().ok_or(JsError::new("no photo"))?;
        let more: Vec<Taken> = pictures.collect();
        Ok(json(&self.0.add(self::place(place)?, photo, &more)))
    }

    /// Takes six of the lights as the markers and returns the lines to send to the computer.
    ///
    /// # Errors
    ///
    /// Throws if these are not six.
    pub fn choose(&mut self, chosen: &[u32]) -> Result<String, JsError> {
        let chosen: [u32; MARKERS] = chosen.try_into()?;
        Ok(json(&self.0.choose(chosen.map(|i| i as usize)).as_slice()))
    }

    /// Drops the photo from `place`, to take it again.
    ///
    /// # Errors
    ///
    /// Throws if there is no such place.
    pub fn forget(&mut self, place: &str) -> Result<(), JsError> {
        self.0.forget(self::place(place)?);
        Ok(())
    }

    pub fn progress(&self) -> String {
        json(&self.0.progress())
    }

    pub fn solved(&self) -> Option<String> {
        self.0.solved()
    }

    /// The result for the drop box. `nonce` is 12 random bytes.
    ///
    /// # Errors
    ///
    /// Throws if `nonce` has another length.
    pub fn sealed(&self, photo: &[u8], nonce: &[u8]) -> Result<Option<Vec<u8>>, JsError> {
        Ok(self.0.sealed(photo, nonce.try_into()?))
    }

    pub fn code(&self) -> Option<String> {
        self.0.code()
    }
}

fn place(name: &str) -> Result<Place, JsError> {
    Ok(match name {
        "left" => Place::Left,
        "middle" => Place::Middle,
        "right" => Place::Right,
        _ => return Err(JsError::new("not a place")),
    })
}

fn held([beta_deg, gamma_deg]: [f64; 2]) -> Option<Held> {
    (beta_deg.is_finite() && gamma_deg.is_finite()).then_some(Held {
        beta_deg,
        gamma_deg,
    })
}

fn picture(rgba: &[u8], width: u32) -> RgbImage {
    let (pixels, _) = rgba.as_chunks::<4>();
    let height = (pixels.len() as u32).checked_div(width).unwrap_or(0);
    let rgb = pixels.iter().flat_map(|&[r, g, b, _]| [r, g, b]).collect();
    RgbImage::from_raw(width, height, rgb).unwrap_or_default()
}

fn json(value: &impl serde::Serialize) -> String {
    serde_json::to_string(value).expect("plain data is always valid JSON")
}
