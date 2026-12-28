//! The number of a screen.

/// Highest screen id a hub tracks. Ids run `0..=MAX_SCREEN_ID`.
pub const MAX_SCREEN_ID: u8 = 5;

/// The number of a screen. It counts from zero, and people see it counted from one. So it has no
/// `Display`: [`Self::get`] is for files and logs, and the apps have labels for people.
///
/// It can be above [`MAX_SCREEN_ID`], because a newer hub can track more screens than the app that
/// talks to it knows. [`Self::is_tracked`] tells.
///
/// Since: Unreleased.
#[cfg_attr(
    feature = "serde",
    derive(serde::Serialize, serde::Deserialize),
    serde(transparent)
)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ScreenId(u8);

impl ScreenId {
    /// How many screens a hub tracks.
    pub const COUNT: usize = MAX_SCREEN_ID as usize + 1;

    pub const fn new(id: u8) -> Self {
        Self(id)
    }

    /// The id of every screen that a hub tracks, in order.
    pub fn all() -> impl DoubleEndedIterator<Item = Self> + ExactSizeIterator {
        (0..Self::COUNT as u8).map(Self)
    }

    pub const fn get(self) -> u8 {
        self.0
    }

    /// Whether a hub tracks this screen.
    pub const fn is_tracked(self) -> bool {
        self.0 <= MAX_SCREEN_ID
    }

    /// Its place in a list of screens. Below [`Self::COUNT`] when [`Self::is_tracked`].
    pub const fn index(self) -> usize {
        self.0 as usize
    }
}

impl From<u8> for ScreenId {
    fn from(id: u8) -> Self {
        Self(id)
    }
}

impl TryFrom<u32> for ScreenId {
    type Error = core::num::TryFromIntError;

    fn try_from(id: u32) -> Result<Self, Self::Error> {
        u8::try_from(id).map(Self)
    }
}

impl From<ScreenId> for u8 {
    fn from(id: ScreenId) -> Self {
        id.0
    }
}

impl From<ScreenId> for u32 {
    fn from(id: ScreenId) -> Self {
        id.0.into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_hub_tracks_the_ids_up_to_the_highest() {
        let ids: Vec<u8> = ScreenId::all().map(ScreenId::get).collect();
        assert_eq!(ids, [0, 1, 2, 3, 4, 5]);
        assert_eq!(ids.len(), ScreenId::COUNT);
        assert!(ScreenId::all().all(ScreenId::is_tracked));
        assert!(!ScreenId::new(MAX_SCREEN_ID + 1).is_tracked());
        // It isn't cut off to a number that fits.
        ScreenId::try_from(256_u32).unwrap_err();
    }

    #[cfg(feature = "serde_json")]
    #[test]
    fn files_hold_the_bare_number() {
        let id = ScreenId::new(3);
        assert_eq!(serde_json::to_string(&id).unwrap(), "3");
        assert_eq!(serde_json::from_str::<ScreenId>("3").unwrap(), id);
    }
}
