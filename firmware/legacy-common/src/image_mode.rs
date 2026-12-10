//! PAJ7025 sensor-master capture. Register SPI is never reclaimed here.
use core::convert::Infallible;

use embassy_futures::select::{Either, Either3, select, select3};
use embassy_nrf::mode::Async;
use embassy_nrf::spim;
use embassy_nrf::spis::Spis;
use embassy_nrf::usb::{Endpoint, Out};
use embassy_sync::blocking_mutex::raw::NoopRawMutex;
use embassy_sync::channel::Channel;
use embassy_time::{Duration, Instant, Timer, with_timeout};
use embassy_usb::driver::EndpointError;
use embedded_hal_bus::spi::DeviceError;
use paj7025::Paj7025Error;

use crate::Paj;
use crate::control::{Control, requests};
use crate::object_mode::{RequestReader, TransferWriter};
use crate::odyssey_protocol::Port;
use crate::odyssey_protocol::image::{
    IMAGE_CHUNK_CAPACITY, ImageChunk, ImageCommand, ImageStatus, ImageStatusCode, ImageStreamConfig,
};
use crate::odyssey_protocol::v1::rpc::ERROR_KEY;
use crate::odyssey_protocol::v1::{Error, HostMsg, Request, Response, UnitMsg};
use crate::platform::{L2capChannels, L2capReceiver, L2capSender, Link, Platform};
use crate::usb::{self, UsbConfigHandle, UsbTx};

/// Since: Odyssey Desktop 0.7.0.
#[expect(
    missing_debug_implementations,
    reason = "fields are embassy or driver types without Debug"
)]
pub struct ImageStart {
    /// Id of the `Start` request, which is answered once image mode is entered.
    ///
    /// Since: Unreleased.
    pub request_id: u16,
    /// Request key echoed by image-mode acknowledgement.
    pub request_key: [u8; 8],
    /// Since: Odyssey Desktop 0.7.0.
    pub generation: u32,
    /// Since: Odyssey Desktop 0.7.0.
    pub config: ImageStreamConfig,
}

/// What object mode hands to the board when it leaves for image mode. It no longer refers to
/// the sensors, so the board can drop them and reuse their SPI peripheral and pins.
///
/// Since: Unreleased.
#[expect(
    missing_debug_implementations,
    reason = "fields are embassy or driver types without Debug"
)]
pub struct ImageHandoff<L> {
    /// Since: Unreleased.
    pub start: ImageStart,
    /// Whether the sensor reached image output. A failed transition still leaves register
    /// mode, so object mode cannot resume either way.
    ///
    /// Since: Unreleased.
    pub prepared: bool,
    /// Since: Unreleased.
    pub usb_snd: UsbTx,
    /// Since: Unreleased.
    pub usb_rcv: Endpoint<'static, Out>,
    /// Since: Unreleased.
    pub usb_configured: UsbConfigHandle,
    /// Since: Unreleased.
    pub l2cap_channels: L,
    /// Identity, settings and platform hooks, so image mode answers the requests that need no
    /// sensor.
    ///
    /// Since: Unreleased.
    pub control: Control,
}

/// Switches `sensor` to image output and releases its register SPI.
///
/// No flash write: tracking settings persist unchanged across recovery. This is the
/// established legacy image firmware setup, in native coordinates.
///
/// # Errors
///
/// Returns the SPI error of the first failed write. The transition is irreversible either way.
///
/// Since: Unreleased.
pub async fn prepare(
    sensor: &mut Paj<'_>,
    camera: Port,
) -> Result<(), Paj7025Error<DeviceError<spim::Error, Infallible>>> {
    sensor.init_image_settings(false).await?;
    sensor
        .ll
        .control()
        .bank_c()
        .b_global()
        .write_async(|r| r.set_value(0))
        .await?;
    sensor
        .ll
        .control()
        .bank_c()
        .b_ggh()
        .write_async(|r| r.set_value(0))
        .await?;
    sensor
        .ll
        .control()
        .bank_c()
        .cmd_frame_period()
        .write_async(|r| r.set_value(524288))
        .await?;
    sensor
        .set_image_exposure_ns(if camera == Port::Nf {
            1_600_000
        } else {
            4_000_000
        })
        .await?;
    sensor
        .ll
        .control()
        .bank_1()
        .bank_1_sync_updated_flag()
        .write_async(|r| r.set_value(1))
        .await?;
    sensor
        .ll
        .control()
        .bank_c()
        .cmd_thd()
        .write_async(|r| r.set_value(100))
        .await?;
    sensor
        .ll
        .control()
        .bank_0()
        .cmd_nthd()
        .write_async(|r| r.set_value(15))
        .await?;
    sensor
        .ll
        .control()
        .bank_c()
        .cmd_scale_resolution_x()
        .write_async(|r| r.set_value(4095))
        .await?;
    sensor
        .ll
        .control()
        .bank_c()
        .cmd_scale_resolution_y()
        .write_async(|r| r.set_value(4095))
        .await?;
    Timer::after_millis(100).await;
    sensor.release_for_image_mode().await
}

