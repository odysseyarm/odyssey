//! Remembers where devices were plugged in, so the `devices` console can still list a device
//! that is unplugged or powered off at its last USB position.
//!
//! The positions live in `odyssey-cli/device-positions.json` under the user's state directory.

use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{Read as _, Write as _};
use std::path::PathBuf;

use eros::Context as _;
use odyssey_usb_power::topology::normalize_location;

use super::backend::{Device, Inventory};
use super::illustrations;

const MAX_CACHE_BYTES: usize = 1024 * 1024;

pub(super) struct Cache {
    path: PathBuf,
    devices: Vec<Device>,
}

impl Cache {
    pub(super) fn load() -> eros::Result<Self> {
        Self::at(cache_path()?)
    }

    pub(super) fn refresh(&mut self, inventory: &mut Inventory) -> eros::Result<()> {
        let occupied: HashSet<_> = inventory
            .devices
            .iter()
            .filter_map(|device| normalize_location(&device.location))
            .collect();
        let mut next: Vec<_> = self
            .devices
            .iter()
            .filter(|remembered| {
                !occupied.contains(
                    &normalize_location(&remembered.location)
                        .expect("loaded USB locations are valid"),
                ) && !remembered.serial.as_ref().is_some_and(|serial| {
                    inventory.devices.iter().any(|device| {
                        device.vid == remembered.vid
                            && device.pid == remembered.pid
                            && device.serial.as_ref() == Some(serial)
                    })
                })
            })
            .cloned()
            .collect();
        inventory.devices.extend(next.iter().cloned());
        next.extend(
            inventory
                .devices
                .iter()
                .filter(|device| device.present && illustrations::supported(device.vid, device.pid))
                .map(|device| {
                    let mut device = device.clone();
                    device.present = false;
                    device
                }),
        );
        next.sort_by(|left, right| left.location.cmp(&right.location));
        validate_records(&next)?;
        if next != self.devices {
            self.persist(&next)?;
            self.devices = next;
        }
        Ok(())
    }

    fn at(path: PathBuf) -> eros::Result<Self> {
        let file = match File::open(&path) {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Self {
                    path,
                    devices: Vec::new(),
                });
            }
            Err(error) => {
                Err(error).context(format!("Open USB position cache {}", path.display()))?
            }
        };
        let mut bytes = Vec::new();
        file.take((MAX_CACHE_BYTES + 1) as u64)
            .read_to_end(&mut bytes)
            .context(format!("Read USB position cache {}", path.display()))?;
        if bytes.len() > MAX_CACHE_BYTES {
            eros::bail!("USB position cache exceeds {MAX_CACHE_BYTES} bytes");
        }
        let mut devices: Vec<Device> = serde_json::from_slice(&bytes).context(format!(
            "Invalid USB position cache JSON in {}",
            path.display()
        ))?;
        devices.retain(|device| illustrations::supported(device.vid, device.pid));
        validate_records(&devices)
            .context(format!("Invalid USB position cache {}", path.display()))?;
        Ok(Self { path, devices })
    }

    fn persist(&self, devices: &[Device]) -> eros::Result<()> {
        let bytes = serde_json::to_vec(devices).context("Serialize USB positions")?;
        if bytes.len() > MAX_CACHE_BYTES {
            eros::bail!("USB position cache exceeds {MAX_CACHE_BYTES} bytes");
        }
        let parent = self.path.parent().expect("cache path has a directory");
        fs::create_dir_all(parent).context("Create USB position state directory")?;
        let mut temporary = tempfile::NamedTempFile::new_in(parent)
            .context("Create temporary USB position cache")?;
        temporary.write_all(&bytes).context("Write USB positions")?;
        temporary.flush().context("Flush USB positions")?;
        temporary
            .as_file()
            .sync_all()
            .context("Sync USB positions")?;
        temporary
            .persist(&self.path)
            .map_err(|error| error.error)
            .context("Atomically save USB positions")?;
        Ok(())
    }
}

fn cache_path() -> eros::Result<PathBuf> {
    if let Some(path) = std::env::var_os("XDG_STATE_HOME").filter(|value| !value.is_empty()) {
        let path = PathBuf::from(path);
        if path.is_absolute() {
            return Ok(path.join("odyssey-cli").join("device-positions.json"));
        }
    }
    let home = std::env::var_os("HOME").filter(|value| !value.is_empty());
    let Some(home) = home.map(PathBuf::from).filter(|home| home.is_absolute()) else {
        eros::bail!("User state directory is unavailable for USB positions");
    };
    Ok(home.join(".local/state/odyssey-cli/device-positions.json"))
}

fn validate_records(devices: &[Device]) -> eros::Result<()> {
    let mut locations = HashSet::with_capacity(devices.len());
    for device in devices {
        if !safe_text(&device.name, 256)
            || device
                .serial
                .as_ref()
                .is_some_and(|serial| !safe_text(serial, 256))
        {
            eros::bail!("USB position cache contains invalid device text");
        }
        let Some(location) = normalize_location(&device.location) else {
            eros::bail!("USB position cache contains invalid USB location");
        };
        if !locations.insert(location) {
            eros::bail!("USB position cache contains duplicate USB locations");
        }
    }
    Ok(())
}

