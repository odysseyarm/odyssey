//! The phone's side, for a page that measures on its own.

use image::RgbImage;

use crate::capture::{Capture, Progress, Taken};
use crate::drop_box::DropBox;
use crate::invite::{Connection, Invite, InviteError};
use crate::live::Look;
use crate::message::Message;
use crate::{MARKERS, Place, Solved, code};

/// Three photos on the phone, and what the computer has to hear about them.
pub struct Phone {
    invite: Invite,
    capture: Capture,
    solved: Option<Solved>,
}

impl std::fmt::Debug for Phone {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Phone")
            .field("invite", &self.invite)
            .field("progress", &self.capture.progress())
            .finish_non_exhaustive()
    }
}

impl Phone {
    /// Starts from what follows the `#` in the page's address.
    ///
    /// # Errors
    ///
    /// Returns [`InviteError`] if that is not an invite of this version.
    pub fn new(invite: &str) -> Result<Self, InviteError> {
        let invite = Invite::decode(invite)?;
        Ok(Self {
            capture: Capture::new(invite.screen()),
            invite,
            solved: None,
        })
    }

    pub fn connection(&self) -> Connection {
        self.invite.connection()
    }

    /// Looks at one picture of the live camera. `again` says that it is the last one in more
    /// detail, see [`Look::closer`].
    pub fn look(&mut self, image: &RgbImage, again: bool) -> Look {
        self.capture.look(image, again)
    }

    /// Checks a photo and keeps it. `more` are pictures from the same place, taken right after
    /// it. Returns what to tell the computer.
    pub fn add(&mut self, place: Place, taken: Taken, more: &[Taken]) -> Vec<String> {
        let (report, solved) = self.capture.add_image(place, taken, more, None);
        self.solved = solved;
        let mut lines = vec![Message::Photo { report }.to_line()];
        lines.extend(self.refused());
        lines
    }

    /// Takes six of the offered lights as the markers. Returns what to tell the computer.
    pub fn choose(&mut self, chosen: [usize; MARKERS]) -> Option<String> {
        self.solved = self.capture.choose(chosen);
        self.refused()
    }

    /// Drops the photo from `place`, to take it again.
    pub fn forget(&mut self, place: Place) {
        self.capture.forget(place);
        self.solved = None;
    }

    pub fn progress(&self) -> Progress {
        self.capture.progress()
    }

    /// The calibration for the computer, once there is one. The photo from the middle has to be
    /// sent ahead of it.
    pub fn solved(&self) -> Option<String> {
        Some(Message::solved(self.solved.as_ref()?)?.to_line())
    }

    /// The calibration and the photo from the middle, for the drop box, once there is one.
    /// `nonce` has to be random.
    pub fn sealed(&self, photo: &[u8], nonce: [u8; 12]) -> Option<Vec<u8>> {
        let drop_box = DropBox::new(self.invite.key, &self.invite.fingerprint);
        Some(drop_box.seal(&self.solved()?, photo, nonce))
    }

    /// The calibration as a code to type, once there is one. A code can't hold the shape of a
    /// projected picture.
    pub fn code(&self) -> Option<String> {
        let solved = self.solved.as_ref().filter(|s| s.surface.is_none())?;
        code::encode(solved.size_m, &solved.markers_m)
    }

    fn refused(&self) -> Option<String> {
        let problem = self.capture.progress().problem()?.to_owned();
        Some(Message::Refused { problem }.to_line())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Picture;
    use crate::capture::tests::{SIZE_M, bent, image, photo, target};

    #[test]
    fn a_phone_measures_a_screen_it_knows_from_the_code() {
        let invite = Invite {
            size_m: SIZE_M,
            aspect: SIZE_M[0] / SIZE_M[1],
            picture: Picture::Flat,
            whole_picture: true,
            drop_box: true,
            key: [7; 6],
            fingerprint: [9; 32],
            addresses: Vec::new(),
        };
        let mut phone = Phone::new(&invite.encode()).unwrap();
        for (place, side) in [(Place::Middle, 0.0), (Place::Left, -35.0)] {
            assert_eq!(phone.add(place, image(side).into(), &[]).len(), 1);
            assert_eq!((phone.solved(), phone.code()), (None, None));
        }
        phone.add(Place::Right, image(35.0).into(), &[]);
        let solved = phone.solved.as_ref().unwrap();
        let typed = Solved::from_code(target(), &phone.code().unwrap()).unwrap();
        for (typed, measured) in typed.markers_m.iter().zip(&solved.markers_m) {
            assert!((typed - measured).norm() < 0.005);
        }
        assert!(typed.photo.is_none() && typed.accuracy.is_none());
        typed.calibration().validate().unwrap();

        // The computer gets the same from the drop box, with a photo that was made smaller.
        let sealed = phone.sealed(&photo(0.0), [1; 12]).unwrap();
        let drop_box = DropBox::new(invite.key, &invite.fingerprint);
        let (line, jpeg) = drop_box.open(&sealed).unwrap();
        assert_eq!((Some(line), jpeg), (phone.solved(), photo(0.0)));

        // A code is too short for the shape of a projected picture.
        phone.solved.as_mut().unwrap().surface = Some(bent());
        assert_eq!(phone.code(), None);

        // Taking a photo again takes the calibration back.
        phone.forget(Place::Left);
        assert_eq!((phone.solved(), phone.code()), (None, None));
    }
}
