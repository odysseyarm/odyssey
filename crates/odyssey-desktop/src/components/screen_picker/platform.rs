//! What the operating system says about an attached display: the name that game engines report
//! too, and what stays with the monitor. On Windows and Wayland GPUI's `uuid()` is only a hash
//! of that name, so the identity there is a hash of the monitor's EDID.

use gpui::PlatformDisplay;
use sha2::{Digest as _, Sha256};

use super::monitor_layout::DesktopRect;

/// What identifies an attached display's monitor. Each part is `None` where the system gives
/// none.
#[derive(Debug, Default, PartialEq)]
pub(super) struct SystemNames {
    /// The connector name under Wayland, or the GDI device name on Windows.
    pub(super) os_name: Option<String>,
    /// What stays with the monitor when it moves or reconnects.
    pub(super) identity: Option<String>,
    /// The Windows device path, which tells apart monitors that share an identity.
    pub(super) device_path: Option<String>,
    /// Where the display is in physical pixels, on Windows.
    pub(super) physical: Option<DesktopRect>,
}

pub(super) fn identify(display: &dyn PlatformDisplay) -> SystemNames {
    os::identify(display)
}

#[cfg(any(target_os = "linux", windows))]
fn edid_identity(edid: Option<Vec<u8>>) -> Option<String> {
    edid.map(|edid| hex::encode(Sha256::digest(edid)))
}

/// The connector name and the monitor's EDID under Wayland. X11 gives neither, because GPUI
/// lists X screens there and not monitors.
#[cfg(target_os = "linux")]
mod os {
    use std::path::Path;

    use gpui::PlatformDisplay;
    use odyssey_autocalib::display::{sysfs_connectors, sysfs_edid};
    use uuid::Uuid;

    use super::{SystemNames, edid_identity};

    pub(super) fn identify(display: &dyn PlatformDisplay) -> SystemNames {
        display.uuid().map_or_else(
            |_| SystemNames::default(),
            |uuid| wayland_output(Path::new("/sys/class/drm"), uuid),
        )
    }

    fn wayland_output(drm: &Path, uuid: Uuid) -> SystemNames {
        // GPUI gives a Wayland output's connector name only as this hash, so match it to join
        // the output to its connector.
        let found = sysfs_connectors(drm).ok().and_then(|mut connectors| {
            connectors.find(|(name, _)| Uuid::new_v5(&Uuid::NAMESPACE_DNS, name.as_bytes()) == uuid)
        });
        let Some((name, directory)) = found else {
            return SystemNames::default();
        };
        SystemNames {
            os_name: Some(name),
            identity: edid_identity(sysfs_edid(&directory)),
            device_path: None,
            physical: None,
        }
    }

    #[cfg(test)]
    mod tests {
        use std::fs;

        use super::*;

        #[test]
        fn a_wayland_output_is_joined_to_its_connector_and_edid() {
            let drm = tempfile::tempdir().expect("temporary directory");
            for (entry, edid) in [("card1-HDMI-A-1", &b"edid"[..]), ("card1-DP-1", b"")] {
                let directory = drm.path().join(entry);
                fs::create_dir(&directory).expect("connector directory");
                fs::write(directory.join("edid"), edid).expect("edid");
            }
            let output = |name: &str| {
                let found = wayland_output(
                    drm.path(),
                    Uuid::new_v5(&Uuid::NAMESPACE_DNS, name.as_bytes()),
                );
                (found.os_name, found.identity)
            };

            assert_eq!(
                output("HDMI-A-1"),
                (Some("HDMI-A-1".into()), edid_identity(Some(b"edid".into())))
            );
            assert_eq!(output("DP-1"), (Some("DP-1".into()), None));
            assert_eq!(output("DP-2"), (None, None));
        }
    }
}

/// The GDI device name, and the path and EDID of the monitor on it.
#[cfg(windows)]
#[expect(
    unsafe_code,
    reason = "a Win32 call that names and places a monitor's display source"
)]
mod os {
    use gpui::PlatformDisplay;
    use odyssey_autocalib::display::{monitor_paths, read_edid};
    use windows_sys::Win32::Graphics::Gdi::{GetMonitorInfoW, HMONITOR, MONITORINFOEXW};

    use super::{DesktopRect, SystemNames, edid_identity};

    pub(super) fn identify(display: &dyn PlatformDisplay) -> SystemNames {
        // GPUI's display id on Windows is the monitor handle.
        let monitor = u64::from(display.id()) as usize as HMONITOR;
        let mut info = MONITORINFOEXW::default();
        info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
        // SAFETY: `cbSize` says that `monitorInfo` is followed by the device name.
        if unsafe { GetMonitorInfoW(monitor, (&raw mut info).cast()) } == 0 {
            return SystemNames::default();
        }
        let area = info.monitorInfo.rcMonitor;
        let end = info
            .szDevice
            .iter()
            .position(|&unit| unit == 0)
            .unwrap_or(info.szDevice.len());
        let os_name = String::from_utf16_lossy(&info.szDevice[..end]);
        // Mirrored monitors share a source, so no one of them identifies it.
        let device_path = match <[String; 1]>::try_from(monitor_paths(&os_name)) {
            Ok([path]) => Some(path),
            Err(_) => None,
        };
        SystemNames {
            identity: edid_identity(device_path.as_deref().and_then(read_edid)),
            device_path,
            os_name: Some(os_name),
            physical: Some(DesktopRect {
                x: area.left.into(),
                y: area.top.into(),
                width: (area.right - area.left).into(),
                height: (area.bottom - area.top).into(),
            }),
        }
    }
}

/// No name, and on macOS the display's UUID, which GPUI takes from
/// `CGDisplayCreateUUIDFromDisplayID`.
#[cfg(not(any(target_os = "linux", windows)))]
mod os {
    use gpui::PlatformDisplay;

    use super::SystemNames;

    pub(super) fn identify(display: &dyn PlatformDisplay) -> SystemNames {
        SystemNames {
            identity: display.uuid().ok().map(|uuid| uuid.to_string()),
            ..SystemNames::default()
        }
    }
}
