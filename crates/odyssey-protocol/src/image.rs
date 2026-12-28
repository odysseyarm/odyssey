//! Grayscale image capture from a tracker's camera, over USB only.
//!
//! After a capture, modern firmware resumes tracking without a reboot. Legacy firmware needs a
//! reboot.
//!
//! A capture runs as follows:
//!
//! 1. `Start` reserves a request id. The status, any object samples, and the pixel chunks all
//!    use that id.
//! 2. Object samples, if any, come before the pixels and are indexed from zero. An image-only
//!    capture sends an object count and timestamp of zero.
//! 3. Each pixel chunk repeats the complete frame header. Chunk offsets are contiguous byte
//!    offsets into a row-major grayscale image in native camera coordinates.
//! 4. `Stop` uses a request id of its own.
//!
//! Each capture has a generation. A `Stop` for an older generation is acknowledged without
//! stopping a newer capture. Generations keep cancelled sessions apart, even when they reuse a
//! request id.
//!
//! Since: Odyssey Desktop 0.7.0.

use core::ops::RangeInclusive;

use odyssey_protocol_macros::protocol_type;

use crate::Port;

/// Largest number of pixel bytes in one [`ImageChunk`].
///
/// Since: Odyssey Desktop 0.7.0.
pub const IMAGE_CHUNK_CAPACITY: usize = 192;
/// Maximum number of object samples in one frame.
///
/// Since: Odyssey Desktop 0.7.0.
pub const MAX_IMAGE_OBJECTS: usize = 16;
/// Maximum number of pixels in one frame: 320 by 240.
///
/// Since: Odyssey Desktop 0.7.0.
pub const MAX_IMAGE_PIXELS: usize = 320 * 240;
/// How long a capture lease lasts, in milliseconds.
///
/// Modern firmware ends the capture and restores tracking if no `Renew` with the same generation
/// arrives in time. `Start` grants the first lease.
///
/// Since: Odyssey Desktop 0.7.0.
pub const IMAGE_LEASE_TIMEOUT_MS: u64 = 5000;
/// How often a viewer renews the lease, in milliseconds. A few renewals can be missed before the
/// lease expires.
///
/// Since: Odyssey Desktop 0.7.0.
pub const IMAGE_LEASE_RENEW_INTERVAL_MS: u64 = 1000;

/// Camera and frame rate for a capture.
///
/// The requested rate must be in [`Self::FPS`]. Acquisition and USB backpressure can lower the delivered
/// rate. Only one camera captures at a time, and only over USB.
///
/// Since: Odyssey Desktop 0.7.0.
#[protocol_type(no_cbor)]
#[cfg_attr(feature = "pyo3", pyo3::pyclass(get_all, from_py_object))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ImageStreamConfig {
    pub camera: Port,
    pub fps: u8,
}

impl ImageStreamConfig {
    /// Frame rates that a tracker accepts.
    ///
    /// Since: Unreleased.
    pub const FPS: RangeInclusive<u8> = 1..=15;

    /// Time between two frames, in milliseconds.
    ///
    /// Since: Unreleased.
    #[must_use]
    pub fn period_ms(self) -> u64 {
        // A rate of 0 must not stop the firmware, even if nobody checked it.
        1000 / u64::from(self.fps.max(1))
    }
}

/// Object diagnostics from the sensor, separate from the tracking acceptance criteria.
///
/// Coordinates are in native image pixels, not the normalized tracking grid. `bounds` is
/// `[left, top, right, bottom]`. A field that the sensor did not report is `None`, never an
/// invented value.
///
/// Since: Odyssey Desktop 0.7.0.
#[protocol_type(no_cbor)]
#[cfg_attr(feature = "pyo3", pyo3::pyclass(get_all, from_py_object))]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ObjectFeature {
    pub id: u8,
    pub x: f32,
    pub y: f32,
    pub area: u32,
    pub mean_brightness: u8,
    pub max_brightness: Option<u8>,
    pub bounds: Option<[u16; 4]>,
    pub radius: Option<f32>,
    pub aspect_ratio: Option<f32>,
    pub is_circle: Option<bool>,
}