/// Streams frames from the sensor chosen in `handoff` until the host stops or disconnects.
/// `receiver` builds the image receiver for a camera; it runs only if the sensor reached image
/// output, after the board has dropped both register drivers.
///
/// Besides image commands it answers the requests that need no sensor; the ones that do get
/// `Busy`.
///
/// Since: Odyssey Desktop 0.7.0.
pub async fn run<'r, P: Platform>(
    handoff: ImageHandoff<P::L2capChannels>,
    receiver: impl FnOnce(Port) -> Spis<'r, Async>,
) -> ! {
    let ImageHandoff {
        start,
        prepared,
        mut usb_snd,
        mut usb_rcv,
        usb_configured: usb,
        l2cap_channels,
        mut control,
    } = handoff;
    let l2cap = &l2cap_channels;
    let mut writer = TransferWriter { snd: &mut usb_snd };
    let mut reader = RequestReader::new(&mut usb_rcv);
    // A cancelled USB read loses the packets the driver already copied, so one reader runs for
    // the rest of image mode and hands each request over through `inbox`.
    let inbox = Channel::<NoopRawMutex, Inbound, 1>::new();
    let usb_reader = async {
        loop {
            match reader.wait_for_transfer().await {
                Ok(transfer) => {
                    let generation = usb::generation();
                    for request in requests(transfer) {
                        inbox
                            .send(match request {
                                Ok(message) => Inbound::Request(message, Link::Usb { generation }),
                                Err(id) => Inbound::Undecodable(id),
                            })
                            .await;
                    }
                }
                Err(error) => {
                    inbox.send(Inbound::Usb).await;
                    if error == EndpointError::Disabled {
                        usb.wait_until_active().await;
                    }
                }
            }
        }
    };
    // Answers of the board's control task wait here for the one task that owns bulk IN.
    let reply_pump = async {
        let replies = usb::replies();
        loop {
            let (msg, generation) = replies.receive().await;
            if generation == usb::generation() {
                inbox.send(Inbound::Reply(msg)).await;
            }
        }
    };
    let handler = async {
        respond(
            &mut writer,
            start.request_id,
            start.request_key,
            Ok(Response::Ok),
            usb,
        )
        .await;
        if prepared {
            let mut spis = receiver(start.config.camera);
            status(&mut writer, start.generation, ImageStatusCode::Started, usb).await;
            // Static DMA storage outlives every cancellation. SPIS is dropped
            // (disabled) before recovery can accept further host requests.
            let raw = crate::utils::static_byte_buffer!(98 * 101);
            let mut frame_id = 0u32;
            let period = Duration::from_millis(1000 / u64::from(start.config.fps));
            'capture: loop {
                let frame_start = Instant::now();
                let len = {
                    let capture = with_timeout(Duration::from_secs(2), spis.read(raw));
                    let mut capture = core::pin::pin!(capture);
                    loop {
                        match select3(
                            next_inbound(&inbox, l2cap),
                            usb.wait_until_inactive(),
                            capture.as_mut(),
                        )
                        .await
                        {
                            Either3::First(inbound) => {
                                if serve::<P>(
                                    inbound,
                                    &mut writer,
                                    &mut control,
                                    l2cap,
                                    &start,
                                    usb,
                                    true,
                                )
                                .await
                                {
                                    break 'capture;
                                }
                            }
                            Either3::Second(()) => break 'capture,
                            Either3::Third(Ok(Ok(len))) => break len,
                            Either3::Third(_) => {
                                status(
                                    &mut writer,
                                    start.generation,
                                    ImageStatusCode::CaptureError,
                                    usb,
                                )
                                .await;
                                break 'capture;
                            }
                        }
                    }
                };
                // The recovered sensor receiver accounts for a four-bit start
                // alignment or one missing clock-byte. Never publish a short frame.
                if !align(raw, len) {
                    continue;
                }
                let timestamp_us = Instant::now().as_micros() as u32;
                for (index, pixels) in raw[..98 * 98].chunks(IMAGE_CHUNK_CAPACITY).enumerate() {
                    let mut data = [0; IMAGE_CHUNK_CAPACITY];
                    data[..pixels.len()].copy_from_slice(pixels);
                    let chunk = UnitMsg::ImageChunk(ImageChunk {
                        generation: start.generation,
                        frame_id,
                        timestamp_us,
                        objects_timestamp_us: 0,
                        camera: start.config.camera,
                        width: 98,
                        height: 98,
                        object_count: 0,
                        offset: (index * IMAGE_CHUNK_CAPACITY) as u32,
                        len: pixels.len() as u16,
                        data,
                    });
                    match select(
                        usb.wait_until_inactive(),
                        with_timeout(Duration::from_millis(500), writer.write_message(&chunk)),
                    )
                    .await
                    {
                        Either::Second(Ok(Ok(()))) => {}
                        _ => break 'capture,
                    }
                }
                frame_id = frame_id.wrapping_add(1);
                loop {
                    match select3(
                        next_inbound(&inbox, l2cap),
                        usb.wait_until_inactive(),
                        Timer::at(frame_start + period),
                    )
                    .await
                    {
                        Either3::First(inbound) => {
                            if serve::<P>(
                                inbound,
                                &mut writer,
                                &mut control,
                                l2cap,
                                &start,
                                usb,
                                true,
                            )
                            .await
                            {
                                break 'capture;
                            }
                        }
                        Either3::Second(()) => break 'capture,
                        Either3::Third(()) => break,
                    }
                }
            }
            drop(spis);
        } else {
            // A partial transition is just as irreversible as a completed one.
            status(
                &mut writer,
                start.generation,
                ImageStatusCode::CaptureError,
                usb,
            )
            .await;
        }
        // No return to object_mode and no register requests after image entry, even
        // if USB disconnects/reconnects or startup failed halfway through.
        loop {
            let inbound = next_inbound(&inbox, l2cap).await;
            let leave = serve::<P>(
                inbound,
                &mut writer,
                &mut control,
                l2cap,
                &start,
                usb,
                false,
            )
            .await;
            // A broken USB read or a stop has nothing left to end; do not spin on it.
            if leave {
                Timer::after_millis(20).await;
            }
        }
    };
    match select3(handler, usb_reader, reply_pump).await {
        Either3::First(never) | Either3::Second(never) | Either3::Third(never) => never,
    }
}

