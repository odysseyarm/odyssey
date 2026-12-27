//! What a person does to a dongle and a tracker in the pairing test, and when. The two processes
//! share only the simulated clock, so both follow this list.

use embassy_time::Duration;

/// Starts pairing one time.
pub(crate) struct Step {
    pub(crate) name: &'static str,
    pub(crate) secs: u64,
    /// Whether the dongle is told to pair as well. It keeps looking for its own tracker either way.
    pub(crate) on_dongle: bool,
    /// Who loses its bonds shortly before.
    pub(crate) forgets: Option<Side>,
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub(crate) enum Side {
    Dongle,
    Tracker,
}

/// Every step after the first starts while the two are connected. The gaps are longer than
/// [`PATIENCE`].
pub(crate) const STEPS: [Step; 5] = [
    Step {
        name: "first pairing",
        secs: 5,
        on_dongle: true,
        forgets: None,
    },
    Step {
        name: "pairing again on the tracker only",
        secs: 40,
        on_dongle: false,
        forgets: None,
    },
    Step {
        name: "pairing again on both",
        secs: 80,
        on_dongle: true,
        forgets: None,
    },
    Step {
        name: "pairing after the dongle forgot the tracker",
        secs: 120,
        on_dongle: true,
        forgets: Some(Side::Dongle),
    },
    Step {
        name: "pairing after the tracker forgot the dongle",
        secs: 160,
        on_dongle: true,
        forgets: Some(Side::Tracker),
    },
];

/// How long before the tracker the dongle is told to pair, and how long before that a side
/// forgets its bonds.
pub(crate) const LEAD: Duration = Duration::from_secs(1);
/// How long a pairing may take here, connection included.
pub(crate) const PATIENCE: Duration = Duration::from_secs(25);
/// How long the app lets a pairing take.
pub(crate) const PAIRING_WINDOW: Duration = Duration::from_secs(120);
