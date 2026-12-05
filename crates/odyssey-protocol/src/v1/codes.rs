code_enum! {
    /// What a [`Hello`](super::Hello) sender is.
    ///
    /// Since: Unreleased.
    DeviceKind {
        Tracker = 0,
        Dongle = 1,
        MarkerBoard = 2,
    }
}

code_enum! {
    /// Why a request failed. Shared by every response.
    ///
    /// Since: Unreleased.
    Error {
        /// The receiver does not implement the request. Answer for every request a newer peer
        /// defines that the reader could not decode.
        Unsupported = 0,
        /// The request decoded but a value is out of range or names nothing.
        InvalidArgument = 1,
        /// The receiver is occupied; retry later.
        Busy = 2,
        /// The receiver tried and failed: a flash write, a full bond store.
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
        NetCoreRelease = 3,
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
    }
}

code_enum! {
    /// Radio a tracker streams over.
    ///
    /// Since: Unreleased.
    TransportMode {
        Usb = 0,
        Ble = 1,
    }
}

code_enum! {
    /// Why pairing ended without a bond.
    ///
    /// Since: Unreleased.
    PairingError {
        Timeout = 0,
        Cancelled = 1,
        NotBleMode = 2,
        /// Every bond slot is in use; remove a bond before pairing another host.
        BondsFull = 3,
    }
}

code_enum! {
    /// Image an OTA transfer targets.
    ///
    /// Since: Unreleased.
    OtaImage {
        Application = 0,
        NetCore = 1,
    }
}

code_enum! {
    /// Result of the last OTA request. Codes equal [`ota::Code`](crate::ota::Code).
    ///
    /// Since: Unreleased.
    OtaCode {
        Ok = 0,
        InvalidFrame = 1,
        Busy = 2,
        Unsupported = 3,
        Size = 4,
        Offset = 5,
        Alignment = 6,
        Flash = 7,
        Checksum = 8,
        Image = 9,
        State = 10,
    }
}

code_enum! {
    /// Report stream a [`StreamUpdate`](super::StreamUpdate) switches.
    ///
    /// `Markers` covers every marker report form: dense, sparse and the legacy two-sensor one.
    ///
    /// Since: Unreleased.
    Stream {
        Markers = 0,
        Accel = 1,
        Impact = 2,
        /// A battery report once a second while enabled.
        Battery = 3,
    }
}

code_enum! {
    /// What a [`StreamUpdate`](super::StreamUpdate) does.
    ///
    /// Since: Unreleased.
    StreamAction {
        Enable = 0,
        Disable = 1,
        /// Disables every stream; the update's `stream` is ignored.
        DisableAll = 2,
    }
}