/// Command that starts, renews, or stops a capture.
///
/// Since: Odyssey Desktop 0.7.0.
#[protocol_type(no_cbor)]
#[cfg_attr(feature = "pyo3", pyo3::pyclass(from_py_object))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImageCommand {
    /// Starts a capture under `generation`.
    ///
    /// Wire baseline: device protocol 0.1.6.
    Start {
        generation: u32,
        config: ImageStreamConfig,
    },
    /// Stops the capture of `generation`.
    ///
    /// Wire baseline: device protocol 0.1.6.
    Stop { generation: u32 },
    /// Extends the lease of the active capture. The device does not answer, and it ignores a
    /// `Renew` for an older generation.
    ///
    /// Wire baseline: device protocol 0.1.6.
    Renew { generation: u32 },
}

/// State of a capture, reported in [`ImageStatus`].
///
/// Since: Odyssey Desktop 0.7.0.
#[protocol_type(no_cbor)]
#[cfg_attr(feature = "pyo3", pyo3::pyclass(eq, eq_int, from_py_object))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImageStatusCode {
    /// Wire baseline: device protocol 0.1.6.
    Started,
    /// Wire baseline: device protocol 0.1.6.
    Stopped,
    /// The device cannot capture from the requested camera.
    ///
    /// Wire baseline: device protocol 0.1.6.
    UnsupportedCamera,
    /// Capture needs a USB link.
    ///
    /// Wire baseline: device protocol 0.1.6.
    UsbRequired,
    /// The device is busy. Try again later.
    ///
    /// Wire baseline: device protocol 0.1.6.
    Busy,
    /// The capture could not run, for example because of an unsupported frame rate or a sensor
    /// error.
    ///
    /// Wire baseline: device protocol 0.1.6.
    CaptureError,
    /// Firmware does not implement image capture.
    ///
    /// Wire baseline: device protocol 0.1.6.
    Unsupported,
    /// The pixel transfer ended, but the device must be rebooted or reconnected to leave the legacy
    /// sensor image mode.
    ///
    /// Wire baseline: device protocol 0.1.6.
    RebootRequired,
    /// No `Renew` arrived in time, so modern firmware restored tracking.
    ///
    /// Wire baseline: device protocol 0.1.6.
    LeaseExpired,
}

/// Status of the capture of `generation`.
///
/// Since: Odyssey Desktop 0.7.0.
#[protocol_type(no_cbor)]
#[cfg_attr(feature = "pyo3", pyo3::pyclass(get_all, from_py_object))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ImageStatus {
    pub generation: u32,
    pub status: ImageStatusCode,
}

/// A bounded pixel payload. Only the first `len` bytes of `data` are valid.
///
/// The pixels come in the order in which the sensor sends them. A PAJ7025 sends its picture
/// mirrored, compared to the points in the marker reports: the near camera's upside down, and the
/// wide camera's from left to right.
///
/// A frame is at most 320 by 240 pixels, holds at most 16 objects, and never spans generations.
///
/// Since: Odyssey Desktop 0.7.0.
#[protocol_type(no_cbor)]
#[cfg_attr(feature = "pyo3", pyo3::pyclass(get_all, from_py_object))]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImageChunk {
    pub generation: u32,
    pub frame_id: u32,
    pub timestamp_us: u32,
    /// Zero, with `object_count` also zero, means no object sample was acquired.
    pub objects_timestamp_us: u32,
    pub camera: Port,
    pub width: u16,
    pub height: u16,
    pub object_count: u8,
    pub offset: u32,
    pub len: u16,
    #[cfg_attr(feature = "serde", serde(with = "serde_bytes"))]
    pub data: [u8; IMAGE_CHUNK_CAPACITY],
}

/// One object sample of a captured frame.
///
/// Since: Odyssey Desktop 0.7.0.
#[protocol_type(no_cbor)]
#[cfg_attr(feature = "pyo3", pyo3::pyclass(get_all, from_py_object))]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ImageObject {
    pub generation: u32,
    pub frame_id: u32,
    pub index: u8,
    pub feature: ObjectFeature,
}

/// A complete, validated frame that owns its data.
///
/// Objects can be acquired before or after the pixels, so compare the wrapping device timestamps
/// before drawing overlays. Host code never sees a partially received image. The picture is turned
/// the way the points in the camera's marker reports are.
///
/// Since: Odyssey Desktop 0.7.0.
#[cfg(feature = "std")]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[derive(Clone, Debug, PartialEq)]
pub struct ImageFrame {
    pub frame_id: u32,
    pub timestamp_us: u32,
    pub camera: Port,
    pub width: u16,
    pub height: u16,
    pub pixels: std::vec::Vec<u8>,
    pub objects: std::vec::Vec<ObjectFeature>,
    pub objects_timestamp_us: u32,
}
