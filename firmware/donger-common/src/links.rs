//! The two links to a host, and what the host on each of them said in its `Hello`.

use core::cell::Cell;

use embassy_sync::blocking_mutex::Mutex;
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;

/// The link a request arrived on, and so where its answers go.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Link {
    /// USB bulk, in the connection numbered by [`usb_connection::generation`].
    ///
    /// [`usb_connection::generation`]: crate::usb_connection::generation
    Usb {
        /// Connection the request arrived in; an answer for an older one is dropped.
        generation: u32,
    },
    /// BLE L2CAP, in the session with this number.
    Ble {
        /// Session the request arrived in.
        session: u32,
    },
}

static HELLOS: Mutex<CriticalSectionRawMutex, Hellos> = Mutex::new(Hellos::new());

/// Remembers a `Hello` on `link`, and whether its host speaks a compatible protocol.
pub fn set_hello(link: Link, compatible: bool) {
    HELLOS.lock(|hellos| hellos.set(link, compatible));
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

/// The number of the connection or session that said `Hello` last, and whether it is compatible.
type LastHello = Cell<Option<(u32, bool)>>;

struct Hellos {
    usb: LastHello,
    ble: LastHello,
}

impl Hellos {
    const fn new() -> Self {
        Self {
            usb: Cell::new(None),
            ble: Cell::new(None),
        }
    }

    fn last(&self, link: Link) -> (&LastHello, u32) {
        match link {
            Link::Usb { generation } => (&self.usb, generation),
            Link::Ble { session } => (&self.ble, session),
        }
    }

    fn set(&self, link: Link, compatible: bool) {
        let (last, id) = self.last(link);
        last.set(Some((id, compatible)));
    }

    fn get(&self, link: Link) -> Option<bool> {
        let (last, id) = self.last(link);
        let (hello_id, compatible) = last.get()?;
        (hello_id == id).then_some(compatible)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_hello_counts_only_for_its_own_connection() {
        let hellos = Hellos::new();
        let (usb, ble) = (Link::Usb { generation: 3 }, Link::Ble { session: 3 });
        assert_eq!(hellos.get(usb), None);
        hellos.set(usb, true);
        assert_eq!(hellos.get(usb), Some(true));
        assert_eq!(hellos.get(ble), None);
        assert_eq!(hellos.get(Link::Usb { generation: 4 }), None);
        hellos.set(ble, false);
        assert_eq!(hellos.get(ble), Some(false));
        assert_eq!(hellos.get(usb), Some(true));
        // The next host on USB has to introduce itself, too.
        hellos.set(Link::Usb { generation: 4 }, false);
        assert_eq!(hellos.get(usb), None);
    }
}
