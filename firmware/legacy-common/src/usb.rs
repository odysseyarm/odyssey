use core::sync::atomic::{AtomicU32, Ordering};

use defmt::info;
use embassy_nrf::Peri;
use embassy_nrf::interrupt::typelevel::Binding;
use embassy_nrf::peripherals::USBD;
use embassy_nrf::usb::vbus_detect::HardwareVbusDetect;
use embassy_nrf::usb::{Driver as NrfUsbDriver, Endpoint, In, Out};
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::channel::{Channel, Receiver};
use embassy_sync::watch::Watch;
use embassy_usb::driver::{EndpointError, EndpointIn as _};
use embassy_usb::msos::windows_version;
use embassy_usb::types::StringIndex;
use embassy_usb::{Config as UsbConfig, UsbDevice, msos};
use odyssey_protocol::v1::UnitMsg;
use static_cell::{ConstStaticCell, StaticCell};

/// Most tasks that wait on the USB state at the same time. Each pending
/// `wait_until_*` call holds one receiver slot of the watch.
const USB_STATE_WAITERS: usize = 4;

mod transfer;
use transfer::BULK_MAX_PACKET_SIZE;
/// Since: Odyssey Desktop 0.7.0.
pub use transfer::TransferReader;

type UsbActiveWatch = Watch<CriticalSectionRawMutex, bool, USB_STATE_WAITERS>;

/// Waits on whether a USB host is using the device (see [`is_active`]). Up to
/// [`USB_STATE_WAITERS`] tasks can wait at once.
///
/// Since: Odyssey Desktop 0.7.0.
#[derive(Clone, Copy, Debug)]
pub struct UsbConfigHandle {
    watch: &'static UsbActiveWatch,
}

/// Whether a USB host is talking to the device: it has configured the device
/// and the bus is not suspended. False until [`usb_device`] has been called
/// and a host has enumerated the device.
///
/// Since: Odyssey Desktop 0.7.0.
pub fn is_active() -> bool {
    USB_ACTIVE.try_get().unwrap_or(false)
}

impl UsbConfigHandle {
    /// Returns once a host has configured the device and the bus is awake,
    /// immediately if that is already the case.
    ///
    /// # Panics
    ///
    /// Panics if more than [`USB_STATE_WAITERS`] waits are pending at once.
    ///
    /// # Since
    /// Odyssey Desktop 0.7.0.
    pub async fn wait_until_active(&self) {
        self.wait_for(true).await;
    }

    /// Returns as soon as the device is unplugged, reset, deconfigured or
    /// suspended, immediately if it already is.
    ///
    /// # Panics
    ///
    /// Panics if more than [`USB_STATE_WAITERS`] waits are pending at once.
    ///
    /// # Since
    /// Odyssey Desktop 0.7.0.
    pub async fn wait_until_inactive(&self) {
        self.wait_for(false).await;
    }

    async fn wait_for(&self, active: bool) {
        let start = generation();
        let mut receiver = self
            .watch
            .receiver()
            .expect("no more than USB_STATE_WAITERS tasks wait on the USB state at once");
        receiver
            .get_and(|state| *state == active || (!active && generation() != start))
            .await;
    }
}

use crate::utils::static_byte_buffer;

/// Since: Odyssey Desktop 0.7.0.
pub type UsbDriver = NrfUsbDriver<'static, HardwareVbusDetect>;
/// Since: Odyssey Desktop 0.7.0.
pub type StaticUsbDevice = UsbDevice<'static, UsbDriver>;

/// Since: Odyssey Desktop 0.7.0.
pub const VID: u16 = 0x1915;

/// Since: Odyssey Desktop 0.7.0.
#[embassy_executor::task]
pub async fn run_usb(mut dev: StaticUsbDevice) -> ! {
    dev.run().await
}

static USB_ACTIVE: UsbActiveWatch = Watch::new_with(false);

/// Counts USB connections: it changes whenever the device stops being active, even when a reset
/// and reconfiguration both finish before a task next looks.
static GENERATION: AtomicU32 = AtomicU32::new(0);

