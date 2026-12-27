//! USB device for the legacy boards: a vendor interface with bulk endpoints, Microsoft OS 2.0
//! descriptors for WinUSB, and the USB connection state that other tasks wait on.

use donger_common::static_byte_buffer;
use donger_common::usb_connection::ConnectionHandler;
pub use donger_common::usb_connection::{UsbConfigHandle, generation, is_active};
use embassy_nrf::Peri;
use embassy_nrf::interrupt::typelevel::Binding;
use embassy_nrf::peripherals::USBD;
use embassy_nrf::usb::vbus_detect::HardwareVbusDetect;
use embassy_nrf::usb::{Driver as NrfUsbDriver, Endpoint, In, Out};
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::channel::{Channel, Receiver};
use embassy_usb::driver::{EndpointError, EndpointIn as _};
use embassy_usb::msos::windows_version;
use embassy_usb::{Config as UsbConfig, UsbDevice, msos};
use odyssey_protocol::link;
use odyssey_protocol::v1::UnitMsg;
use static_cell::{ConstStaticCell, StaticCell};

mod transfer;
use transfer::BULK_MAX_PACKET_SIZE;
pub use transfer::TransferReader;

pub type UsbDriver = NrfUsbDriver<'static, HardwareVbusDetect>;
pub type StaticUsbDevice = UsbDevice<'static, UsbDriver>;

pub const VID: u16 = 0x1915;

#[embassy_executor::task]
pub async fn run_usb(mut dev: StaticUsbDevice) -> ! {
    dev.run().await
}

/// Messages other tasks send on bulk IN, with the connection they are for.
static REPLIES: Channel<CriticalSectionRawMutex, (UnitMsg, u32), 4> = Channel::new();

/// Queues `msg` for bulk IN of USB connection `generation`. Drops it if the queue is full; the
/// bulk IN writer drops one for a connection that has ended.
pub fn try_send_reply(msg: UnitMsg, generation: u32) {
    let _ = REPLIES.try_send((msg, generation));
}

pub(crate) fn replies() -> Receiver<'static, CriticalSectionRawMutex, (UnitMsg, u32), 4> {
    REPLIES.receiver()
}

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
    // SAFETY: serial_buf contains only ASCII hex digits.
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

    static HANDLER: StaticCell<ConnectionHandler> = StaticCell::new();
    let (handler, config_handle) =
        ConnectionHandler::new(firmware_version_index, firmware_version_string);
    builder.handler(HANDLER.init(handler));

    // Extra interfaces from the board, such as DFU.
    builder_callback(&mut builder);

    // Vendor-specific function (class 0xFF) with the vendor handler. Marking it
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
    let ep_out = alt.endpoint_bulk_out(Some(link::BULK_OUT.into()), bulk_endpoint());
    let control = alt.endpoint_bulk_in(Some(link::BULK_CONTROL_IN.into()), bulk_endpoint());
    let data = alt.endpoint_bulk_in(Some(link::BULK_DATA_IN.into()), bulk_endpoint());
    drop(function);

    let usb = builder.build();
    (usb, UsbTx { control, data }, ep_out, config_handle)
}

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
