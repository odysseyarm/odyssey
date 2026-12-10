use crate::v1::ProtocolRange;

/// Wire protocol version as three numeric components: `[major, minor, patch]`.
///
/// Versions have no development suffix. Before protocol 1.0, a minor bump may break compatibility,
/// as may a patch bump for 0.0.x. Within an advertised compatible range, messages must keep their
/// wire contract. The rules are in [`crate::v1`].
///
/// Since: Unreleased.
pub const DEVICE_PROTOCOL: [u16; 3] = [0, 6, 0];

/// Compatible protocol versions this build speaks, from the compatible `SemVer` floor through
/// [`DEVICE_PROTOCOL`]. Firmware advertises the range in its `Hello`.
///
/// Since: Unreleased.
pub const PROTOCOL_RANGE: ProtocolRange = compatible_protocol_range(DEVICE_PROTOCOL);

const fn compatible_protocol_range(version: [u16; 3]) -> ProtocolRange {
    ProtocolRange {
        min: match version {
            [0, 0, _] => version,
            [0, minor, _] => [0, minor, 0],
            [major, ..] => [major, 0, 0],
        },
        max: version,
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

/// `bInterfaceProtocol` of the vendor interface. This byte is independent of the numeric
/// protocol version and remains 1 so hosts can reject deployed byte-0 devices before sending
/// postcard data.
///
/// Since: Unreleased.
pub const USB_INTERFACE_PROTOCOL: u8 = 1;

/// Wire revision of the shared radio OTA codec. Zero denotes no updater in Hello.
pub const OTA_PROTOCOL_REVISION: u8 = 1;

/// Wire revision of the marker pairing-window advertisement.
pub const MARKER_PAIRING_STATE_REVISION: u8 = 1;

#[cfg(test)]
mod tests {
    use super::compatible_protocol_range;

    #[test]
    fn compatible_bumps_share_the_older_version() {
        for (older, newer) in [([0, 6, 0], [0, 6, 1]), ([1, 2, 0], [1, 3, 0])] {
            let old = compatible_protocol_range(older);
            let new = compatible_protocol_range(newer);
            assert_eq!(old.common(&new), Some(older));
            assert_eq!(new.common(&old), Some(older));
        }
    }

    #[test]
    fn supported_ranges_follow_semver_compatibility_boundaries() {
        for (version, candidate, compatible) in [
            ([0, 6, 1], [0, 6, 0], true),
            ([0, 6, 0], [0, 6, 1], false),
            ([0, 6, 0], [0, 5, 9], false),
            ([0, 0, 2], [0, 0, 1], false),
            ([0, 0, 2], [0, 0, 2], true),
            ([1, 2, 3], [1, 0, 0], true),
            ([1, 2, 3], [0, 9, 9], false),
            ([1, 2, 3], [2, 0, 0], false),
        ] {
            assert_eq!(
                compatible_protocol_range(version).contains(candidate),
                compatible,
                "{version:?} supporting {candidate:?}"
            );
        }
    }
}