/// What image mode reads: a request from either link, or something for bulk IN.
enum Inbound {
    Request(HostMsg, Link),
    /// A USB request whose body does not decode, with its id.
    Undecodable(u16),
    /// An answer of the board's control task, for the current USB connection.
    Reply(UnitMsg),
    /// A USB read error. The caller leaves image mode or waits for a host.
    Usb,
}

async fn next_inbound<L: L2capChannels>(
    usb: &Channel<NoopRawMutex, Inbound, 1>,
    l2cap: &L,
) -> Inbound {
    match select3(
        usb.receive(),
        l2cap.control_rx().receive(),
        l2cap.data_rx().receive(),
    )
    .await
    {
        Either3::First(inbound) => inbound,
        Either3::Second(message) | Either3::Third(message) => Inbound::Request(
            message,
            Link::Ble {
                session: l2cap.session_generation(),
            },
        ),
    }
}

/// Handles one thing image mode read. `capturing` is whether a capture session is still running.
/// Returns whether the capture ends or USB failed.
async fn serve<P: Platform>(
    inbound: Inbound,
    writer: &mut TransferWriter<'_>,
    control: &mut Control,
    l2cap: &P::L2capChannels,
    active: &ImageStart,
    usb: UsbConfigHandle,
    capturing: bool,
) -> bool {
    let (HostMsg::Request { id, body }, link) = match inbound {
        Inbound::Request(message, link) => (message, link),
        Inbound::Undecodable(id) => {
            respond(
                writer,
                id,
                ERROR_KEY.to_bytes(),
                Err(Error::Unsupported),
                usb,
            )
            .await;
            return false;
        }
        Inbound::Reply(msg) => {
            send(writer, msg, usb).await;
            return false;
        }
        Inbound::Usb => return true,
    };
    let mut stop = false;
    let mut reset = false;
    let mut event = None;
    let key = body.key();
    let result = match body {
        Request::Ota(_) if !control.ota_ready(link) => Some(Err(Error::Unsupported)),
        // Image mode owns the OTA receiver's attention: the status reads busy and nothing
        // advances.
        Request::Ota(_) => Some(match (link, control.ota) {
            (Link::Ble { .. }, Some(ota)) => {
                match ota.request(&odyssey_protocol::ota::QUERY_FRAME).await {
                    Some(reply) => odyssey_protocol::ota::Status::decode(&reply.status)
                        .map(|mut status| {
                            status.error = odyssey_protocol::ota::Code::Busy;
                            Response::Ota(status.encode())
                        })
                        .map_err(|_code| Error::Failed),
                    None => Err(Error::Failed),
                }
            }
            _ => Err(Error::Unsupported),
        }),
        body => match control.handle(id, body, link).await {
            Ok(handled) => {
                reset = handled.reset;
                handled.result
            }
            Err(Request::ImageCommand(command)) => {
                let usb_link = matches!(link, Link::Usb { .. });
                let (generation, code) = match command {
                    ImageCommand::Renew { .. } => (active.generation, None),
                    ImageCommand::Stop { generation }
                        if generation == active.generation && usb_link =>
                    {
                        stop = capturing;
                        (generation, Some(ImageStatusCode::RebootRequired))
                    }
                    ImageCommand::Stop { generation } if generation != active.generation => {
                        (generation, Some(ImageStatusCode::Stopped))
                    }
                    ImageCommand::Start { generation, .. } if capturing => {
                        (generation, Some(ImageStatusCode::Busy))
                    }
                    ImageCommand::Start { generation, .. } | ImageCommand::Stop { generation } => {
                        (generation, Some(ImageStatusCode::RebootRequired))
                    }
                };
                event = code.map(|code| {
                    UnitMsg::ImageStatus(ImageStatus {
                        generation,
                        status: code,
                    })
                });
                Some(Ok(Response::Ok))
            }
            // The sensors are released, and the settings they would change are frozen.
            Err(_) => Some(Err(Error::Busy)),
        },
    };
    let messages = result
        .map(|result| UnitMsg::Response { id, key, result })
        .into_iter()
        .chain(event);
    for msg in messages {
        match link {
            Link::Usb { generation } => {
                if generation == usb::generation() {
                    send(writer, msg, usb).await;
                }
            }
            Link::Ble { session } => {
                if session == l2cap.session_generation() {
                    l2cap.control_tx().send(msg).await;
                }
            }
        }
    }
    if reset {
        Timer::after_millis(100).await;
        P::settings_wait_settled(Duration::from_millis(500)).await;
        cortex_m::peripheral::SCB::sys_reset();
    }
    stop
}

