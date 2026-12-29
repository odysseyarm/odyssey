//! What the display itself says about its size: EDID parsing and the
//! platform lookups that find a monitor's EDID.
//!
//! A flat panel's physical size is known to the factory, so it is a much
//! better scale anchor than the depth camera's measurement. A projector has no
//! meaningful size, and plenty of displays report a placeholder, which is why
//! the parser grades what it finds instead of passing numbers through.

use std::path::{Path, PathBuf};
use std::{fs, io};

use crate::solve::KnownSize;

const BLOCK_LEN: usize = 128;
const HEADER: [u8; 8] = [0x00, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0x00];
/// Offset of the first 18-byte descriptor in the base block: the preferred
/// timing.
const FIRST_DESCRIPTOR: usize = 54;
const DESCRIPTOR_LEN: usize = 18;
const DESCRIPTOR_TAG_MONITOR_NAME: u8 = 0xFC;

/// Sizes outside this range on either axis are not a real panel.
const MIN_PLAUSIBLE_MM: u32 = 100;
const MAX_PLAUSIBLE_MM: u32 = 10_000;
/// The physical aspect may differ from the native resolution's by this much
/// before the size is considered unreliable. Panels with non-square pixels do
/// exist but stay well inside it.
const MAX_ASPECT_DEVIATION: f64 = 0.03;
/// Aspect ratios some firmwares write into the centimeter bytes instead of a
/// size, as `(width, height)`.
const PLACEHOLDER_CM: [(u32, u32); 3] = [(16, 9), (16, 10), (4, 3)];

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum EdidError {
    #[error("EDID is {len} bytes, shorter than the 128-byte base block")]
    TooShort { len: usize },
    #[error("EDID does not start with the fixed 8-byte header")]
    BadHeader,
}

