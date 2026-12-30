//! Which hosts said `Hello`.

use embassy_sync::blocking_mutex::Mutex;
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use odyssey_protocol::v1::{Link, PerLink};

/// Whether the host on each link speaks a compatible protocol, once it said `Hello`.
static HELLOS: Mutex<CriticalSectionRawMutex, PerLink<Option<bool>>> = Mutex::new(PerLink::new());

/// Remembers a `Hello` on `link`, and whether its host speaks a compatible protocol.
pub fn set_hello(link: Link, compatible: bool) {
    HELLOS.lock(|hellos| hellos.set(link, Some(compatible)));
}

/// Whether a host said `Hello` on `link`, compatible or not. That is enough to update the unit.
pub fn said_hello(link: Link) -> bool {
    HELLOS.lock(|hellos| hellos.get(link)).is_some()
}

/// Whether the host on `link` speaks a compatible protocol. Only then does it get reports and
/// answers to requests other than those for an update.
pub fn is_negotiated(link: Link) -> bool {
    HELLOS.lock(|hellos| hellos.get(link)) == Some(true)
}
