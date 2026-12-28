//! What comes of zeroing a tracker.

/// How a change to a tracker's zero ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ZeroOutcome {
    Done,
    /// Nobody knows where the tracker is, because its camera doesn't see the markers of a
    /// calibrated screen. Its zero is as before.
    NoAim,
    /// No zero was reset or removed since the last one was put back.
    NothingToPutBack,
    /// The zero stays in use, but only until the hub closes. Carries the reason.
    NotSaved(String),
    /// The hub took the request and didn't say how it ended. One older than this reply only sends
    /// a `ZeroResult` or `SaveZeroResult` event.
    Unknown,
}
