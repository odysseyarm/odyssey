//! Versions reserved for bootloaders and net cores that shipped with a bare release counter
//! instead of a version.

/// Returns the version that stands for a shipped bootloader counter, or `None` for an
/// unknown counter.
///
/// `0.0.1` to `0.0.5` identify counter releases, not their Cargo versions.
pub const fn legacy_bootloader_version(counter: u16) -> Option<[u32; 3]> {
    match counter {
        1..=5 => Some([0, 0, counter as u32]),
        _ => None,
    }
}

/// Returns the shipped bootloader counter that a reserved version stands for, or `None`.
///
/// The reserved versions never name a new release.
pub const fn legacy_bootloader_counter(version: [u32; 3]) -> Option<u16> {
    match version {
        [0, 0, patch @ 1..=5] => Some(patch as u16),
        _ => None,
    }
}

/// Returns the counter of a published net core that a reserved version stands for, or `None`.
///
/// A net core that reports counter `N` over the counter-only HCI command is `0.0.N`.
/// `0.0.1` to `0.0.3` are the published `-netcore-v1` to `-netcore-v3`. The reserved versions
/// never name a new release.
pub const fn legacy_netcore_counter(version: [u32; 3]) -> Option<u16> {
    match version {
        [0, 0, patch @ 1..=3] => Some(patch as u16),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::{legacy_bootloader_counter, legacy_bootloader_version};

    #[test]
    fn shipped_counter_identities_preserve_release_order_and_tags() {
        let mut previous = [0; 3];
        for counter in 1..=5 {
            let version =
                legacy_bootloader_version(counter).expect("shipped counter has an identity");
            assert!(version > previous);
            assert_eq!(legacy_bootloader_counter(version), Some(counter));
            previous = version;
        }
    }

    #[test]
    fn unknown_counters_and_nonmigration_versions_have_no_alias() {
        for counter in [0, 6, u16::MAX] {
            assert_eq!(legacy_bootloader_version(counter), None);
        }
        for version in [[0, 0, 0], [0, 0, 6], [0, 1, 1], [1, 0, 1], [0, 0, u32::MAX]] {
            assert_eq!(legacy_bootloader_counter(version), None);
        }
        assert_eq!(super::legacy_netcore_counter([0, 0, 3]), Some(3));
        for version in [[0, 0, 0], [0, 0, 4], [0, 1, 0]] {
            assert_eq!(super::legacy_netcore_counter(version), None);
        }
    }
}
