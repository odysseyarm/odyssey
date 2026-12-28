//! The links to a host, and what belongs to the host on each of them, such as its `Hello`.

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

/// A `T` for the host on each link.
///
/// It ends with that host's connection or session: the next host on the link starts with the
/// default. State that belongs to a host goes in here, so that no host gets what another one set
/// up. A new kind of link needs a [`Link`] and a slot here.
#[derive(Debug, Default)]
pub struct PerLink<T: Copy> {
    usb: Slot<T>,
    ble: Slot<T>,
}

/// The last value set on a link, and the connection or session it belongs to.
type Slot<T> = Cell<Option<(Link, T)>>;

impl<T: Copy + Default> PerLink<T> {
    pub const fn new() -> Self {
        Self {
            usb: Cell::new(None),
            ble: Cell::new(None),
        }
    }

    fn slot(&self, link: Link) -> &Slot<T> {
        match link {
            Link::Usb { .. } => &self.usb,
            Link::Ble { .. } => &self.ble,
        }
    }

    /// What was set for `link` in this very connection or session, or else the default.
    pub fn get(&self, link: Link) -> T {
        match self.slot(link).get() {
            Some((owner, value)) if owner == link => value,
            _ => T::default(),
        }
    }

    pub fn set(&self, link: Link, value: T) {
        self.slot(link).set(Some((link, value)));
    }
}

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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_value_belongs_to_one_connection() {
        let hellos = PerLink::<Option<bool>>::new();
        let (usb, ble) = (Link::Usb { generation: 3 }, Link::Ble { session: 3 });
        assert_eq!(hellos.get(usb), None);
        hellos.set(usb, Some(true));
        assert_eq!(hellos.get(usb), Some(true));
        assert_eq!(hellos.get(ble), None);
        assert_eq!(hellos.get(Link::Usb { generation: 4 }), None);
        hellos.set(ble, Some(false));
        assert_eq!(hellos.get(ble), Some(false));
        assert_eq!(hellos.get(usb), Some(true));
        // The next host on USB has to introduce itself, too.
        hellos.set(Link::Usb { generation: 4 }, Some(false));
        assert_eq!(hellos.get(usb), None);
    }
}
