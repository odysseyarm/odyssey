//! Numeric codes that travel as varint `u16` values: device kinds, errors, property and
//! configuration ids, transport modes, pairing errors, and stream controls.

code_enum! {
    /// Kind of device that sends a [`Hello`](super::Hello).
    ///
    /// Since: Unreleased.
    DeviceKind {
        Tracker = 0,
        Dongle = 1,
        MarkerBoard = 2,
    }
}

code_enum! {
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
}

code_enum! {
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
}

code_enum! {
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
        Imu = 7,
    }
}

code_enum! {
    /// Link a tracker streams over.
    ///
    /// Since: Unreleased.
    TransportMode {
        Usb = 0,
        Ble = 1,
    }
}

code_enum! {
    /// Reason pairing ended without a bond.
    ///
    /// Since: Unreleased.
    PairingError {
        Timeout = 0,
        Cancelled = 1,
        NotBleMode = 2,
        /// Every bond slot is in use. Remove a bond before pairing another host.
        BondsFull = 3,
    }
}

code_enum! {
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
}

code_enum! {
    /// Whether a [`StreamUpdate`](super::StreamUpdate) enables or disables its stream.
    ///
    /// Since: Unreleased.
    StreamAction {
        Enable = 0,
        Disable = 1,
        /// Disables every stream. The update's `stream` is ignored.
        DisableAll = 2,
    }
}
