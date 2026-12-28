//! Finds Odyssey devices on USB: which ones are there, and when one comes or goes.
//!
//! All of it comes from what the system lists, so it includes devices that can't be opened.

use std::fmt;
use std::pin::Pin;
use std::task::{Context, Poll, ready};

use nusb::hotplug::{HotplugEvent, HotplugWatch};
use nusb::{DeviceId, DeviceInfo, MaybeFuture};
use odyssey_protocol::{ProductId, USB_VENDOR_ID};
use tokio_stream::Stream;

/// The product id of the bootloader that dongle boards are sold with. The bootloader of the
/// ATS VM has the same one.
pub const DONGLE_FACTORY_BOOTLOADER_ID: u16 = 0x521f;

/// Class and subclass of a USB firmware update interface. A bootloader has one, and so has an
/// application that can be told to restart into its bootloader.
pub const DFU_CLASS: u8 = 0xFE;
pub const DFU_SUBCLASS: u8 = 0x01;
const DFU_PROTOCOL_DFU_MODE: u8 = 0x02;

/// What the bootloaders add to the product id of the application.
///
/// It is an offset because 0x5210 and 0x5211 already have bit 4 set, so setting the bit would not
/// be reversible.
const BOOTLOADER_ID_OFFSET: u16 = 0x10;

/// The product id a device has while its bootloader runs.
#[must_use]
pub const fn bootloader_id(product_id: u16) -> u16 {
    product_id + BOOTLOADER_ID_OFFSET
}

/// Whether an interface says that the bootloader is running.
///
/// The class alone says nothing: an application's update interface has the same one.
#[must_use]
pub const fn is_dfu_mode(class: u8, subclass: u8, protocol: u8) -> bool {
    class == DFU_CLASS && subclass == DFU_SUBCLASS && protocol == DFU_PROTOCOL_DFU_MODE
}

/// What a device is while it runs what it runs now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Tracker,
    Dongle,
    MarkerBoard,
    /// Any of the others in its bootloader, where it only takes firmware.
    Bootloader,
}

/// An Odyssey device on USB, as the system lists it.
#[derive(Clone, Debug)]
pub struct UsbDevice {
    info: DeviceInfo,
    kind: Kind,
    product: ProductId,
}

impl UsbDevice {
    /// Returns the device, or `None` if it isn't one of ours.
    #[must_use]
    pub fn from_info(info: DeviceInfo) -> Option<Self> {
        if info.vendor_id() != USB_VENDOR_ID {
            return None;
        }
        let dfu_mode = info.interfaces().any(|interface| {
            is_dfu_mode(
                interface.class(),
                interface.subclass(),
                interface.protocol(),
            )
        });
        let (kind, product) = identify(info.product_id(), info.serial_number(), dfu_mode)?;
        Some(Self {
            info,
            kind,
            product,
        })
    }

    #[must_use]
    pub fn kind(&self) -> Kind {
        self.kind
    }

    /// The product, also while its bootloader runs under another product id.
    #[must_use]
    pub fn product(&self) -> ProductId {
        self.product
    }

    /// The UUID, which the serial number holds. Some old bootloaders have the same serial number
    /// on every device, and a dongle's factory bootloader has a number of its own.
    #[must_use]
    pub fn uuid(&self) -> Option<[u8; 6]> {
        if self.info.product_id() == DONGLE_FACTORY_BOOTLOADER_ID {
            return None;
        }
        uuid_from_serial(self.product, self.info.serial_number()?)
    }

    /// Tells the devices that are plugged in apart. A device that was plugged in again can have
    /// another one.
    #[must_use]
    pub fn id(&self) -> DeviceId {
        self.info.id()
    }

    /// What nusb knows about the device, and how to open it.
    #[must_use]
    pub fn info(&self) -> &DeviceInfo {
        &self.info
    }

    #[must_use]
    pub fn into_info(self) -> DeviceInfo {
        self.info
    }
}

