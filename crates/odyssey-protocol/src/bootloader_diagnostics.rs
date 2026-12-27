//! Facts the stage2 bootloader reports as USB string descriptors while it enumerates in DFU
//! mode, next to the version string at [`crate::usb_diagnostics::VERSION_INDEX`].
//!
//! The stage2 descriptor set is manufacturer 1, product 2, serial 3, version 4, then the DFU
//! alternate-setting names 5 to 7 (app bank, `NET`, `BOOTLOADER <version>`). The two strings
//! here follow at 8 and 9. Application firmware does not serve them, and indices 5 and 6 mean
//! something else there (see [`crate::usb_diagnostics`]).
//!
//! Since: Unreleased.

/// USB string descriptor with the version of the net core stage2 last installed or last saw
/// running, in the firmware version string format. Empty means unknown, so a host reinstalls.
///
/// Since: Unreleased.
pub const NETCORE_VERSION_INDEX: u8 = 8;

/// USB string descriptor with the [`DfuReason`] token for why stage2 is in DFU mode.
///
/// Since: Unreleased.
pub const DFU_REASON_INDEX: u8 = 9;

/// Why stage2 entered USB DFU mode.
///
/// Since: Unreleased.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DfuReason {
    /// The running application or the host detached into DFU through the RAM flag.
    Detach,
    /// The stage2 state page held the DFU request word.
    Flagged,
    /// Neither application bank passed its integrity check.
    NoApp,
    /// Selecting a bank or persisting the boot decision failed.
    BootState,
    /// The staged net core image failed its integrity check.
    NetcoreInvalid,
    /// The net core copy never completed within its attempt limit.
    NetcoreFailed,
}

impl DfuReason {
    /// Every reason, for exhaustive tests and hosts.
    ///
    /// Since: Unreleased.
    pub const ALL: [Self; 6] = [
        Self::Detach,
        Self::Flagged,
        Self::NoApp,
        Self::BootState,
        Self::NetcoreInvalid,
        Self::NetcoreFailed,
    ];

    /// The token stage2 serves at [`DFU_REASON_INDEX`].
    ///
    /// Since: Unreleased.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Detach => "detach",
            Self::Flagged => "flagged",
            Self::NoApp => "no-app",
            Self::BootState => "boot-state",
            Self::NetcoreInvalid => "netcore-invalid",
            Self::NetcoreFailed => "netcore-failed",
        }
    }

    /// Parses a token, or returns `None` for a token that a newer stage2 may define. Hosts show
    /// such a token verbatim.
    ///
    /// Since: Unreleased.
    pub fn parse(token: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|reason| reason.as_str() == token)
    }
}

#[cfg(test)]
mod tests {
    use super::DfuReason;

    #[test]
    fn tokens_round_trip_and_are_distinct_printable_ascii() {
        for reason in DfuReason::ALL {
            let token = reason.as_str();
            assert!(!token.is_empty() && token.bytes().all(|b| b.is_ascii_graphic()));
            assert_eq!(DfuReason::parse(token), Some(reason), "{token}");
        }
        for (i, a) in DfuReason::ALL.iter().enumerate() {
            for b in &DfuReason::ALL[i + 1..] {
                assert_ne!(a.as_str(), b.as_str());
            }
        }
        assert_eq!(DfuReason::parse(""), None);
        assert_eq!(DfuReason::parse("Detach"), None);
    }
}
