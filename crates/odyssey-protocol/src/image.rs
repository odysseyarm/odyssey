//! USB-only grayscale capture. Modern firmware resumes tracking without a reboot, legacy needs one.
//!
//! Start reserves one request id: its status, optional objects and pixel chunks all
//! use that id. Object samples, when present, precede pixels and are indexed from
//! zero. Image-only capture sends zero object count and timestamp. Every pixel chunk
//! repeats the complete frame header. Offsets are contiguous byte offsets in a
//! row-major, native-camera-coordinate grayscale image. Stop uses a separate
//! request id. A stale Stop acknowledges its generation without stopping a newer
//! capture. Generations isolate cancelled sessions, including reused request ids.

use odyssey_protocol_macros::protocol_type;

use crate::Port;

/// Since: Odyssey Desktop 0.7.0.
pub const IMAGE_CHUNK_CAPACITY: usize = 192;
/// Since: Odyssey Desktop 0.7.0.
pub const MAX_IMAGE_OBJECTS: usize = 16;
/// Since: Odyssey Desktop 0.7.0.
pub const MAX_IMAGE_PIXELS: usize = 320 * 240;
/// Modern firmware ends capture and restores tracking when no same-generation
/// Renew arrives within this window. Start grants the first lease.
///
/// Since: Odyssey Desktop 0.7.0.
pub const IMAGE_LEASE_TIMEOUT_MS: u64 = 5000;
/// Viewer renewal cadence, which leaves several missed renewals before expiry.
///
/// Since: Odyssey Desktop 0.7.0.
pub const IMAGE_LEASE_RENEW_INTERVAL_MS: u64 = 1000;

/// One camera at a time, requesting 1..=15 FPS. Acquisition and USB backpressure
/// can lower the delivered rate. Not supported over BLE.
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
/// Coordinates are native image pixels. The normalized tracking grid does not apply.
/// `bounds`, when available, is [left, top, right, bottom]. A missing sensor field
/// is None, never an invented value.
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
    /// Extends the active session's lease. Never answered, and stale generations are ignored.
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
    /// Pixel transfer ended, but legacy sensor image mode requires reboot/reconnect.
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

/// A bounded pixel payload. Only the first `len` data bytes are valid. Frames
/// are at most 320x240, contain at most 16 objects, and never cross generations.
///
/// Since: Odyssey Desktop 0.7.0.
#[protocol_type(no_cbor)]
#[cfg_attr(feature = "pyo3", pyo3::pyclass(get_all))]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImageChunk {
    pub generation: u32,
    pub frame_id: u32,
    pub timestamp_us: u32,
    /// Zero with `object_count=0` means no object sample was acquired.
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

/// An owned, validated complete frame. Objects can be acquired before or after
///
/// the pixels: compare the wrapping device timestamps before drawing overlays.
/// No partially received image is exposed to host consumers.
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