async fn respond(
    writer: &mut TransferWriter<'_>,
    id: u16,
    key: [u8; 8],
    result: Result<Response, Error>,
    usb: UsbConfigHandle,
) {
    send(writer, UnitMsg::Response { id, key, result }, usb).await;
}

async fn status(
    writer: &mut TransferWriter<'_>,
    generation: u32,
    code: ImageStatusCode,
    usb: UsbConfigHandle,
) {
    let msg = UnitMsg::ImageStatus(ImageStatus {
        generation,
        status: code,
    });
    send(writer, msg, usb).await;
}

async fn send(writer: &mut TransferWriter<'_>, msg: UnitMsg, usb: UsbConfigHandle) {
    // Neither an absent reader nor a suspended host may retain capture forever.
    let _ = select(
        usb.wait_until_inactive(),
        with_timeout(Duration::from_millis(500), writer.write_message(&msg)),
    )
    .await;
}

fn align(buffer: &mut [u8], len: usize) -> bool {
    if len == 9898 {
        buffer[0] <<= 4;
        for i in 1..buffer.len() {
            buffer[i - 1] |= buffer[i] >> 4;
            buffer[i] <<= 4;
        }
    } else if len == 9897 {
        for (i, byte) in [0x2d, 0x5a, 0xb4, 0x69, 0xd2, 0xa5, 0x4b]
            .iter()
            .enumerate()
        {
            if buffer[buffer.len() - 6] == *byte {
                let shift = i as u8 + 1;
                let mut previous = 0;
                for value in buffer.iter_mut() {
                    let original = *value;
                    *value = (*value >> shift) | (previous << (8 - shift));
                    previous = original;
                }
                break;
            }
        }
    } else {
        return false;
    }
    true
}
