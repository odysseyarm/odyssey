use crate::v1::ProtocolRange;

/// Wire protocol version as three numeric components: `[major, minor, patch]`.
///
/// Versions have no development suffix. Before protocol 1.0, a minor bump may break
/// compatibility, and a patch bump may break compatibility for 0.0.x. From 1.0 onward,
/// minor bumps append compatible message variants or tail `Option` fields, and patch bumps
/// change no encoding. The evolution rules are in [`crate::v1`], and
/// `tests/schema_evolution.rs` enforces them.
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

/// First eight bytes of the SHA-256 of the canonical JSON of the postcard schema of
/// [`v1::UnitMsg`](crate::v1::UnitMsg), the root every data-channel decoder starts from:
/// keys sorted, no whitespace.
///
/// A host compares it with the unit's value in `Hello` when the unit's latest supported
/// protocol equals [`DEVICE_PROTOCOL`]. `tests/schema_evolution.rs` recomputes it, and
/// `tests/fixtures/data-schema-hashes.json` maps each released protocol version to its hash.
/// Firmware embeds the constant and links no schema code.
///
/// Since: Unreleased.
pub const DATA_SCHEMA_HASH: [u8; 8] = [0xe7, 0xdc, 0x26, 0x1b, 0x7d, 0x96, 0xab, 0x76];

/// `bInterfaceProtocol` of the vendor interface. This byte is independent of the numeric
/// protocol version and remains 1 so hosts can reject deployed byte-0 devices before sending
/// postcard data.
///
/// Since: Unreleased.
pub const USB_INTERFACE_PROTOCOL: u8 = 1;

#[cfg(test)]
mod tests {
    use super::compatible_protocol_range;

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
