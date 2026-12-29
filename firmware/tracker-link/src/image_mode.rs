//! Who has the camera of an ATS Lite while it sends pictures over USB, and what the host learns.

use embassy_time::{Duration, Instant};
use odyssey_protocol::image::{
    IMAGE_LEASE_TIMEOUT_MS, ImageCommand, ImageStatus, ImageStatusCode, ImageStreamConfig,
};

/// How long a session lives on after the host was last heard.
const LEASE: Duration = Duration::from_millis(IMAGE_LEASE_TIMEOUT_MS);

/// One image session.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Session {
    /// The number that the host gave it. A new host may use the same one again.
    pub generation: u32,
    /// The USB connection it runs on.
    pub usb_generation: u32,
}

/// Why a session ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum End {
    /// The host asked for it.
    Stopped,
    /// The host was silent for too long.
    Expired,
    /// The camera failed, or a picture couldn't be sent.
    Failed,
    /// The USB connection is gone, and nobody waits for an answer.
    Disconnected,
}

/// What a command of the host leads to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    /// Save the camera's settings and take pictures.
    Start(Session, ImageStreamConfig),
    /// Take no more pictures. The session has ended.
    Stop,
    Answer(ImageStatus),
}

/// Whether the camera tracks or takes pictures.
///
/// After a session, the camera has to get its settings back, which can fail and is tried again.
/// Until then, no setting may change, because that would overwrite it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ImageMode(State);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum State {
    #[default]
    Tracking,
    Capturing {
        session: Session,
        deadline: Instant,
    },
    /// The camera doesn't have its settings back yet. `ended` is the session whose host still has to
    /// learn how it ended.
    Restoring {
        ended: Option<(u32, End)>,
    },
}

impl ImageMode {
    #[must_use]
    pub const fn new() -> Self {
        Self(State::Tracking)
    }

    /// The host on USB connection `usb_generation` sent `command`.
    pub fn command(
        &mut self,
        now: Instant,
        command: ImageCommand,
        usb_generation: u32,
    ) -> Option<Action> {
        let answer = |generation, status| Some(Action::Answer(ImageStatus { generation, status }));
        match (&mut self.0, command) {
            // Queued by a host that is gone, or by the next one before this session has ended.
            (State::Capturing { session, .. }, _) if session.usb_generation != usb_generation => {
                None
            }
            (State::Capturing { session, deadline }, ImageCommand::Renew { generation }) => {
                // One that comes too late doesn't bring the session back.
                if generation == session.generation && now < *deadline {
                    *deadline = now + LEASE;
                }
                None
            }
            (State::Capturing { session, .. }, ImageCommand::Stop { generation }) => {
                if generation != session.generation {
                    return answer(generation, ImageStatusCode::Stopped);
                }
                self.end(End::Stopped);
                Some(Action::Stop)
            }
            (State::Capturing { .. }, ImageCommand::Start { generation, .. }) => {
                answer(generation, ImageStatusCode::Busy)
            }
            (State::Tracking | State::Restoring { .. }, ImageCommand::Renew { .. }) => None,
            (State::Tracking, ImageCommand::Stop { generation }) => {
                answer(generation, ImageStatusCode::Stopped)
            }
            (State::Tracking, ImageCommand::Start { generation, config }) => {
                let session = Session {
                    generation,
                    usb_generation,
                };
                self.0 = State::Capturing {
                    session,
                    deadline: now + LEASE,
                };
                Some(Action::Start(session, config))
            }
            (
                State::Restoring { .. },
                ImageCommand::Stop { generation } | ImageCommand::Start { generation, .. },
            ) => answer(generation, ImageStatusCode::CaptureError),
        }
    }

    /// Ends the session that runs, if there is one. The caller gives the camera its settings back
    /// and calls [`Self::restored`].
    pub fn end(&mut self, end: End) {
        if let State::Capturing { session, .. } = self.0 {
            self.0 = State::Restoring {
                ended: Some((session.generation, end)),
            };
        }
    }

    /// Ends the session if its host was silent for too long. Returns whether it did.
    pub fn expire(&mut self, now: Instant) -> bool {
        let expired = self.deadline().is_some_and(|deadline| now >= deadline);
        if expired {
            self.end(End::Expired);
        }
        expired
    }

    /// When to call [`Self::expire`].
    #[must_use]
    pub const fn deadline(&self) -> Option<Instant> {
        match self.0 {
            State::Capturing { deadline, .. } => Some(deadline),
            State::Tracking | State::Restoring { .. } => None,
        }
    }

    /// Whether the pictures of `session` may go out.
    #[must_use]
    pub fn is_capturing(&self, session: Session) -> bool {
        matches!(self.0, State::Capturing { session: current, .. } if current == session)
    }

    /// Whether the camera tracks, and its settings may change.
    #[must_use]
    pub const fn is_tracking(&self) -> bool {
        matches!(self.0, State::Tracking)
    }

    /// Whether the camera has to get its settings back.
    #[must_use]
    pub const fn needs_restore(&self) -> bool {
        matches!(self.0, State::Restoring { .. })
    }

    /// The camera got its settings back, or it failed to and has to try again. Returns what to tell
    /// the host about its session, once.
    pub fn restored(&mut self, ok: bool) -> Option<ImageStatus> {
        let State::Restoring { ended } = self.0 else {
            return None;
        };
        self.0 = if ok {
            State::Tracking
        } else {
            State::Restoring { ended: None }
        };
        let (generation, end) = ended?;
        let status = match end {
            End::Disconnected => return None,
            End::Stopped if ok => ImageStatusCode::Stopped,
            End::Expired if ok => ImageStatusCode::LeaseExpired,
            End::Stopped | End::Expired | End::Failed => ImageStatusCode::CaptureError,
        };
        Some(ImageStatus { generation, status })
    }
}

#[cfg(test)]
mod tests;