/// How finely the display reported its size.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SizePrecision {
    /// From the preferred timing's 12-bit millimeter fields.
    Millimeters,
    /// From the base block's whole-centimeter bytes: up to 5 mm per axis off,
    /// about 0.4% of a 1.2 m panel.
    Centimeters,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PhysicalSize {
    Dimensions {
        width_mm: u32,
        height_mm: u32,
        precision: SizePrecision,
    },
    /// Only the aspect ratio (width over height), which the base block encodes
    /// by zeroing exactly one of its two size bytes.
    AspectOnly(f64),
    /// Both size bytes are zero: what a projector reports.
    Undefined,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum SuspectReason {
    TooSmall,
    TooLarge,
    /// The centimeter bytes hold an aspect ratio such as 16 by 9, not a size.
    AspectPlaceholder,
    /// The size's aspect ratio disagrees with the native resolution's.
    AspectMismatch {
        size_aspect: f64,
        native_aspect: f64,
    },
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Reliability {
    Reliable,
    /// A size was reported but should not be used as a scale anchor.
    Suspect(SuspectReason),
    /// There is no size to judge.
    NoDimensions,
}

#[derive(Debug, Clone, PartialEq)]
pub struct EdidInfo {
    /// Three-letter `PnP` vendor id, e.g. `SAM`.
    pub manufacturer: String,
    pub product_code: u16,
    /// Name from the monitor-name descriptor, e.g. "LG TV".
    pub monitor_name: Option<String>,
    /// Active pixels of the preferred timing.
    pub native_resolution: Option<(u32, u32)>,
    pub refresh_hz: Option<f64>,
    pub physical_size: PhysicalSize,
    pub reliability: Reliability,
    /// Whether the base block and every extension block present sum to zero.
    /// A bad sum flags a corrupt or hand-edited EDID but the fields are still
    /// reported, since many working displays ship one.
    pub checksums_valid: bool,
}

impl EdidInfo {
    /// Width over height of the physical panel, when the EDID gives one.
    pub fn physical_aspect(&self) -> Option<f64> {
        match self.physical_size {
            PhysicalSize::Dimensions {
                width_mm,
                height_mm,
                ..
            } => Some(f64::from(width_mm) / f64::from(height_mm)),
            PhysicalSize::AspectOnly(a) => Some(a),
            PhysicalSize::Undefined => None,
        }
    }

    /// The panel size to use as a scale anchor: present only when the EDID
    /// reports dimensions and they pass every reliability check.
    pub fn known_size(&self) -> Option<KnownSize> {
        match (self.physical_size, self.reliability) {
            (
                PhysicalSize::Dimensions {
                    width_mm,
                    height_mm,
                    ..
                },
                Reliability::Reliable,
            ) => Some(KnownSize::Dimensions {
                width_m: f64::from(width_mm) / 1000.0,
                height_m: f64::from(height_mm) / 1000.0,
            }),
            _ => None,
        }
    }
}

fn decode_manufacturer(hi: u8, lo: u8) -> String {
    let v = u16::from_be_bytes([hi, lo]);
    [(v >> 10) & 0x1F, (v >> 5) & 0x1F, v & 0x1F]
        .into_iter()
        .map(|n| {
            if (1..=26).contains(&n) {
                char::from(b'A' - 1 + n as u8)
            } else {
                '?'
            }
        })
        .collect()
}

fn block_sums_to_zero(block: &[u8]) -> bool {
    block.iter().fold(0u8, |a, b| a.wrapping_add(*b)) == 0
}

struct Timing {
    width: u32,
    height: u32,
    refresh_hz: Option<f64>,
    image_mm: (u32, u32),
}

/// Reads a detailed timing descriptor. A zero pixel clock marks a descriptor
/// that holds something else.
fn parse_timing(d: &[u8]) -> Option<Timing> {
    let clock_10khz = u32::from(u16::from_le_bytes([d[0], d[1]]));
    if clock_10khz == 0 {
        return None;
    }
    let h_active = u32::from(d[2]) | (u32::from(d[4] & 0xF0) << 4);
    let h_blank = u32::from(d[3]) | (u32::from(d[4] & 0x0F) << 8);
    let v_active = u32::from(d[5]) | (u32::from(d[7] & 0xF0) << 4);
    let v_blank = u32::from(d[6]) | (u32::from(d[7] & 0x0F) << 8);
    let image_w = u32::from(d[12]) | (u32::from(d[14] & 0xF0) << 4);
    let image_h = u32::from(d[13]) | (u32::from(d[14] & 0x0F) << 8);
    let total = f64::from((h_active + h_blank) * (v_active + v_blank));
    Some(Timing {
        width: h_active,
        height: v_active,
        refresh_hz: (total > 0.0).then(|| f64::from(clock_10khz) * 10_000.0 / total),
        image_mm: (image_w, image_h),
    })
}

fn parse_name(descriptor: &[u8]) -> Option<String> {
    if descriptor[..3] != [0, 0, 0] || descriptor[3] != DESCRIPTOR_TAG_MONITOR_NAME {
        return None;
    }
    let text: String = descriptor[5..]
        .iter()
        .take_while(|&&b| b != 0x0A)
        .map(|&b| {
            if b.is_ascii_graphic() || b == b' ' {
                char::from(b)
            } else {
                '?'
            }
        })
        .collect();
    let text = text.trim();
    (!text.is_empty()).then(|| text.to_owned())
}

fn judge(size: PhysicalSize, native: Option<(u32, u32)>) -> Reliability {
    let PhysicalSize::Dimensions {
        width_mm,
        height_mm,
        precision,
    } = size
    else {
        return Reliability::NoDimensions;
    };
    if precision == SizePrecision::Centimeters
        && PLACEHOLDER_CM.contains(&(width_mm / 10, height_mm / 10))
    {
        return Reliability::Suspect(SuspectReason::AspectPlaceholder);
    }
    if width_mm < MIN_PLAUSIBLE_MM || height_mm < MIN_PLAUSIBLE_MM {
        return Reliability::Suspect(SuspectReason::TooSmall);
    }
    if width_mm > MAX_PLAUSIBLE_MM || height_mm > MAX_PLAUSIBLE_MM {
        return Reliability::Suspect(SuspectReason::TooLarge);
    }
    if let Some((w, h)) = native.filter(|&(w, h)| w > 0 && h > 0) {
        let size_aspect = f64::from(width_mm) / f64::from(height_mm);
        let native_aspect = f64::from(w) / f64::from(h);
        if (size_aspect / native_aspect - 1.0).abs() > MAX_ASPECT_DEVIATION {
            return Reliability::Suspect(SuspectReason::AspectMismatch {
                size_aspect,
                native_aspect,
            });
        }
    }
    Reliability::Reliable
}

/// Parses an EDID blob, as read from sysfs or the registry.
///
/// # Errors
///
/// Returns [`EdidError::TooShort`] when `bytes` lacks a complete base block,
/// or [`EdidError::BadHeader`] when its header is invalid.
pub fn parse_edid(bytes: &[u8]) -> Result<EdidInfo, EdidError> {
    if bytes.len() < BLOCK_LEN {
        return Err(EdidError::TooShort { len: bytes.len() });
    }
    if bytes[..8] != HEADER {
        return Err(EdidError::BadHeader);
    }

    let declared_blocks = 1 + usize::from(bytes[126]);
    let checksums_valid = bytes.len() >= declared_blocks * BLOCK_LEN
        && bytes
            .as_chunks::<BLOCK_LEN>()
            .0
            .iter()
            .take(declared_blocks)
            .all(|block| block_sums_to_zero(block));

    let descriptors: Vec<&[u8]> = (0..4)
        .map(|i| {
            &bytes
                [FIRST_DESCRIPTOR + i * DESCRIPTOR_LEN..FIRST_DESCRIPTOR + (i + 1) * DESCRIPTOR_LEN]
        })
        .collect();
    let preferred = parse_timing(descriptors[0]);
    let monitor_name = descriptors.iter().find_map(|d| parse_name(d));

    let physical_size = {
        let (cm_w, cm_h) = (u32::from(bytes[21]), u32::from(bytes[22]));
        match preferred.as_ref().map(|t| t.image_mm) {
            // The timing's millimeters are the finer figure. The base block
            // rounds to centimeters.
            Some((w, h)) if w > 0 && h > 0 => PhysicalSize::Dimensions {
                width_mm: w,
                height_mm: h,
                precision: SizePrecision::Millimeters,
            },
            _ => match (cm_w, cm_h) {
                (0, 0) => PhysicalSize::Undefined,
                (w, 0) => PhysicalSize::AspectOnly((f64::from(w) + 99.0) / 100.0),
                (0, h) => PhysicalSize::AspectOnly(100.0 / (f64::from(h) + 99.0)),
                (w, h) => PhysicalSize::Dimensions {
                    width_mm: w * 10,
                    height_mm: h * 10,
                    precision: SizePrecision::Centimeters,
                },
            },
        }
    };

    let native_resolution = preferred.as_ref().map(|t| (t.width, t.height));
    Ok(EdidInfo {
        manufacturer: decode_manufacturer(bytes[8], bytes[9]),
        product_code: u16::from_le_bytes([bytes[10], bytes[11]]),
        monitor_name,
        native_resolution,
        refresh_hz: preferred.and_then(|t| t.refresh_hz),
        reliability: judge(physical_size, native_resolution),
        physical_size,
        checksums_valid,
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LookupSource {
    /// A `/sys/class/drm/<connector>/edid` file.
    Sysfs(PathBuf),
    /// The registry's per-monitor `EDID` value. Holds the monitor's device id.
    WindowsRegistry(String),
    /// This platform has no lookup, or none was attempted.
    Unavailable,
}

/// Why a lookup found no EDID.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LookupNote {
    UnsupportedPlatform,
    /// The caller has no monitor name to match on.
    NoMonitorName,
    /// No connected display carries that name.
    NotFound,
    /// More than one display matches, so any pick would be a guess.
    Ambiguous {
        candidates: usize,
    },
    /// The EDID has no native resolution to check the monitor's size against.
    NoNativeResolution,
    /// The EDID's resolution and aspect do not fit the monitor's pixel size,
    /// which means the name matched a different display than the one shown.
    ResolutionMismatch {
        native: (u32, u32),
        screen: (u32, u32),
    },
    Unreadable(io::ErrorKind),
    Invalid(EdidError),
}

#[derive(Debug, Clone, PartialEq)]
pub struct DisplayLookup {
    pub edid: Option<EdidInfo>,
    pub source: LookupSource,
    pub note: Option<LookupNote>,
}

impl DisplayLookup {
    fn none(note: LookupNote) -> Self {
        Self {
            edid: None,
            source: LookupSource::Unavailable,
            note: Some(note),
        }
    }
}

/// Checks that an EDID can describe a monitor that the desktop reports with
/// `size_px`. Desktops run displays at modes other than native and at scaled
/// sizes, so the check accepts the native resolution, any listed mode and any
/// size with the native aspect ratio (either orientation).
fn check_consistency(
    edid: &EdidInfo,
    size_px: (u32, u32),
    modes: &[(u32, u32)],
) -> Result<(), LookupNote> {
    let Some(native) = edid.native_resolution.filter(|&(w, h)| w > 0 && h > 0) else {
        return Err(LookupNote::NoNativeResolution);
    };
    if size_px.0 == 0 || size_px.1 == 0 {
        return Err(LookupNote::ResolutionMismatch {
            native,
            screen: size_px,
        });
    }
    let swapped = |(w, h): (u32, u32)| (h, w);
    if modes.contains(&size_px) || modes.contains(&swapped(size_px)) {
        return Ok(());
    }
    let aspect = |(w, h): (u32, u32)| f64::from(w) / f64::from(h);
    let (screen_aspect, native_aspect) = (aspect(size_px), aspect(native));
    let close = |a: f64, b: f64| (a / b - 1.0).abs() <= MAX_ASPECT_DEVIATION;
    if close(screen_aspect, native_aspect) || close(1.0 / screen_aspect, native_aspect) {
        Ok(())
    } else {
        Err(LookupNote::ResolutionMismatch {
            native,
            screen: size_px,
        })
    }
}

/// Kernel connector names carry the connector type's variant letter
/// (`HDMI-A-1`) that X11 drivers drop (`HDMI-1`), so compare without it.
fn normalize_connector(name: &str) -> String {
    name.trim()
        .to_ascii_uppercase()
        .replace("-A-", "-")
        .replace("-B-", "-")
}

/// `"1920x1080"`, `"1920x1080i"` and `"1920x1080_60.00"` all name 1920 by 1080.
fn parse_mode(line: &str) -> Option<(u32, u32)> {
    let (w, rest) = line.trim().split_once('x')?;
    let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
    Some((w.parse().ok()?, digits.parse().ok()?))
}

struct SysfsDisplay {
    connector: String,
    path: PathBuf,
    edid: EdidInfo,
    modes: Vec<(u32, u32)>,
}

/// Lists the connectors under a sysfs DRM directory, each with its own directory.
///
/// # Errors
///
/// Fails if `root` can't be read.
pub fn sysfs_connectors(root: &Path) -> io::Result<impl Iterator<Item = (String, PathBuf)>> {
    Ok(fs::read_dir(root)?.filter_map(|entry| {
        let entry = entry.ok()?;
        // Entries are `card<N>-<connector>`. Bare `card<N>` and `renderD*` are not connectors.
        let file_name = entry.file_name();
        let (card, connector) = file_name.to_str()?.split_once('-')?;
        card.starts_with("card")
            .then(|| (connector.to_owned(), entry.path()))
    }))
}

fn read_sysfs_displays(root: &Path) -> Result<Vec<SysfsDisplay>, io::Error> {
    let mut found = Vec::new();
    for (connector, directory) in sysfs_connectors(root)? {
        let Some(Ok(edid)) = sysfs_edid(&directory).map(|bytes| parse_edid(&bytes)) else {
            continue;
        };
        let edid_path = directory.join("edid");
        let modes = fs::read_to_string(directory.join("modes")).map_or_else(
            |_| Vec::new(),
            |text| text.lines().filter_map(parse_mode).collect(),
        );
        found.push(SysfsDisplay {
            connector,
            path: edid_path,
            edid,
            modes,
        });
    }
    Ok(found)
}

/// The EDID bytes in a connector's sysfs directory. `None` when there are none, as on a
/// disconnected connector or a virtual output.
pub fn sysfs_edid(directory: &Path) -> Option<Vec<u8>> {
    fs::read(directory.join("edid"))
        .ok()
        .filter(|edid| !edid.is_empty())
}

/// Finds the EDID for `monitor_name` under a sysfs DRM directory.
/// Matches connector names first, then EDID monitor names. Ambiguous matches
/// return no EDID.
pub fn lookup_in_sysfs(
    root: &Path,
    monitor_name: Option<&str>,
    size_px: (u32, u32),
) -> DisplayLookup {
    let Some(name) = monitor_name.map(str::trim).filter(|n| !n.is_empty()) else {
        return DisplayLookup::none(LookupNote::NoMonitorName);
    };
    let displays = match read_sysfs_displays(root) {
        Ok(d) => d,
        Err(e) => return DisplayLookup::none(LookupNote::Unreadable(e.kind())),
    };

    let wanted = normalize_connector(name);
    let mut matches: Vec<&SysfsDisplay> = displays
        .iter()
        .filter(|d| normalize_connector(&d.connector) == wanted)
        .collect();
    if matches.is_empty() {
        matches = displays
            .iter()
            .filter(|d| {
                d.edid
                    .monitor_name
                    .as_deref()
                    .is_some_and(|n| n.eq_ignore_ascii_case(name))
            })
            .collect();
    }
    match matches.as_slice() {
        [] => DisplayLookup::none(LookupNote::NotFound),
        [one] => match check_consistency(&one.edid, size_px, &one.modes) {
            Ok(()) => DisplayLookup {
                edid: Some(one.edid.clone()),
                source: LookupSource::Sysfs(one.path.clone()),
                note: None,
            },
            Err(note) => DisplayLookup::none(note),
        },
        many => DisplayLookup::none(LookupNote::Ambiguous {
            candidates: many.len(),
        }),
    }
}

/// Splits `\\?\DISPLAY#DELA0A1#5&10a2aa7&0&UID4357#{e6f07b5f-ee97-4a90-b076-33f57bf4eaa7}`, a
/// monitor's device interface path, into the hardware id and instance that name its
/// `Enum\DISPLAY` key.
#[cfg(any(windows, test))]
fn parse_monitor_path(path: &str) -> Option<(&str, &str)> {
    let mut parts = path.strip_prefix(r"\\?\DISPLAY#")?.split('#');
    let (hardware_id, instance) = (parts.next()?, parts.next()?);
    (!hardware_id.is_empty() && !instance.is_empty()).then_some((hardware_id, instance))
}

#[cfg(windows)]
#[expect(
    unsafe_code,
    reason = "Win32 registry and display-device calls to read a monitor's EDID"
)]
mod windows_registry {
    use std::ptr::{null, null_mut};

    use windows_sys::Win32::Foundation::ERROR_SUCCESS;
    use windows_sys::Win32::Graphics::Gdi::{
        DISPLAY_DEVICE_ACTIVE, DISPLAY_DEVICEW, EnumDisplayDevicesW,
    };
    use windows_sys::Win32::System::Registry::{
        HKEY, HKEY_LOCAL_MACHINE, KEY_READ, REG_BINARY, RegCloseKey, RegOpenKeyExW,
        RegQueryValueExW,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::EDD_GET_DEVICE_INTERFACE_NAME;

    use super::{
        DisplayLookup, LookupNote, LookupSource, check_consistency, parse_edid, parse_monitor_path,
    };

    /// Registry values here are a few hundred bytes. Anything larger is not an EDID.
    const MAX_VALUE_BYTES: u32 = 64 * 1024;
    const MAX_ADAPTERS: u32 = 64;
    const MAX_MONITORS_PER_ADAPTER: u32 = 16;

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn from_wide(buffer: &[u16]) -> String {
        let end = buffer.iter().position(|&c| c == 0).unwrap_or(buffer.len());
        String::from_utf16_lossy(&buffer[..end])
    }

    /// An open registry key, closed on drop. Invariant: the handle came from a
    /// successful `RegOpenKeyExW` and only `Drop` closes it.
    struct Key(HKEY);

    impl Key {
        fn open(parent: HKEY, path: &str) -> Option<Key> {
            let path = wide(path);
            let mut key: HKEY = null_mut();
            // SAFETY: `parent` is `HKEY_LOCAL_MACHINE` or another `Key`'s open
            // handle, `path` is NUL-terminated and outlives the call, and `key`
            // is a valid out pointer.
            let status = unsafe { RegOpenKeyExW(parent, path.as_ptr(), 0, KEY_READ, &mut key) };
            (status == ERROR_SUCCESS).then_some(Key(key))
        }

        fn value(&self, name: &str, expected_type: u32) -> Option<Vec<u8>> {
            let name = wide(name);
            let mut kind = 0u32;
            let mut size = 0u32;
            // SAFETY: `self.0` is open (struct invariant), `name` is
            // NUL-terminated, and `kind` and `size` are valid out pointers. A
            // null data pointer asks only for the type and size.
            let status = unsafe {
                RegQueryValueExW(
                    self.0,
                    name.as_ptr(),
                    null(),
                    &mut kind,
                    null_mut(),
                    &mut size,
                )
            };
            if status != ERROR_SUCCESS
                || kind != expected_type
                || size == 0
                || size > MAX_VALUE_BYTES
            {
                return None;
            }
            let mut data = vec![0u8; size as usize];
            // SAFETY: as above, and `data` has `size` writable bytes, which is
            // also what `size` tells the call.
            let status = unsafe {
                RegQueryValueExW(
                    self.0,
                    name.as_ptr(),
                    null(),
                    &mut kind,
                    data.as_mut_ptr(),
                    &mut size,
                )
            };
            if status != ERROR_SUCCESS || kind != expected_type || size as usize > data.len() {
                return None;
            }
            data.truncate(size as usize);
            Some(data)
        }
    }

    impl Drop for Key {
        fn drop(&mut self) {
            // SAFETY: the handle came from a successful `RegOpenKeyExW` and is closed once.
            unsafe { RegCloseKey(self.0) };
        }
    }

    fn display_device() -> DISPLAY_DEVICEW {
        // SAFETY: DISPLAY_DEVICEW is plain integers and arrays, for which all-zero is valid.
        let mut device: DISPLAY_DEVICEW = unsafe { std::mem::zeroed() };
        device.cb = size_of::<DISPLAY_DEVICEW>() as u32;
        device
    }

    /// The device interface paths of the active monitors showing the display source `name`,
    /// such as `\\.\DISPLAY1`. Mirrored monitors share one source. Empty when there is none.
    pub fn monitor_paths(name: &str) -> Vec<String> {
        let mut paths = Vec::new();
        let Some(adapter) = adapter_named(name) else {
            return paths;
        };
        for index in 0..MAX_MONITORS_PER_ADAPTER {
            let mut monitor = display_device();
            // SAFETY: `DeviceName` is the NUL-terminated name Windows returned and `monitor` has `cb` set.
            let ok = unsafe {
                EnumDisplayDevicesW(
                    adapter.DeviceName.as_ptr(),
                    index,
                    &mut monitor,
                    EDD_GET_DEVICE_INTERFACE_NAME,
                )
            };
            if ok == 0 {
                break;
            }
            if monitor.StateFlags & DISPLAY_DEVICE_ACTIVE != 0 {
                paths.push(from_wide(&monitor.DeviceID));
            }
        }
        paths
    }

    fn adapter_named(name: &str) -> Option<DISPLAY_DEVICEW> {
        for index in 0..MAX_ADAPTERS {
            let mut adapter = display_device();
            // SAFETY: a null device name enumerates adapters, and `adapter` has `cb` set.
            let ok = unsafe { EnumDisplayDevicesW(null(), index, &mut adapter, 0) };
            if ok == 0 {
                return None;
            }
            if from_wide(&adapter.DeviceName).eq_ignore_ascii_case(name) {
                return Some(adapter);
            }
        }
        None
    }

    /// Reads the `EDID` value of the monitor instance at `path`. Instances of the same model
    /// that were attached before have keys of their own, so theirs are not read.
    pub fn read_edid(path: &str) -> Option<Vec<u8>> {
        let (hardware_id, instance) = parse_monitor_path(path)?;
        Key::open(
            HKEY_LOCAL_MACHINE,
            &format!(
                r"SYSTEM\CurrentControlSet\Enum\DISPLAY\{hardware_id}\{instance}\Device Parameters"
            ),
        )?
        .value("EDID", REG_BINARY)
    }

    pub(super) fn lookup(monitor_name: Option<&str>, size_px: (u32, u32)) -> DisplayLookup {
        let Some(name) = monitor_name.map(str::trim).filter(|n| !n.is_empty()) else {
            return DisplayLookup::none(LookupNote::NoMonitorName);
        };
        let paths = monitor_paths(name);
        let path = match paths.as_slice() {
            [] => return DisplayLookup::none(LookupNote::NotFound),
            [one] => one.clone(),
            // Mirrored displays share the adapter name and may differ in size.
            many => {
                return DisplayLookup::none(LookupNote::Ambiguous {
                    candidates: many.len(),
                });
            }
        };
        let Some(bytes) = read_edid(&path) else {
            return DisplayLookup::none(LookupNote::NotFound);
        };
        let edid = match parse_edid(&bytes) {
            Ok(edid) => edid,
            Err(e) => return DisplayLookup::none(LookupNote::Invalid(e)),
        };
        match check_consistency(&edid, size_px, &[]) {
            Ok(()) => DisplayLookup {
                edid: Some(edid),
                source: LookupSource::WindowsRegistry(path),
                note: None,
            },
            Err(note) => DisplayLookup::none(note),
        }
    }
}

/// Reading a monitor's raw EDID on Windows, by its device interface path.
#[cfg(windows)]
pub use windows_registry::{monitor_paths, read_edid};

/// Looks up EDID for `monitor_name`.
///
/// Takes the connector name on Linux or `\\.\DISPLAYn` on Windows, plus the
/// current size `size_px`. Returns no EDID and a note on failure. Reads
/// user-readable files and registry keys only, with no network or device I/O.
pub fn lookup(monitor_name: Option<&str>, size_px: (u32, u32)) -> DisplayLookup {
    #[cfg(target_os = "linux")]
    {
        lookup_in_sysfs(Path::new("/sys/class/drm"), monitor_name, size_px)
    }
    #[cfg(windows)]
    {
        windows_registry::lookup(monitor_name, size_px)
    }
    #[cfg(not(any(target_os = "linux", windows)))]
    {
        let _ = (monitor_name, size_px);
        DisplayLookup::none(LookupNote::UnsupportedPlatform)
    }
}

#[cfg(test)]
mod tests;
