//! USB device setup for the dongle: descriptors, the vendor and DFU runtime interfaces, and EP0
//! vendor requests.
//!
//! Also tracks the USB configuration state, which the RX, TX and boot confirmation tasks wait on,
//! and the startup phase reported through a USB string descriptor.

use core::cell::Cell;
use core::sync::atomic::{AtomicU32, Ordering};

use better_boot::single_slot::DFU_REQUEST;
use better_dfu::ResetDeferred;
use better_dfu::application::{Control as DfuControl, DfuMarker, usb_dfu};
use better_dfu::consts::DfuAttributes;
use embassy_nrf::Peri;
use embassy_nrf::peripherals::USBD;
use embassy_nrf::usb::vbus_detect::HardwareVbusDetect;
use embassy_nrf::usb::{Driver as NrfUsbDriver, Endpoint, In, Out};
use embassy_sync::blocking_mutex::Mutex;
use embassy_sync::blocking_mutex::raw::{CriticalSectionRawMutex, ThreadModeRawMutex};
use embassy_sync::signal::Signal;
use embassy_sync::watch::{DynReceiver, Watch};
use embassy_time::Duration;
use embassy_usb::msos::windows_version;
use embassy_usb::types::StringIndex;
use embassy_usb::{Builder, Config as UsbConfig, EndpointOptions, msos};
use odyssey_protocol::usb_diagnostics::{STARTUP_INDEX, STARTUP_PREFIX, VERSION_INDEX};
use odyssey_protocol::v1::EP0_TRANSFER;
use odyssey_protocol::{USB_INTERFACE_PROTOCOL, link};
use static_cell::{ConstStaticCell, StaticCell};

use crate::Irqs;

pub(crate) type UsbDriver = NrfUsbDriver<'static, HardwareVbusDetect>;

pub(crate) const VID: u16 = 0x1915;
pub(crate) const PID: u16 = 0x5212;

static GENERATION: AtomicU32 = AtomicU32::new(0);

/// Counts the hosts the dongle has lost. Work for one host is dropped once the number changes.
pub(crate) fn generation() -> u32 {
    GENERATION.load(Ordering::Relaxed)
}

/// Ends the wait of the task that sends [`crate::HOST_RESPONSES`].
pub(crate) static TX_RESET: Signal<ThreadModeRawMutex, ()> = Signal::new();

/// Drops everything that belongs to the host that is gone.
fn connection_lost() {
    // Goes first, because work that is still under way checks it.
    GENERATION.fetch_add(1, Ordering::Relaxed);
    USB_CONFIG_WATCH.sender().send(false);
    TX_RESET.signal(());
    crate::HOST_RESPONSES.clear();
    crate::DEVICE_LIST_CHANGED.reset();
    crate::DEVICE_LIST_SUBSCRIBED.store(false, Ordering::Relaxed);
    crate::ble::accessories::usb_lost();
}

const DEVICE_INTERFACE_GUIDS: &[&str] = &["{B0714FF4-0D68-4222-A73A-7CE3B8B9A601}"];

const STARTUP_CAPACITY: usize = 64;
const _: () = assert!(2 + 2 * STARTUP_CAPACITY <= EP0_TRANSFER);
static STARTUP_PHASE: Mutex<CriticalSectionRawMutex, Cell<&'static str>> =
    Mutex::new(Cell::new("Initializing board"));

pub(crate) fn publish_startup(phase: &'static str) {
    STARTUP_PHASE.lock(|current| current.set(phase));
    defmt::info!("Startup: {}", phase);
}

macro_rules! static_byte_buffer {
    ($size:expr) => {{
        static BUFFER: ::static_cell::ConstStaticCell<[u8; $size]> =
            ::static_cell::ConstStaticCell::new([0; $size]);
        BUFFER.take()
    }};
}

/// First six FICR DEVICEID bytes, used in `Hello` and to derive the static-random BLE address.
pub(crate) fn device_serial() -> [u8; 6] {
    let ficr = embassy_nrf::pac::FICR;
    let low = ficr.deviceid(0).read().to_le_bytes();
    let high = ficr.deviceid(1).read().to_le_bytes();
    [low[0], low[1], low[2], low[3], high[0], high[1]]
}

