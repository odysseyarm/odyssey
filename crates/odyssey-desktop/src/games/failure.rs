//! The reasons a game operation fails, as the Games page words them.

use std::fmt::Display;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Reason {
    Unreachable,
    Damaged,
    Unreadable,
    Invalid,
    WrongPlatform,
    WrongGame,
    Busy,
    InUse,
    Disk,
    NoStart,
    Crashed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Failure {
    pub reason: Reason,
    /// The technical cause, shown in small print under the advice.
    pub detail: String,
}

impl Failure {
    pub(crate) fn new(reason: Reason, detail: impl Display) -> Self {
        let detail = detail.to_string();
        tracing::warn!("Game operation failed ({reason:?}): {detail}");
        Self { reason, detail }
    }

    /// The sentence that follows "Couldn't install the game." A crash has none, because the row
    /// words it on its own.
    pub(crate) fn advice(&self) -> &'static str {
        match self.reason {
            Reason::Unreachable => "Check your internet connection, then try again.",
            Reason::Damaged => "The download is damaged. Try again.",
            Reason::Unreadable => "Odyssey couldn't read the file. Choose it again.",
            Reason::Invalid => "The zip file isn't a valid Odyssey game.",
            Reason::WrongPlatform => "The game is for a different kind of computer.",
            Reason::WrongGame => "The zip file holds a different game or version than expected.",
            Reason::Busy => "Wait for Odyssey to finish with this game, then try again.",
            Reason::InUse => "Close the game, then try again.",
            Reason::Disk => "Check that this computer has enough free disk space, then try again.",
            Reason::NoStart => "Remove the game and install it again.",
            Reason::Crashed => "",
        }
    }
}