fn identify(product_id: u16, serial: Option<&str>, dfu_mode: bool) -> Option<(Kind, ProductId)> {
    if let Some(product) = ProductId::from_u16(product_id) {
        let kind = match product {
            // Bootloaders that predate their own product id have the application's.
            _ if dfu_mode => Kind::Bootloader,
            ProductId::AtsVm | ProductId::AtsLite | ProductId::AtsPro => Kind::Tracker,
            ProductId::Mux => Kind::Dongle,
            ProductId::MarkerBoard => Kind::MarkerBoard,
        };
        return Some((kind, product));
    }
    // The serial number of an ATS VM's bootloader isn't an address: it is the same on every unit.
    let is_address = |serial: &str| {
        matches!(serial.len(), 12 | 16) && serial.bytes().all(|byte| byte.is_ascii_hexdigit())
    };
    if product_id == DONGLE_FACTORY_BOOTLOADER_ID && serial.is_some_and(is_address) {
        return Some((Kind::Bootloader, ProductId::Mux));
    }
    let product = ProductId::from_u16(product_id.checked_sub(BOOTLOADER_ID_OFFSET)?)?;
    Some((Kind::Bootloader, product))
}

/// The UUID in the serial number of a `product`, or `None` if there is none in it.
///
/// It is the first six bytes of the chip's id as hexadecimal digits. The serial number of a dongle
/// goes on with the other two.
#[must_use]
pub fn uuid_from_serial(product: ProductId, serial: &str) -> Option<[u8; 6]> {
    let len = if product == ProductId::Mux { 8 } else { 6 };
    let mut digits = serial
        .bytes()
        .filter(|byte| !matches!(byte, b':' | b'-'))
        .map(|byte| char::from(byte).to_digit(16));
    let mut chip_id = [0; 8];
    for byte in &mut chip_id[..len] {
        let (high, low) = (digits.next()??, digits.next()??);
        *byte = (high << 4 | low) as u8;
    }
    if digits.next().is_some() {
        return None;
    }
    chip_id.first_chunk().copied()
}

/// Lists our devices that are plugged in. Can block with `wait` or be awaited.
///
/// # Errors
/// Returns nusb's error if the system can't list its USB devices.
pub fn list() -> impl MaybeFuture<Output = Result<Vec<UsbDevice>, nusb::Error>> {
    nusb::list_devices().map_ok(|devices| devices.filter_map(UsbDevice::from_info).collect())
}

/// A change on USB.
#[derive(Clone, Debug)]
pub enum UsbEvent {
    /// One of our devices was plugged in, or came back after a restart.
    Connected(UsbDevice),
    /// Some device is gone. The system doesn't say any more whether it was one of ours.
    Disconnected(DeviceId),
}

impl UsbEvent {
    fn new(event: HotplugEvent) -> Option<Self> {
        match event {
            HotplugEvent::Connected(info) => UsbDevice::from_info(info).map(Self::Connected),
            HotplugEvent::Disconnected(id) => Some(Self::Disconnected(id)),
        }
    }
}

/// Watches for devices that come and go from now on. Call it before [`list`] to miss none.
///
/// # Errors
/// Returns nusb's error if the system can't tell about changes.
pub fn watch() -> Result<Watch, nusb::Error> {
    nusb::watch_devices().map(Watch)
}

/// The stream of [`watch`].
pub struct Watch(HotplugWatch);

impl fmt::Debug for Watch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Watch").finish_non_exhaustive()
    }
}

impl Stream for Watch {
    type Item = UsbEvent;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<UsbEvent>> {
        loop {
            match ready!(Pin::new(&mut self.0).poll_next(cx)) {
                Some(event) => {
                    if let Some(event) = UsbEvent::new(event) {
                        return Poll::Ready(Some(event));
                    }
                }
                None => return Poll::Ready(None),
            }
        }
    }
}

/// Made-up devices for tests. They don't exist, so opening one fails at once.
#[cfg(all(any(test, feature = "sim"), target_os = "linux"))]
pub mod made_up {
    use std::sync::atomic::{AtomicU32, Ordering};

    use super::{DFU_CLASS, DFU_SUBCLASS, DeviceInfo};

