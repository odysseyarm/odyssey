use odyssey_protocol::v1::{Capabilities, Hello};

/// Who decides which link a unit streams its reports over.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TransportSelection {
    /// The firmware: USB while a host has the cable configured, BLE otherwise. Stream
    /// subscriptions are shared by both links, `SetTransportMode` changes nothing, and
    /// the BLE link stays connected (and idle) while USB carries the reports.
    Automatic,
    /// The user: the mode stored in the unit's settings, changed by `SetTransportMode`
    /// and applied after a reboot.
    Manual,
}

impl TransportSelection {
    /// A unit that lists `AUTO_TRANSPORT` in its `Hello` picks its own link; any other
    /// unit leaves the choice to the user.
    pub(super) fn for_hello(hello: &Hello) -> Self {
        if hello.capabilities.contains(Capabilities::AUTO_TRANSPORT) {
            Self::Automatic
        } else {
            Self::Manual
        }
    }
}

#[cfg(test)]
mod tests {
    use odyssey_protocol::v1::DeviceKind;

    use super::*;

    fn hello(capabilities: Capabilities) -> Hello {
        Hello::new(
            DeviceKind::Tracker,
            0x5211,
            [0; 6],
            [1, 0, 0],
            "1.0.0".parse().expect("short enough"),
            capabilities,
            512,
        )
        .negotiate(odyssey_protocol::v1::HostHello {
            protocol: odyssey_protocol::PROTOCOL_RANGE,
        })
    }

    #[test]
    fn only_a_hello_listing_auto_transport_selects_automatically() {
        assert_eq!(
            TransportSelection::for_hello(&hello(Capabilities::AUTO_TRANSPORT)),
            TransportSelection::Automatic
        );
        assert_eq!(
            TransportSelection::for_hello(&hello(Capabilities::default())),
            TransportSelection::Manual
        );
    }
}