fn safe_text(value: &str, maximum: usize) -> bool {
    !value.is_empty() && value.len() <= maximum && !value.chars().any(char::is_control)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn device(location: &str, serial: Option<&str>, vid: u16) -> Device {
        Device {
            name: "Odyssey device".into(),
            vid,
            pid: if vid == 0x1915 { 0x520f } else { 1 },
            serial: serial.map(str::to_owned),
            location: location.into(),
            present: true,
        }
    }

    fn inventory(devices: Vec<Device>) -> Inventory {
        Inventory {
            devices,
            ports: Vec::new(),
            power_status: String::new(),
        }
    }

    #[test]
    fn restart_keeps_absent_position() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("positions.json");
        let mut cache = Cache::at(path.clone()).unwrap();
        let mut live = inventory(vec![device("005-1.1", Some("serial"), 0x1915)]);
        cache.refresh(&mut live).unwrap();
        drop(cache);
        let mut restarted = Cache::at(path).unwrap();
        let mut unplugged = inventory(Vec::new());
        restarted.refresh(&mut unplugged).unwrap();
        assert_eq!(unplugged.devices.len(), 1);
        assert!(!unplugged.devices[0].present);
        assert_eq!(unplugged.devices[0].location, "005-1.1");
    }

    #[test]
    fn load_drops_unsupported_records() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("positions.json");
        let mut unsupported = device("005-1.2", None, 0x1234);
        unsupported.pid = 2;
        let records = [device("005-1.1", None, 0x1915), unsupported];
        fs::write(&path, serde_json::to_vec(&records).unwrap()).unwrap();
        let cache = Cache::at(path).unwrap();
        assert_eq!(cache.devices.len(), 1);
        assert_eq!(cache.devices[0].location, "005-1.1");
    }

    #[test]
    fn unsupported_replacement_invalidates_position() {
        let dir = tempfile::tempdir().unwrap();
        let mut cache = Cache::at(dir.path().join("positions.json")).unwrap();
        let mut old = inventory(vec![device("005-1.1", None, 0x1915)]);
        cache.refresh(&mut old).unwrap();
        let mut replacement = device("5-1.1", None, 0x1234);
        replacement.pid = 2;
        let mut now = inventory(vec![replacement]);
        cache.refresh(&mut now).unwrap();
        assert_eq!(now.devices.len(), 1);
        assert_eq!(now.devices[0].vid, 0x1234);
        let mut restarted = Cache::at(dir.path().join("positions.json")).unwrap();
        let mut absent = inventory(Vec::new());
        restarted.refresh(&mut absent).unwrap();
        assert!(
            absent.devices.is_empty(),
            "replaced label must not resurrect after unplug"
        );
    }

    #[test]
    fn serial_device_move_removes_old_position() {
        let dir = tempfile::tempdir().unwrap();
        let mut cache = Cache::at(dir.path().join("positions.json")).unwrap();
        let mut first = inventory(vec![device("005-1.1", Some("serial"), 0x1915)]);
        cache.refresh(&mut first).unwrap();
        let mut moved = inventory(vec![device("005-2.1", Some("serial"), 0x1915)]);
        cache.refresh(&mut moved).unwrap();
        let mut absent = inventory(Vec::new());
        cache.refresh(&mut absent).unwrap();
        assert_eq!(absent.devices.len(), 1);
        assert_eq!(absent.devices[0].location, "005-2.1");
    }

    #[test]
    fn no_serial_devices_at_distinct_locations_stay_distinct() {
        let dir = tempfile::tempdir().unwrap();
        let mut cache = Cache::at(dir.path().join("positions.json")).unwrap();
        let mut live = inventory(vec![
            device("005-1.1", None, 0x1915),
            device("005-1.2", None, 0x1915),
        ]);
        cache.refresh(&mut live).unwrap();
        let mut absent = inventory(Vec::new());
        cache.refresh(&mut absent).unwrap();
        assert_eq!(absent.devices.len(), 2);
    }

    #[test]
    fn invalid_cache_is_not_overwritten() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("positions.json");
        fs::write(&path, b"not json").unwrap();
        assert!(Cache::at(path.clone()).is_err());
        assert_eq!(fs::read(path).unwrap(), b"not json");
    }

    #[test]
    fn failed_save_is_retried_and_live_device_remains_visible() {
        let dir = tempfile::tempdir().unwrap();
        let parent = dir.path().join("state");
        let path = parent.join("positions.json");
        let mut cache = Cache::at(path.clone()).unwrap();
        fs::write(&parent, b"blocks directory creation").unwrap();
        let mut live = inventory(vec![device("5-1.1", Some("serial"), 0x1915)]);
        assert!(cache.refresh(&mut live).is_err());
        assert_eq!(live.devices[0].serial.as_deref(), Some("serial"));
        assert!(live.devices[0].present);
        fs::remove_file(&parent).unwrap();
        cache.refresh(&mut live).unwrap();
        let mut restarted = Cache::at(path).unwrap();
        let mut absent = inventory(Vec::new());
        restarted.refresh(&mut absent).unwrap();
        assert_eq!(absent.devices[0].serial.as_deref(), Some("serial"));
        assert!(!absent.devices[0].present);
    }
}
