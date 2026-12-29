//! The pairing window of a tracker: who asked for it, how long it stays open, and how it ends.

use embassy_time::Instant;
use odyssey_protocol::v1::PairingError;

/// A host's Bluetooth address, which also names its bond.
pub type Address = [u8; 6];

/// The host that asked for the window and learns how it ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Requester {
    /// The one on this USB connection. A later connection doesn't get the result.
    Usb { generation: u32 },
    /// Whichever host has the Bluetooth link then, because opening the window drops the link.
    Ble,
}

/// What asking for a window did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Opened {
    /// The tracker has to drop its link and advertise for a new host.
    New,
    /// A window was open already. Only its time starts over.
    Again,
    /// There is no room for another bond.
    Full(End),
}

/// How a window ended, for the host that asked for it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct End {
    pub requester: Requester,
    pub result: Result<Address, PairingError>,
    /// Whether a host may be in the middle of pairing. Its link has to go.
    pub drops_link: bool,
}

/// The pairing window.
///
/// It ends once, with whatever happens first, and the last host that asked for it gets that one
/// [`End`]. No new bond may be stored from then on.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Pairing(State);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum State {
    #[default]
    Closed,
    Open {
        requester: Requester,
        deadline: Instant,
        /// New hosts can see the tracker.
        visible: bool,
    },
    /// A host ended it, and the requester doesn't know yet.
    Ended(End),
}

impl Pairing {
    #[must_use]
    pub const fn new() -> Self {
        Self(State::Closed)
    }

    /// `requester` asks for a window until `deadline`. `full` says that every bond is in use.
    pub fn open(&mut self, requester: Requester, deadline: Instant, full: bool) -> Opened {
        match &mut self.0 {
            State::Open {
                requester: current,
                deadline: end,
                ..
            } => {
                (*current, *end) = (requester, deadline);
                Opened::Again
            }
            // A host has just paired, which is what this requester wants too.
            State::Ended(end) if end.result.is_ok() => {
                end.requester = requester;
                Opened::Again
            }
            State::Closed | State::Ended(_) if full => {
                self.0 = State::Closed;
                Opened::Full(End {
                    requester,
                    result: Err(PairingError::BondsFull),
                    drops_link: false,
                })
            }
            State::Closed | State::Ended(_) => {
                self.0 = State::Open {
                    requester,
                    deadline,
                    visible: false,
                };
                Opened::New
            }
        }
    }

    /// Whether a new host may pair.
    #[must_use]
    pub const fn is_open(&self) -> bool {
        matches!(self.0, State::Open { .. })
    }

    /// The tracker advertises that a new host can pair.
    pub fn advertised(&mut self) {
        if let State::Open { visible, .. } = &mut self.0 {
            *visible = true;
        }
    }

    /// Whether a window is open that no host can see yet.
    #[must_use]
    pub const fn is_hidden(&self) -> bool {
        matches!(self.0, State::Open { visible: false, .. })
    }

    /// `host` is connected with a stored bond. Returns whether that ended the window.
    pub fn paired(&mut self, host: Address) -> bool {
        self.end_by_host(Ok(host))
    }

    /// The bond of a host that paired had no room. The caller drops its link.
    pub fn no_room(&mut self) {
        self.end_by_host(Err(PairingError::BondsFull));
    }

    fn end_by_host(&mut self, result: Result<Address, PairingError>) -> bool {
        let State::Open { requester, .. } = self.0 else {
            return false;
        };
        self.0 = State::Ended(End {
            requester,
            result,
            drops_link: false,
        });
        true
    }

    /// `asker` cancels the window, and learns so itself if there is none. If a host was faster, that
    /// is still the result.
    pub fn cancel(&mut self, asker: Requester) -> End {
        let (requester, drops_link) = match core::mem::take(&mut self.0) {
            State::Ended(end) => return end,
            State::Open { requester, .. } => (requester, true),
            State::Closed => (asker, false),
        };
        End {
            requester,
            result: Err(PairingError::Cancelled),
            drops_link,
        }
    }

    /// How the window has ended by `now`, once. Ask again after every change and at
    /// [`Self::deadline`].
    pub fn poll_end(&mut self, now: Instant) -> Option<End> {
        let end = match self.0 {
            State::Ended(end) => end,
            State::Open {
                requester,
                deadline,
                ..
            } if now >= deadline => End {
                requester,
                result: Err(PairingError::Timeout),
                drops_link: true,
            },
            State::Open { .. } | State::Closed => return None,
        };
        self.0 = State::Closed;
        Some(end)
    }

    /// When the window ends by itself.
    #[must_use]
    pub const fn deadline(&self) -> Option<Instant> {
        match self.0 {
            State::Open { deadline, .. } => Some(deadline),
            State::Closed | State::Ended(_) => None,
        }
    }
}

#[cfg(test)]
mod tests;
