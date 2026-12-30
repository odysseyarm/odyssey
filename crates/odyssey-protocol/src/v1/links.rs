//! The links of a tracker to its hosts, and what belongs to the host on each of them, such as its
//! `Hello`. Trackers and the simulator share it.

use core::cell::Cell;

/// The link a request arrived on, and so where its answers go.
///
/// Since: Unreleased.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Link {
    /// USB bulk, in the connection with this number.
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
///
/// Since: Unreleased.
#[derive(Debug, Default)]
pub struct PerLink<T: Copy> {
    usb: Slot<T>,
    ble: Slot<T>,
}

/// The last value set on a link, and the connection or session it belongs to.
type Slot<T> = Cell<Option<(Link, T)>>;

impl<T: Copy + Default> PerLink<T> {
    /// The default for every host.
    ///
    /// Since: Unreleased.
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
    ///
    /// Since: Unreleased.
    pub fn get(&self, link: Link) -> T {
        match self.slot(link).get() {
            Some((owner, value)) if owner == link => value,
            _ => T::default(),
        }
    }

    /// Keeps `value` for the host that is on `link` now.
    ///
    /// Since: Unreleased.
    pub fn set(&self, link: Link, value: T) {
        self.slot(link).set(Some((link, value)));
    }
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
