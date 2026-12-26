use core::cmp::Ordering;

/// Wire protocol version as three numeric components: `[major, minor, patch]`.
///
/// Versions have no development suffix. Before protocol 1.0, a minor version bump may break
/// compatibility, and so may a patch bump for 0.0.x. Peers in the same compatibility family use
/// the same session and report formats. Individual control endpoints carry their own schema keys.
///
/// Since: Unreleased.
pub const DEVICE_PROTOCOL: [u16; 3] = [0, 10, 0];

pub(crate) fn protocol_compatibility(peer: [u16; 3]) -> Ordering {
    protocol_family(peer).cmp(&protocol_family(DEVICE_PROTOCOL))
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
    use super::protocol_family;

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
            assert_eq!(
                protocol_family(a) == protocol_family(b),
                compatible,
                "{a:?} vs {b:?}"
            );
        }
    }
}