    /// What the system lists for a device.
    #[derive(Clone, Copy, Debug)]
    pub struct MadeUp<'a> {
        pub vendor_id: u16,
        pub product_id: u16,
        pub serial: Option<&'a str>,
        /// The address on the bus, which gives the device its id.
        pub address: u8,
        /// The protocol of its update interface: 1 in an application, 2 in a bootloader.
        pub dfu_protocol: Option<u8>,
    }

    impl MadeUp<'_> {
        /// # Errors
        /// Returns an error if the files that describe it can't be written.
        pub fn info(self) -> std::io::Result<DeviceInfo> {
            static NEXT: AtomicU32 = AtomicU32::new(0);
            let device = std::env::temp_dir().join(format!(
                "odyssey-made-up-usb-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            std::fs::create_dir_all(&device)?;
            let mut attributes = vec![
                ("busnum", "250".to_owned()),
                ("devnum", self.address.to_string()),
                ("devpath", self.address.to_string()),
                ("idVendor", format!("{:04x}", self.vendor_id)),
                ("idProduct", format!("{:04x}", self.product_id)),
                ("bcdDevice", "0100".to_owned()),
                ("version", "2.00".to_owned()),
                ("bDeviceClass", "00".to_owned()),
                ("bDeviceSubClass", "00".to_owned()),
                ("bDeviceProtocol", "00".to_owned()),
            ];
            attributes.extend(self.serial.map(|serial| ("serial", serial.to_owned())));
            for (name, value) in attributes {
                std::fs::write(device.join(name), value)?;
            }
            if let Some(protocol) = self.dfu_protocol {
                let interface = device.join("1-1:1.0");
                std::fs::create_dir(&interface)?;
                for (name, value) in [
                    ("bInterfaceNumber", 0),
                    ("bInterfaceClass", DFU_CLASS),
                    ("bInterfaceSubClass", DFU_SUBCLASS),
                    ("bInterfaceProtocol", protocol),
                ] {
                    std::fs::write(interface.join(name), format!("{value:02x}"))?;
                }
            }
            let info = DeviceInfo::from_sysfs_path(&device)?;
            std::fs::remove_dir_all(device)?;
            Ok(info)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_product_id_and_the_interfaces_tell_what_a_device_is() {
        use ProductId::{AtsLite, AtsPro, AtsVm, MarkerBoard, Mux};

        let serial = Some("aabbccddeeff");
        for (product_id, dfu_mode, expected) in [
            (0x520f, false, Some((Kind::Tracker, AtsVm))),
            (0x5210, false, Some((Kind::Tracker, AtsLite))),
            (0x5211, false, Some((Kind::Tracker, AtsPro))),
            (0x5212, false, Some((Kind::Dongle, Mux))),
            (0x5213, false, Some((Kind::MarkerBoard, MarkerBoard))),
            (0x5220, true, Some((Kind::Bootloader, AtsLite))),
            (0x5221, true, Some((Kind::Bootloader, AtsPro))),
            (0x5222, true, Some((Kind::Bootloader, Mux))),
            (0x5223, true, Some((Kind::Bootloader, MarkerBoard))),
            // An old bootloader under the product id of the application.
            (0x5210, true, Some((Kind::Bootloader, AtsLite))),
            (0x5214, false, None),
            (0xffff, true, None),
            (0, false, None),
        ] {
            let found = identify(product_id, serial, dfu_mode);
            assert_eq!(found, expected, "{product_id:04x} {dfu_mode}");
        }
    }

    #[test]
    fn the_udev_rules_cover_exactly_our_devices() {
        let rules = include_str!("../70-odyssey.rules");
        let ours: Vec<String> = (0..=u16::MAX)
            .filter(|&product_id| identify(product_id, None, false).is_some())
            .map(|product_id| {
                format!(
                    "SUBSYSTEM==\"usb\", ENV{{DEVTYPE}}==\"usb_device\", \
                     ATTR{{idVendor}}==\"{USB_VENDOR_ID:04x}\", \
                     ATTR{{idProduct}}==\"{product_id:04x}\", TAG+=\"uaccess\""
                )
            })
            .collect();
        let usb: Vec<&str> = rules
            .lines()
            .filter(|line| line.starts_with("SUBSYSTEM==\"usb\""))
            .collect();
        assert_eq!(usb, ours);
    }

    #[test]
    fn a_factory_bootloader_has_an_address_and_that_of_an_ats_vm_has_not() {
        let product = |serial| identify(DONGLE_FACTORY_BOOTLOADER_ID, serial, false);
        for serial in ["C0FFEE123456", "00112233aabbccdd"] {
            let dongle = Some((Kind::Bootloader, ProductId::Mux));
            assert_eq!(product(Some(serial)), dongle, "{serial}");
        }
        // The first one is the serial number of every ATS VM's bootloader.
        for serial in [Some("1235678"), Some("C0FFEE12345Z"), None] {
            let tracker = Some((Kind::Bootloader, ProductId::AtsVm));
            assert_eq!(product(serial), tracker, "{serial:?}");
        }
    }

    #[test]
    fn a_serial_number_gives_the_uuid_with_and_without_separators() {
        let uuid = Some([0xAA, 0xBB, 0xCC, 0xDD, 0xEE, 0xFF]);
        for serial in ["AABBCCDDEEFF", "aa:bb:cc:dd:ee:ff", "aa-bb-cc-dd-ee-ff"] {
            assert_eq!(uuid_from_serial(ProductId::AtsPro, serial), uuid);
        }
        assert_eq!(uuid_from_serial(ProductId::Mux, "AABBCCDDEEFF0011"), uuid);
    }

    #[test]
    fn a_serial_number_of_another_form_has_no_uuid() {
        for serial in [
            "",
            "1235678",
            "AABBCCDDEE",
            "AABBCCDDEEFF00",
            "AABBCCDDEEFF0011",
            "zzAABBCCDDEEFF",
            "AABB CCDDEEFF",
            "0\u{e9}00000000000",
        ] {
            assert_eq!(
                uuid_from_serial(ProductId::AtsPro, serial),
                None,
                "{serial}"
            );
        }
        assert_eq!(uuid_from_serial(ProductId::Mux, "AABBCCDDEEFF"), None);
    }

    #[cfg(target_os = "linux")]
    mod made_up_devices {
        use super::*;
        use crate::find::made_up::MadeUp;

        const TRACKER: MadeUp<'_> = MadeUp {
            vendor_id: USB_VENDOR_ID,
            product_id: 0x5211,
            serial: Some("aabbccddeeff"),
            address: 1,
            dfu_protocol: Some(1),
        };

        #[test]
        fn only_our_devices_are_found() {
            let listed = [
                TRACKER,
                MadeUp {
                    vendor_id: 0x046d,
                    ..TRACKER
                },
                MadeUp {
                    product_id: 0x0001,
                    ..TRACKER
                },
                MadeUp {
                    product_id: 0x5212,
                    serial: Some("0123456789ABCDEF"),
                    ..TRACKER
                },
                MadeUp {
                    product_id: 0x5210,
                    serial: Some("1235678"),
                    dfu_protocol: Some(2),
                    ..TRACKER
                },
                MadeUp {
                    product_id: DONGLE_FACTORY_BOOTLOADER_ID,
                    serial: Some("C0FFEE12345678AB"),
                    dfu_protocol: None,
                    ..TRACKER
                },
            ];
            let found: Vec<_> = listed
                .into_iter()
                .filter_map(|device| UsbDevice::from_info(device.info().unwrap()))
                .map(|device| (device.kind(), device.product(), device.uuid()))
                .collect();
            let tracker_uuid = [0xAA, 0xBB, 0xCC, 0xDD, 0xEE, 0xFF];
            let dongle_uuid = [0x01, 0x23, 0x45, 0x67, 0x89, 0xAB];
            assert_eq!(
                found,
                [
                    (Kind::Tracker, ProductId::AtsPro, Some(tracker_uuid)),
                    (Kind::Dongle, ProductId::Mux, Some(dongle_uuid)),
                    (Kind::Bootloader, ProductId::AtsLite, None),
                    (Kind::Bootloader, ProductId::Mux, None),
                ]
            );
        }

        #[test]
        fn a_foreign_device_that_is_plugged_in_is_no_event() {
            let connected = |vendor_id| {
                let device = MadeUp {
                    vendor_id,
                    ..TRACKER
                };
                UsbEvent::new(HotplugEvent::Connected(device.info().unwrap()))
            };
            assert!(connected(0x046d).is_none());
            let Some(UsbEvent::Connected(device)) = connected(USB_VENDOR_ID) else {
                panic!("a tracker was plugged in");
            };
            // It could have been ours, so every departure counts.
            let gone = UsbEvent::new(HotplugEvent::Disconnected(device.id()));
            assert!(matches!(gone, Some(UsbEvent::Disconnected(id)) if id == device.id()));
        }
    }
}