/// Builds the USB device: the vendor interface and the DFU runtime interface.
///
/// Returns the builder, the bulk IN endpoint for host responses and relayed control packets, the
/// bulk IN endpoint for relayed data packets, and the bulk OUT endpoint.
pub(crate) fn usb_device(
    usbd: Peri<'static, USBD>,
) -> (
    Builder<'static, UsbDriver>,
    Endpoint<'static, In>,
    Endpoint<'static, In>,
    Endpoint<'static, Out>,
) {
    let vbus = HardwareVbusDetect::new(Irqs);
    let driver = UsbDriver::new(usbd, Irqs, vbus);

    // Serial number is the 64-bit FICR DEVICEID as 16 hex digits.
    static SERIAL_BUF: ConstStaticCell<[u8; 16]> = ConstStaticCell::new([0; 16]);
    let serial_buf = SERIAL_BUF.take();
    let ficr = embassy_nrf::pac::FICR;
    let low = ficr.deviceid(0).read().to_le_bytes();
    let high = ficr.deviceid(1).read().to_le_bytes();
    let id_bytes: [u8; 8] = [
        low[0], low[1], low[2], low[3], high[0], high[1], high[2], high[3],
    ];
    for (i, &b) in id_bytes.iter().enumerate() {
        const HEX: &[u8; 16] = b"0123456789ABCDEF";
        serial_buf[i * 2] = HEX[(b >> 4) as usize];
        serial_buf[i * 2 + 1] = HEX[(b & 0xf) as usize];
    }
    // SAFETY: serial_buf holds only ASCII hex digits, which are valid UTF-8.
    let serial = unsafe { core::str::from_utf8_unchecked(serial_buf) };

    let mut config = UsbConfig::new(VID, PID);
    config.manufacturer = Some("Odyssey Arm");
    config.product = Some("Dongle USB Mux");
    config.serial_number = Some(serial);
    config.max_power = 100;
    config.max_packet_size_0 = 64;
    config.composite_with_iads = true;
    config.device_class = 0xEF;
    config.device_sub_class = 0x02;
    config.device_protocol = 0x01;

    let config_descriptor = static_byte_buffer!(256);
    let bos_descriptor = static_byte_buffer!(256);
    // Two WinUSB functions (vendor and DFU runtime) need 338 bytes; overflow panics at boot.
    let msos_descriptor = static_byte_buffer!(512);
    let control_buf = static_byte_buffer!(EP0_TRANSFER);

    let mut builder = Builder::new(
        driver,
        config,
        config_descriptor,
        bos_descriptor,
        msos_descriptor,
        control_buf,
    );

    builder.msos_descriptor(windows_version::WIN8_1, 0);

    static HANDLER: StaticCell<MyHandler> = StaticCell::new();
    let version_index = builder.string();
    let startup_index = builder.string();
    assert_eq!(
        (u8::from(version_index), u8::from(startup_index)),
        (VERSION_INDEX, STARTUP_INDEX)
    );
    let handler = HANDLER.init(MyHandler {
        version_index,
        startup_index,
        startup_text: heapless::String::new(),
    });

    builder.handler(&mut *handler);

    // Vendor-specific class 0xFF. The MS OS descriptors bind it to WinUSB.
    let mut function = builder.function(0xFF, 0, 0);
    function.msos_feature(msos::CompatibleIdFeatureDescriptor::new("WINUSB", ""));
    function.msos_feature(msos::RegistryPropertyFeatureDescriptor::new(
        "DeviceInterfaceGUIDs",
        msos::PropertyData::RegMultiSz(DEVICE_INTERFACE_GUIDS),
    ));
    let mut interface = function.interface();
    let mut alt = interface.alt_setting(0xFF, 0, USB_INTERFACE_PROTOCOL, None);
    let ep_out = alt.endpoint_bulk_out(Some(link::BULK_OUT.into()), EndpointOptions::new());
    let ep_in = alt.endpoint_bulk_in(Some(link::BULK_CONTROL_IN.into()), EndpointOptions::new());
    let ep_data = alt.endpoint_bulk_in(Some(link::BULK_DATA_IN.into()), EndpointOptions::new());
    drop(function);
    static DFU_CONTROL: StaticCell<DfuControl<AppDfuMarker, ResetDeferred>> = StaticCell::new();
    let dfu_control = DFU_CONTROL.init(DfuControl::new(
        AppDfuMarker,
        DfuAttributes::WILL_DETACH,
        ResetDeferred,
    ));
    usb_dfu(
        &mut builder,
        dfu_control,
        Duration::from_millis(0),
        |func| {
            func.msos_feature(msos::CompatibleIdFeatureDescriptor::new("WINUSB", ""));
            func.msos_feature(msos::RegistryPropertyFeatureDescriptor::new(
                "DeviceInterfaceGUIDs",
                msos::PropertyData::RegMultiSz(DEVICE_INTERFACE_GUIDS),
            ));
        },
    );
    (builder, ep_in, ep_data, ep_out)
}

