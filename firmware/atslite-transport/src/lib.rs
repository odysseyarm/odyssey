//! Transport choice for packets leaving an ATSlite.
//!
//! The device has no stored transport mode. Streamed reports go over USB once a
//! USB host has switched some on, and over BLE otherwise, like a wireless mouse
//! that switches to its cable when plugged in. `donger_common::streams` decides
//! that. The BLE link stays up meanwhile, so unplugging moves the reports back
//! without reconnecting. Replies are different: each one goes back over the
//! transport its request arrived on.

#![no_std]

use odyssey_protocol::control::device::TransportMode;

/// Transport that `GetTransportMode` names: USB while a USB host has the device
/// configured, BLE otherwise. A USB host asks before it switches any reports on,
/// to know that it will get them.
pub fn transport_mode(usb_configured: bool) -> TransportMode {
    if usb_configured {
        TransportMode::Usb
    } else {
        TransportMode::Ble
    }
}

/// Transport for the reply to a request that arrived on `request_transport`.
///
/// Returns `None` for a USB request whose USB host has gone away since: the
/// reply is dropped instead of rerouted, because the request's sender waits for
/// it on USB and fails over by sending the request again on BLE.
pub fn reply_transport(
    request_transport: TransportMode,
    usb_configured: bool,
) -> Option<TransportMode> {
    match request_transport {
        TransportMode::Usb => usb_configured.then_some(TransportMode::Usb),
        TransportMode::Ble => Some(TransportMode::Ble),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_mode_is_usb_only_while_usb_is_configured() {
        assert_eq!(transport_mode(true), TransportMode::Usb);
        assert_eq!(transport_mode(false), TransportMode::Ble);
    }

    #[test]
    fn a_ble_request_is_answered_over_ble_while_usb_carries_reports() {
        assert_eq!(
            reply_transport(TransportMode::Ble, true),
            Some(TransportMode::Ble)
        );
        assert_eq!(
            reply_transport(TransportMode::Ble, false),
            Some(TransportMode::Ble)
        );
    }

    #[test]
    fn a_usb_reply_is_dropped_after_unplug_instead_of_sent_over_ble() {
        assert_eq!(
            reply_transport(TransportMode::Usb, true),
            Some(TransportMode::Usb)
        );
        assert_eq!(reply_transport(TransportMode::Usb, false), None);
    }
}