/// The current USB connection.
///
/// Since: Unreleased.
pub fn generation() -> u32 {
    GENERATION.load(Ordering::Relaxed)
}

/// Messages other tasks send on bulk IN, with the connection they are for.
static REPLIES: Channel<CriticalSectionRawMutex, (UnitMsg, u32), 4> = Channel::new();

/// Queues `msg` for bulk IN of USB connection `generation`. Drops it if the queue is full; the
/// bulk IN writer drops one for a connection that has ended.
///
/// Since: Unreleased.
pub fn try_send_reply(msg: UnitMsg, generation: u32) {
    let _ = REPLIES.try_send((msg, generation));
}

pub(crate) fn replies() -> Receiver<'static, CriticalSectionRawMutex, (UnitMsg, u32), 4> {
    REPLIES.receiver()
}

/// The two bulk IN endpoints of the vendor interface. The endpoint a transfer arrives on tells
/// the host which decoder applies: replies and events on `control`, reports on `data`.
///
/// Since: Unreleased.
#[expect(
    missing_debug_implementations,
    reason = "embassy endpoints have no Debug"
)]
pub struct UsbTx {
    /// Since: Unreleased.
    pub control: Endpoint<'static, In>,
    /// Since: Unreleased.
    pub data: Endpoint<'static, In>,
}

