//! Numeric codes that travel as varint `u16` values: device kinds, errors, property and
//! configuration ids, transport modes, pairing errors, stream controls, and shot detection.

code_enums! {
    /// Kind of device that sends a [`Hello`](super::Hello).
    ///
    /// Since: Unreleased.
    DeviceKind {
        Tracker = 0,
        Dongle = 1,
        MarkerBoard = 2,
    }

    /// Reason a request failed. Every refusal, from any endpoint, carries this type.
    ///
    /// Since: Unreleased.
    Error {
        /// The receiver does not implement the request. The receiver also returns this for any
        /// request, defined by a newer peer, that it could not decode.
        Unsupported = 0,
        /// The request was decoded, but a value is out of range or does not refer to anything.
        InvalidArgument = 1,
        /// The receiver is busy. Try again later.
        Busy = 2,
        /// The receiver tried the request and could not complete it, for example because a flash
        /// write failed or the bond store is full.
        Failed = 3,
    }

    /// Property a [`Request::ReadProp`](super::Request::ReadProp) reads.
    ///
    /// Since: Unreleased.
    PropId {
        Uuid = 0,
        ProductId = 1,
        Name = 2,
        NetCoreVersion = 3,
        BootloaderVersion = 4,
        FirmwareVersion = 5,
    }

    /// Configuration a [`Request::ReadConfig`](super::Request::ReadConfig) reads.
    ///
    /// Since: Unreleased.
    ConfigId {
        ImpactThreshold = 0,
        SuppressMs = 1,
        Accel = 2,
        Gyro = 3,
        CameraNf = 4,
        CameraWf = 5,
        StereoIso = 6,
    }

    /// Reason pairing ended without a bond.
    ///
    /// Since: Unreleased.
    PairingError {
        Timeout = 0,
        Cancelled = 1,
        // 2 was for trackers that had to be switched to Bluetooth first.
        /// Every bond slot is in use. Remove a bond before pairing another host.
        BondsFull = 3,
    }

    /// Report stream that a [`StreamUpdate`](super::StreamUpdate) enables or disables.
    ///
    /// `Markers` covers every marker report form: dense, sparse, and the legacy two-sensor form.
    ///
    /// Since: Unreleased.
    Stream {
        Markers = 0,
        Imu = 1,
        Impact = 2,
        /// One battery report per second while the stream is enabled.
        Battery = 3,
        /// Object mode diagnostics on trackers that support them.
        Spots = 4,
    }

    /// Whether a [`StreamUpdate`](super::StreamUpdate) enables or disables its stream.
    ///
    /// Since: Unreleased.
    StreamAction {
        Enable = 0,
        Disable = 1,
        /// Disables every stream. The update's `stream` is ignored.
        DisableAll = 2,
    }

    /// How a tracker decides what a shot is.
    ///
    /// A mode is what users choose, not the technique behind it. A better technique can replace the
    /// one behind a mode. One that users can choose beside the others is a new mode.
    ///
    /// Since: Unreleased.
    ShotDetectionMode {
        /// An impact above [`ConfigId::ImpactThreshold`] is a shot, unless it comes within
        /// [`ConfigId::SuppressMs`] of the last one.
        Threshold = 0,
        /// The tracker tells shots from other motion itself. It does not use the two values of
        /// `Threshold`.
        Smart = 1,
    }
}
