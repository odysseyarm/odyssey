use core::cmp::Ordering;

use crate::v1::DeviceKind;

// The protocol version of each kind of device, as `[major, minor, patch]`. Raise the one whose
// messages change: the other kinds keep working without an update.
//
// Dongles and marker boards don't share one, because the messages of a dongle change more often.
// A board has only `Hello`, a few bytes that switch its light, and the update.

/// With the feature, tests show that dongles and marker boards work with an app and trackers that
/// have the next version.
pub(crate) const TRACKER: [u16; 3] = [0, 10 + cfg!(feature = "next-tracker-protocol") as u16, 0];
pub(crate) const DONGLE: [u16; 3] = [0, 10, 0];
/// Raise [`DONGLE`] with it. A dongle sends the `Hello` to its boards itself, so an older one can't
/// use a newer board.
pub(crate) const MARKER_BOARD: [u16; 3] = [0, 10, 0];

/// The version that this build speaks with a kind of device, if it knows that kind.
pub(crate) const fn protocol_for(kind: DeviceKind) -> Option<[u16; 3]> {
    match kind {
        DeviceKind::Tracker => Some(TRACKER),
        DeviceKind::Dongle => Some(DONGLE),
        DeviceKind::MarkerBoard => Some(MARKER_BOARD),
        DeviceKind::Unknown(_) => None,
    }
}

/// Compares the compatibility families of two versions.
pub(crate) fn compare_families(a: [u16; 3], b: [u16; 3]) -> Ordering {
    protocol_family(a).cmp(&protocol_family(b))
}

const fn protocol_family(version: [u16; 3]) -> [u16; 3] {
    match version {
        [0, 0, _] => version,
        [0, minor, _] => [0, minor, 0],
        [major, ..] => [major, 0, 0],
    }
}

/// Schema-derived key for the compact report payloads, in their wire-tag order.
///
/// Control requests and replies carry their own postcard-rpc keys. This key guards the compact
/// data channel during `Hello` without adding a header to each sensor report.
///
/// Since: Unreleased.
pub const DATA_SCHEMA_HASH: [u8; 8] =
    postcard_schema::key::Key::for_path::<crate::schema::CompactReports>("odyssey/compact-reports")
        .to_bytes();

/// `bInterfaceProtocol` of the vendor interface. The host checks this byte before sending
/// control traffic. It advances only when the framing or bootstrap format changes.
///
/// Since: Unreleased.
pub const USB_INTERFACE_PROTOCOL: u8 = 1;

/// Revision of the OTA frame layout, which peers must agree on. Zero in `Hello` means the link
/// has no updater.
pub const OTA_PROTOCOL_REVISION: u8 = 1;

/// Wire revision of the marker pairing-window advertisement.
pub const MARKER_PAIRING_STATE_REVISION: u8 = 1;

#[cfg(test)]
mod tests {
    use super::compare_families;

    #[test]
    fn protocol_families_follow_semver_boundaries() {
        for (a, b, compatible) in [
            ([0, 7, 0], [0, 7, 1], true),
            ([0, 7, 0], [0, 6, 9], false),
            ([0, 0, 2], [0, 0, 1], false),
            ([0, 0, 2], [0, 0, 2], true),
            ([1, 2, 3], [1, 0, 0], true),
            ([1, 2, 3], [0, 9, 9], false),
            ([1, 2, 3], [2, 0, 0], false),
        ] {
            assert_eq!(compare_families(a, b).is_eq(), compatible, "{a:?} vs {b:?}");
        }
    }
}
