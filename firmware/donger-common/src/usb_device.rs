//! USB device setup for the nRF5340: a vendor-specific interface with bulk
//! endpoints, Microsoft OS 2.0 descriptors so Windows installs WinUSB without
//! an INF. `v1` transfers travel on the bulk endpoints only.

use embassy_nrf::Peri;
use embassy_nrf::interrupt::typelevel::Binding;
use embassy_nrf::peripherals::USBD;
use embassy_nrf::usb::vbus_detect::HardwareVbusDetect;
use embassy_nrf::usb::{Driver as NrfUsbDriver, Endpoint, In, Out};
use embassy_usb::msos::windows_version;
use embassy_usb::{Config as UsbConfig, EndpointOptions, UsbDevice, msos};
use odyssey_protocol::link;
use static_cell::{ConstStaticCell, StaticCell};

use crate::static_byte_buffer;
use crate::usb_connection::ConnectionHandler;
pub use crate::usb_connection::{UsbConfigHandle, is_active};

/// The two bulk IN endpoints of the vendor interface. The endpoint a transfer arrives on tells
/// the host which decoder applies: replies and events on `control`, reports on `data`.
#[expect(
    missing_debug_implementations,
    reason = "embassy endpoints have no Debug"
)]
pub struct UsbTx {
    pub control: Endpoint<'static, In>,
    pub data: Endpoint<'static, In>,
}

pub type UsbDriver = NrfUsbDriver<'static, HardwareVbusDetect>;
pub type StaticUsbDevice = UsbDevice<'static, UsbDriver>;

pub const VID: u16 = 0x1915;

#[embassy_executor::task]
pub async fn run_usb(mut dev: StaticUsbDevice) -> ! {
    dev.run().await
}

/// Builds the composite USB device and returns it with the vendor interface's
/// bulk IN and OUT endpoints and a handle that tracks whether a host is using it.
///
/// The device uses IADs and Microsoft OS 2.0 descriptors so Windows installs
/// WinUSB automatically. `builder_callback` runs before the vendor function is
/// added and can add more interfaces, such as DFU.
///
/// # Panics
///
/// Panics if called more than once: the descriptor buffers and handler are
/// statics.
pub fn usb_device<Irqs>(
    pid: u16,
    firmware_version: [u32; 3],
    firmware_version_string: &'static str,
    product_name: &'static str,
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
    let ficr = embassy_nrf::pac::FICR;
    let low = ficr.info().deviceid(0).read().to_le_bytes();
    let high = ficr.info().deviceid(1).read().to_le_bytes();
    let id_bytes = [low[0], low[1], low[2], low[3], high[0], high[1]];
    for (i, &b) in id_bytes.iter().enumerate() {
        const HEX: &[u8; 16] = b"0123456789abcdef";
        serial_buf[i * 2] = HEX[(b >> 4) as usize];
        serial_buf[i * 2 + 1] = HEX[(b & 0xf) as usize];
    }
    // SAFETY: serial_buf contains only ASCII hex digits.
    let serial = unsafe { core::str::from_utf8_unchecked(serial_buf) };

    let mut config = UsbConfig::new(VID, pid);
    config.manufacturer = Some("Odyssey Arm");
    config.product = Some(product_name);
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

    // For a composite device Windows needs the WINUSB features at both device
    // level and function level.
    builder.msos_descriptor(windows_version::WIN8_1, 0);
    builder.msos_feature(msos::CompatibleIdFeatureDescriptor::new("WINUSB", ""));
    builder.msos_feature(msos::RegistryPropertyFeatureDescriptor::new(
        "DeviceInterfaceGUIDs",
        msos::PropertyData::RegMultiSz(&[guid]),
    ));

    static HANDLER: StaticCell<ConnectionHandler> = StaticCell::new();
    let (handler, config_handle) =
        ConnectionHandler::new(firmware_version_index, firmware_version_string);
    builder.handler(HANDLER.init(handler));

    builder_callback(&mut builder);

    // The WINUSB compatible ID on this vendor function (class 0xFF) makes
    // Windows bind its built-in WinUSB driver, which libusb/rusb can use
    // without a custom driver or INF file.
    let mut function = builder.function(0xFF, 0, 0);
    function.msos_feature(msos::CompatibleIdFeatureDescriptor::new("WINUSB", ""));
    function.msos_feature(msos::RegistryPropertyFeatureDescriptor::new(
        "DeviceInterfaceGUIDs",
        msos::PropertyData::RegMultiSz(&[guid]),
    ));
    let mut interface = function.interface();
    // A host reads the protocol generation from here before it sends a byte.
    let mut alt = interface.alt_setting(0xFF, 0, odyssey_protocol::USB_INTERFACE_PROTOCOL, None);
    let ep_out = alt.endpoint_bulk_out(Some(link::BULK_OUT.into()), endpoint_options());
    let control = alt.endpoint_bulk_in(Some(link::BULK_CONTROL_IN.into()), endpoint_options());
    let data = alt.endpoint_bulk_in(Some(link::BULK_DATA_IN.into()), endpoint_options());
    drop(function);

    let usb = builder.build();
    (usb, UsbTx { control, data }, ep_out, config_handle)
}

/// Full-speed bulk endpoints keep the 64-byte packets the host tools expect.
fn endpoint_options() -> EndpointOptions {
    let mut options = EndpointOptions::new();
    options.max_packet_size = Some(64);
    options
}