/// Since: Odyssey Desktop 0.7.0.
pub fn usb_device<Irqs>(
    pid: u16,
    device_id: [u8; 8],
    firmware_version: [u32; 3],
    firmware_version_string: &'static str,
    guid: &'static str,
    usbd: Peri<'static, USBD>,
    irqs: Irqs,
    vbus: HardwareVbusDetect,
    builder_callback: impl FnOnce(&mut embassy_usb::Builder<'static, UsbDriver>),
) -> (
    StaticUsbDevice,
    UsbTx,
    Endpoint<'static, Out>,
    UsbConfigHandle,
)
where
    Irqs: Binding<embassy_nrf::interrupt::typelevel::USBD, embassy_nrf::usb::InterruptHandler<USBD>>
        + Copy
        + 'static,
{
    let driver = UsbDriver::new(usbd, irqs, vbus);

    static SERIAL_BUF: ConstStaticCell<[u8; 12]> = ConstStaticCell::new([0; 12]);
    let serial_buf = SERIAL_BUF.take();
    for (i, &b) in device_id[..6].iter().enumerate() {
        const HEX: &[u8; 16] = b"0123456789abcdef";
        serial_buf[i * 2] = HEX[(b >> 4) as usize];
        serial_buf[i * 2 + 1] = HEX[(b & 0xf) as usize];
    }
    // SAFETY: serial_buf contains only ASCII hex digits
    let serial = unsafe { core::str::from_utf8_unchecked(serial_buf) };

    let mut config = UsbConfig::new(VID, pid);
    config.manufacturer = Some("Odyssey Arm");
    config.product = Some("ATS USB Legacy");
    config.serial_number = Some(serial);
    config.device_release = odyssey_version::firmware_bcd_device(firmware_version[0]);
    config.max_power = 310;
    config.max_packet_size_0 = 64;
    config.composite_with_iads = true;
    config.device_class = 0xEF;
    config.device_sub_class = 0x02;
    config.device_protocol = 0x01;

    let config_descriptor = static_byte_buffer!(256);
    let bos_descriptor = static_byte_buffer!(256);
    let msos_descriptor = static_byte_buffer!(512);
    let control_buf = static_byte_buffer!(256);

    let mut builder = embassy_usb::Builder::new(
        driver,
        config,
        config_descriptor,
        bos_descriptor,
        msos_descriptor,
        control_buf,
    );
    let firmware_version_index = builder.string();

    // Microsoft OS descriptors. Device-level headers are always needed.
    // Function-level headers only for composite devices.
    builder.msos_descriptor(windows_version::WIN8_1, 0);
    builder.msos_feature(msos::CompatibleIdFeatureDescriptor::new("WINUSB", ""));
    builder.msos_feature(msos::RegistryPropertyFeatureDescriptor::new(
        "DeviceInterfaceGUIDs",
        msos::PropertyData::RegMultiSz(&[guid]),
    ));

    static HANDLER: StaticCell<MyHandler> = StaticCell::new();
    let handler = HANDLER.init(MyHandler {
        active: &USB_ACTIVE,
        configured: false,
        suspended: false,
        firmware_version_index,
        firmware_version_string,
    });

    builder.handler(&mut *handler);

    // Extra interfaces from the board, such as DFU.
    builder_callback(&mut builder);

    // Vendor-specific function (class 0xFF) with our handler. Marking it
    // WINUSB-compatible makes Windows bind the built-in WinUSB driver, so
    // libusb/rusb work without a custom driver or INF file.
    let mut function = builder.function(0xFF, 0, 0);
    function.msos_feature(msos::CompatibleIdFeatureDescriptor::new("WINUSB", ""));
    function.msos_feature(msos::RegistryPropertyFeatureDescriptor::new(
        "DeviceInterfaceGUIDs",
        msos::PropertyData::RegMultiSz(&[guid]),
    ));
    let mut interface = function.interface();
    // A host reads the protocol generation from here before it sends a byte.
    let mut alt = interface.alt_setting(0xFF, 0, odyssey_protocol::USB_INTERFACE_PROTOCOL, None);
    let ep_out = alt.endpoint_bulk_out(Some(1u8.into()), bulk_endpoint());
    let control = alt.endpoint_bulk_in(Some(1u8.into()), bulk_endpoint());
    let data = alt.endpoint_bulk_in(Some(2u8.into()), bulk_endpoint());
    drop(function);

    let usb = builder.build();
    let config_handle = UsbConfigHandle { watch: &USB_ACTIVE };
    (usb, UsbTx { control, data }, ep_out, config_handle)
}

struct MyHandler {
    active: &'static UsbActiveWatch,
    configured: bool,
    suspended: bool,
    firmware_version_index: StringIndex,
    firmware_version_string: &'static str,
}

impl MyHandler {
    fn publish(&self) {
        let active = self.configured && !self.suspended;
        self.active.sender().send_if_modified(|state| {
            let changed = *state != Some(active);
            if changed && !active {
                GENERATION.fetch_add(1, Ordering::Relaxed);
            }
            *state = Some(active);
            changed
        });
    }
}

// embassy-usb reports `configured(false)` only for SET_CONFIGURATION 0. A bus
// reset and VBUS removal (unplug) arrive as `reset()` and `enabled(false)`, so
// those clear the state too.
impl embassy_usb::Handler for MyHandler {
    fn enabled(&mut self, enabled: bool) {
        if !enabled {
            info!("USB disabled");
            self.configured = false;
            self.suspended = false;
            self.publish();
        }
    }

    fn reset(&mut self) {
        info!("USB bus reset");
        self.configured = false;
        self.suspended = false;
        self.publish();
    }

    fn configured(&mut self, configured: bool) {
        info!("USB configured event: {}", configured);
        self.configured = configured;
        self.publish();
    }

    fn suspended(&mut self, suspended: bool) {
        info!("USB suspended: {}", suspended);
        self.suspended = suspended;
        self.publish();
    }

    fn get_string(&mut self, index: StringIndex, _lang_id: u16) -> Option<&str> {
        (index == self.firmware_version_index).then_some(self.firmware_version_string)
    }
}

/// Since: Odyssey Desktop 0.7.0.
pub async fn write_transfer(
    ep: &mut Endpoint<'_, In>,
    payload: &[u8],
    send_zlp: bool,
) -> Result<(), EndpointError> {
    Ok(ep.write_transfer(payload, send_zlp).await?)
}

fn bulk_endpoint() -> embassy_usb::EndpointOptions {
    let mut options = embassy_usb::EndpointOptions::new();
    options.max_packet_size = Some(BULK_MAX_PACKET_SIZE);
    options
}