struct AppDfuMarker;

impl DfuMarker for AppDfuMarker {
    fn mark_dfu(&mut self) {
        embassy_nrf::pac::POWER
            .gpregret2()
            .write(|w| w.set_gpregret(DFU_REQUEST));
    }
}

struct MyHandler {
    version_index: StringIndex,
    startup_index: StringIndex,
    startup_text: heapless::String<STARTUP_CAPACITY>,
}

impl embassy_usb::Handler for MyHandler {
    fn get_string(&mut self, index: StringIndex, _lang_id: u16) -> Option<&str> {
        if index == self.version_index {
            return Some(odyssey_version::cargo_semver!());
        }
        if index != self.startup_index {
            return None;
        }
        self.startup_text.clear();
        self.startup_text.push_str(STARTUP_PREFIX).ok()?;
        let phase = STARTUP_PHASE.lock(Cell::get);
        self.startup_text.push_str(phase).ok()?;
        Some(self.startup_text.as_str())
    }

    fn enabled(&mut self, enabled: bool) {
        if !enabled {
            connection_lost();
        }
    }

    fn reset(&mut self) {
        defmt::warn!("USB bus reset");
        // The tasks re-arm and re-enumeration starts clean when the dongle is plugged in before
        // the PC boots or after a failed enumeration.
        connection_lost();
    }

    fn addressed(&mut self, addr: u8) {
        defmt::info!("USB addressed: {}", addr);
    }

    fn configured(&mut self, configured: bool) {
        defmt::info!("USB configured: {}", configured);
        if configured {
            USB_CONFIG_WATCH.sender().send(true);
        } else {
            connection_lost();
        }
    }

    fn suspended(&mut self, suspended: bool) {
        defmt::info!("USB suspended: {}", suspended);
    }

    fn control_out(
        &mut self,
        req: embassy_usb::control::Request,
        data: &[u8],
    ) -> Option<embassy_usb::control::OutResponse> {
        use embassy_usb::control::{OutResponse, Recipient, RequestType};

        if req.request_type == RequestType::Vendor
            && req.recipient == Recipient::Interface
            && req.request == link::EP0_SEND
            && req.index == 0
        {
            let Ok(bytes) = heapless::Vec::from_slice(data) else {
                return Some(OutResponse::Rejected);
            };
            let command = crate::control::Command {
                generation: generation(),
                bytes,
            };
            match crate::control::COMMANDS.try_send(command) {
                Ok(()) => Some(OutResponse::Accepted),
                Err(_) => {
                    defmt::error!("Control command queue full, command dropped");
                    Some(OutResponse::Rejected)
                }
            }
        } else {
            None
        }
    }

    fn control_in<'a>(
        &'a mut self,
        req: embassy_usb::control::Request,
        buf: &'a mut [u8],
    ) -> Option<embassy_usb::control::InResponse<'a>> {
        use embassy_usb::control::{InResponse, Recipient, RequestType};
        use odyssey_protocol::v1::frame::Writer;

        if req.request_type == RequestType::Vendor
            && req.recipient == Recipient::Interface
            && req.request == link::EP0_RECV
            && req.index == 0
        {
            let Some(response) = crate::control::try_recv_response() else {
                // A zero-length reply means the response is not ready yet.
                return Some(InResponse::Accepted(&[]));
            };
            let mut writer = Writer::new(buf, EP0_TRANSFER);
            if writer.push(&response).is_err() {
                defmt::error!("Control IN: response does not fit the EP0 transfer");
                return Some(InResponse::Rejected);
            }
            Some(InResponse::Accepted(writer.finish()))
        } else {
            None
        }
    }
}

// A Watch rather than a Signal because several tasks gate on it and Signal has
// a single consumer. One receiver each: USB RX, host TX, the two relay TX
// instances, and boot confirmation.
static USB_CONFIG_WATCH: Watch<ThreadModeRawMutex, bool, 5> = Watch::new();

pub(crate) fn configured_generation() -> Option<u32> {
    USB_CONFIG_WATCH
        .try_get()
        .filter(|&active| active)
        .map(|_| generation())
}

pub(crate) fn usb_config_receiver() -> DynReceiver<'static, bool> {
    USB_CONFIG_WATCH
        .dyn_receiver()
        .expect("usb config watch receivers exhausted")
}
