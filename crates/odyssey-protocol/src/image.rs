//! Grayscale image capture, available over USB only. Modern firmware resumes tracking
//! afterward without a reboot. Legacy firmware needs a reboot.
//!
//! Start reserves one request id. The status, the optional objects, and the pixel chunks all
//! use that id. When object samples are present, they come before the pixels and are indexed
//! from zero. An image-only capture sends an object count and timestamp of zero. Every pixel
//! chunk repeats the complete frame header. Offsets are contiguous byte offsets into a
//! row-major grayscale image in native camera coordinates. Stop uses a separate request id.
//! A stale Stop acknowledges its own generation without stopping a newer capture. Generations
//! keep cancelled sessions apart, including sessions that reuse a request id.

use odyssey_protocol_macros::protocol_type;

use crate::Port;

/// Since: Odyssey Desktop 0.7.0.
pub const IMAGE_CHUNK_CAPACITY: usize = 192;
/// Since: Odyssey Desktop 0.7.0.
pub const MAX_IMAGE_OBJECTS: usize = 16;
/// Since: Odyssey Desktop 0.7.0.
pub const MAX_IMAGE_PIXELS: usize = 320 * 240;
/// Lease length for a capture session. Modern firmware ends capture and restores tracking if
/// no Renew with the same generation arrives within this window. Start grants the first lease.
///
/// Since: Odyssey Desktop 0.7.0.
pub const IMAGE_LEASE_TIMEOUT_MS: u64 = 5000;
/// How often a viewer renews the lease. This allows several missed renewals before the lease
/// expires.
///
/// Since: Odyssey Desktop 0.7.0.
pub const IMAGE_LEASE_RENEW_INTERVAL_MS: u64 = 1000;

/// Captures from one camera at a time, at a requested rate of 1..=15 FPS. Acquisition and USB
/// backpressure can lower the delivered rate. Capture is not supported over BLE.
///
/// Since: Odyssey Desktop 0.7.0.
#[protocol_type(no_cbor)]
#[cfg_attr(feature = "pyo3", pyo3::pyclass(get_all))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ImageStreamConfig {
    pub camera: Port,
    pub fps: u8,
}

/// Diagnostics reported by the sensor, separate from the tracking acceptance criteria.
///
/// Coordinates are in native image pixels. The normalized tracking grid does not apply.
/// When available, `bounds` is `[left, top, right, bottom]`. A field the sensor did not
/// report is `None`, never an invented value.
///
/// Since: Odyssey Desktop 0.7.0.
#[protocol_type(no_cbor)]
#[cfg_attr(feature = "pyo3", pyo3::pyclass(get_all))]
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

/// Since: Odyssey Desktop 0.7.0.
#[protocol_type(no_cbor)]
#[cfg_attr(feature = "pyo3", pyo3::pyclass)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImageCommand {
    /// Wire baseline: device protocol 0.1.6.
    Start {
        generation: u32,
        config: ImageStreamConfig,
    },
    /// Wire baseline: device protocol 0.1.6.
    Stop { generation: u32 },
    /// Extends the active session's lease. The device does not respond, and it ignores stale
    /// generations.
    ///
    /// Wire baseline: device protocol 0.1.6.
    Renew { generation: u32 },
}

/// Since: Odyssey Desktop 0.7.0.
#[protocol_type(no_cbor)]
#[cfg_attr(feature = "pyo3", pyo3::pyclass(eq, eq_int))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImageStatusCode {
    /// Wire baseline: device protocol 0.1.6.
    Started,
    /// Wire baseline: device protocol 0.1.6.
    Stopped,
    /// Wire baseline: device protocol 0.1.6.
    UnsupportedCamera,
    /// Wire baseline: device protocol 0.1.6.
    UsbRequired,
    /// Wire baseline: device protocol 0.1.6.
    Busy,
    /// Wire baseline: device protocol 0.1.6.
    CaptureError,
    /// Firmware does not implement image capture.
    ///
    /// Wire baseline: device protocol 0.1.6.
    Unsupported,
    /// Pixel transfer ended, but the device must be rebooted or reconnected to leave the legacy
    /// sensor image mode.
    ///
    /// Wire baseline: device protocol 0.1.6.
    RebootRequired,
    /// No Renew arrived in time, so modern firmware restored tracking.
    ///
    /// Wire baseline: device protocol 0.1.6.
    LeaseExpired,
}

/// Since: Odyssey Desktop 0.7.0.
#[protocol_type(no_cbor)]
#[cfg_attr(feature = "pyo3", pyo3::pyclass(get_all))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ImageStatus {
    pub generation: u32,
    pub status: ImageStatusCode,
}

/// A bounded pixel payload. Only the first `len` bytes of `data` are valid. Frames
/// are at most 320x240, contain at most 16 objects, and never span generations.
///
/// Since: Odyssey Desktop 0.7.0.
#[protocol_type(no_cbor)]
#[cfg_attr(feature = "pyo3", pyo3::pyclass(get_all))]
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

/// Since: Odyssey Desktop 0.7.0.
#[protocol_type(no_cbor)]
#[cfg_attr(feature = "pyo3", pyo3::pyclass(get_all))]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ImageObject {
    pub generation: u32,
    pub frame_id: u32,
    pub index: u8,
    pub feature: ObjectFeature,
}

/// An owned, validated, complete frame.
///
/// Objects can be acquired before or after the pixels, so compare the wrapping
/// device timestamps before drawing overlays. Host consumers never see a
/// partially received image.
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
