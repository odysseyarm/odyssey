use super::Hello;

/// A compact report that every tracker describes in its [`Hello`].
///
/// The discriminant is the tag of the report in [`UnitMsg`](super::UnitMsg). `SpotsReport` is
/// missing because a host asks for it only while it shows spot diagnostics.
///
/// Since: Unreleased.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum ReportKind {
    /// `MarkersReport`.
    Markers = 0,
    /// `SparseMarkersReport`.
    SparseMarkers = 1,
    /// `ImuReport`.
    Imu = 2,
    /// `ImuBatch`.
    ImuBatch = 3,
    /// `ImpactReport`.
    Impact = 4,
    /// `BatteryReport`.
    Battery = 5,
    /// `LegacyCombinedMarkersReport`.
    LegacyMarkers = 6,
}

impl ReportKind {
    /// Every kind, in the order of the tags.
    ///
    /// Since: Unreleased.
    pub const ALL: [Self; 7] = [
        Self::Markers,
        Self::SparseMarkers,
        Self::Imu,
        Self::ImuBatch,
        Self::Impact,
        Self::Battery,
        Self::LegacyMarkers,
    ];

    /// Returns the kind of the report with this tag.
    ///
    /// Since: Unreleased.
    #[must_use]
    pub fn from_tag(tag: u8) -> Option<Self> {
        Self::ALL.get(usize::from(tag)).copied()
    }
}

/// The reports of a peer that this build can read. By default it can read none.
///
/// Since: Unreleased.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ReportSupport([bool; ReportKind::ALL.len()]);

impl ReportSupport {
    /// Works out which reports of the sender of `hello` have the same schema here.
    ///
    /// Since: Unreleased.
    #[must_use]
    pub fn of(hello: &Hello) -> Self {
        Self(ReportKind::ALL.map(|kind| hello.supports_report(kind)))
    }

    /// Whether this build can read reports of this kind.
    ///
    /// Since: Unreleased.
    #[must_use]
    pub const fn contains(self, kind: ReportKind) -> bool {
        self.0[kind as usize]
    }
}
