//! Tracking and reversible USB image capture for the main firmware.
//! Reports use USB while configured, otherwise BLE. Image capture is USB-only and
//! retains Image mode for the session without acquiring object snapshots.
//!
//! When enabled, `obj_loop` runs the adaptive exposure loop: each object snapshot goes
//! to the hub as a marker report and to `odyssey_cv::exposure::ExposureController`, which
//! rewrites register 0x67 within a window around the user's setting. The hub answers with marker
//! hints (`MARKER_HINT`) naming the spots it matched to the marker pattern. The module docs of
//! `odyssey_cv::exposure` describe the whole loop.

use core::cell::RefCell;
use core::sync::atomic::{AtomicBool, AtomicU8, Ordering};

use donger_common::usb_device;
pub use donger_common::usb_device::UsbConfigHandle;
use donger_common::usb_device::UsbTx;
use embassy_futures::select::{Either, Either3, select, select3};
use embassy_nrf::usb::{Endpoint, In, Out};
use embassy_sync::blocking_mutex::raw::{NoopRawMutex, ThreadModeRawMutex};
use embassy_sync::mutex::Mutex as AsyncMutex;
use embassy_sync::signal::Signal;
use embassy_time::{Duration, Instant, Timer, with_timeout};
use embassy_usb::driver::{Endpoint as _, EndpointError, EndpointIn as _, EndpointOut as _};
use nalgebra::Vector3;
use odyssey_cv::exposure::{ExposureController, Limits, Setting, Spot};
use odyssey_protocol::control::device::TransportMode;
use odyssey_protocol::image::{
    IMAGE_CHUNK_CAPACITY, IMAGE_LEASE_TIMEOUT_MS, ImageChunk, ImageCommand, ImageStatus,
    ImageStatusCode, ImageStreamConfig,
};
use odyssey_protocol::marker_hint::MarkerHint;
use odyssey_protocol::v1::rpc::ERROR_KEY;
use odyssey_protocol::v1::{
    Error, HostMsg, Request, Response, Stream, StreamAction, StreamUpdate, UNIT_USB_RX, UnitMsg,
};
use odyssey_protocol::{
    BatteryReport, ImuBatcher, List, MotionClock, Port, ReadRegisterResponse, SpotFeature,
    SpotsReport,
};

use crate::ble::l2cap_bridge::{self, L2capChannels};
use crate::device_control::{self, Origin};
use crate::packing::PACKING_TARGET;
use crate::settings::PagSettings;

mod image_state;
use image_state::ImageOwnership;

type Channel<T, const N: usize> = embassy_sync::channel::Channel<ThreadModeRawMutex, T, N>;
type Sender<'a, T, const N: usize> = embassy_sync::channel::Sender<'a, ThreadModeRawMutex, T, N>;
type Receiver<'a, T, const N: usize> =
    embassy_sync::channel::Receiver<'a, ThreadModeRawMutex, T, N>;

/// USB requests read but not handled yet. USB is read in its own loop so a multi-packet bulk
/// OUT transfer is never cancelled half-way when a BLE request wins the race.
const USB_REQUEST_QUEUE: usize = 2;

/// Replies to USB requests waiting for the bulk IN endpoint. They bypass the report queue, so
/// a backlog of reports does not delay them.
const USB_REPLY_QUEUE: usize = 4;

/// Replies to USB requests, shared with device control so a request read from bulk OUT is
/// answered on bulk IN.
static USB_REPLIES: Channel<UsbReply, USB_REPLY_QUEUE> = Channel::new();

/// Queues a reply for the USB connection `generation`. Drops it if the queue is full; the
/// bulk IN writer drops one for an older connection.
pub(crate) fn try_send_usb_reply(msg: UnitMsg, generation: u32) {
    let _ = USB_REPLIES.try_send(UsbReply { msg, generation });
}

// Captured image size in pixels, one byte per pixel.
const IMAGE_WIDTH: u16 = 320;
const IMAGE_HEIGHT: u16 = 240;
const IMAGE_PIXELS: usize = IMAGE_WIDTH as usize * IMAGE_HEIGHT as usize;
const IMAGE_QUEUE: usize = 2;
// Registers saved before an image session and restored after it: the live settings, flashed
// or not, including ROI and sensor-size selection. The meaning of SENSOR_SIZE_SEL (0x12) is not
// documented in this repository, so it is restored verbatim instead of set to a guessed 320×240
// selector.
const IMAGE_SAVED_REGISTERS: [u8; 18] = [
    0x67, 0x68, 0x6D, 0x6E, 0x6F, 0x70, 0x71, 0x23, 0x24, 0x77, 0x78, 0x13, 0x12, 0x72, 0x73, 0x74,
    0x75, 0x76,
];

/// PAG exposure register (bank 0): bit 7 is LED_Always_ON, bits 6:0 are exposure in 100 µs.
const EXPOSURE_REGISTER: u8 = 0x67;
const EXPOSURE_LED_ALWAYS_ON: u8 = 0x80;
/// PAG analog gain register (bank 0).
const GAIN_REGISTER: u8 = 0x68;
/// PAG frame rate register (bank 0), in frames per second.
const FRAME_RATE_REGISTER: u8 = 0x13;
const LIGHT_THRESHOLD_REGISTER: u8 = 0x6d;
const AREA_MAX_HIGH_REGISTER: u8 = 0x71;

/// Latest register 0x67 and 0x68 values the user configured (stored settings, then host
/// writes). The adaptive controller drifts the live registers away from them, so FlashSettings
/// persists these values instead of reading the registers back.
static USER_EXPOSURE: AtomicU8 = AtomicU8::new(0);
static USER_GAIN: AtomicU8 = AtomicU8::new(0);
/// Latest frame rate the user configured. It caps the exposure the controller may climb to.
static USER_FRAME_RATE: AtomicU8 = AtomicU8::new(0);
static USER_DETECTION: [AtomicU8; 5] = [const { AtomicU8::new(0) }; 5];
static RESET_EXPOSURE: AtomicBool = AtomicBool::new(false);

/// Newest hub hint with the time it arrived. Hints are only useful fresh, so a newer one
/// replaces an unread older one. The tracking loop hands it to the exposure controller with the
/// next object snapshot.
static MARKER_HINT: Signal<ThreadModeRawMutex, (MarkerHint, u32)> = Signal::new();

/// A reply to a USB request, which keeps the connection that asked across queue backpressure.
struct UsbReply {
    msg: UnitMsg,
    generation: u32,
}

/// A request read from USB bulk OUT with the connection it arrived on.
struct UsbRequest {
    msg: HostMsg,
    generation: u32,
}

#[derive(Clone, Copy)]
struct UsbReplies<'a, const N: usize> {
    sender: Sender<'a, UsbReply, N>,
    generation: u32,
}

impl<const N: usize> UsbReplies<'_, N> {
    fn try_send(&self, msg: UnitMsg) -> Result<(), ()> {
        self.sender
            .try_send(UsbReply {
                msg,
                generation: self.generation,
            })
            .map_err(|_| ())
    }
}

struct ImageRequest {
    command: ImageCommand,
    usb_generation: u32,
}

impl ImageRequest {
    fn belongs_to(&self, usb_generation: u32) -> bool {
        ImageOwnership::request_is_current(self.usb_generation, usb_generation)
    }
}

struct ImageState {
    ownership: ImageOwnership,
    abort: Signal<NoopRawMutex, ()>,
    restore_complete: Signal<NoopRawMutex, ()>,
}

impl ImageState {
    fn new() -> Self {
        Self {
            ownership: ImageOwnership::new(),
            abort: Signal::new(),
            restore_complete: Signal::new(),
        }
    }
}

/// Enable flag of one report stream.
#[derive(Default)]
struct StreamInfo {
    enable: AtomicBool,
}

impl StreamInfo {
    fn enabled(&self) -> bool {
        self.enable.load(Ordering::Acquire)
    }

    fn set_enable(&self, enable: bool) {
        self.enable.store(enable, Ordering::Release);
    }
}

#[derive(Default)]
struct StreamInfos {
    imu: StreamInfo,
    impact: StreamInfo,
    marker: StreamInfo,
    spots: StreamInfo,
    battery: StreamInfo,
}

impl StreamInfos {
    fn new() -> Self {
        Self::default()
    }

    fn disable_all(&self) {
        self.imu.enable.store(false, Ordering::Relaxed);
        self.impact.enable.store(false, Ordering::Relaxed);
        self.marker.enable.store(false, Ordering::Relaxed);
        self.spots.enable.store(false, Ordering::Relaxed);
        self.battery.enable.store(false, Ordering::Relaxed);
    }

    fn update(&self, update: StreamUpdate) -> Result<(), Error> {
        defmt::info!("StreamUpdate: {:?}", update);
        let enable = match update.action {
            StreamAction::DisableAll => {
                self.disable_all();
                return Ok(());
            }
            StreamAction::Enable => true,
            StreamAction::Disable => false,
            StreamAction::Unknown(_) => return Err(Error::Unsupported),
        };
        let stream = match update.stream {
            Stream::Spots => &self.spots,
            Stream::Markers => &self.marker,
            Stream::Imu => &self.imu,
            Stream::Impact => &self.impact,
            Stream::Battery => &self.battery,
            Stream::Unknown(_) => return Err(Error::Unsupported),
        };
        stream.set_enable(enable);
        Ok(())
    }
}

/// PAG7665QN vision sensor as seen by object mode.
#[expect(
    async_fn_in_trait,
    reason = "Sensor and interrupt implementations borrow hardware across async operations"
)]
pub trait PagSensor {
    type Error: defmt::Format;

    async fn read_register(&mut self, bank: u8, address: u8) -> Result<u8, Self::Error>;

    async fn write_register(&mut self, bank: u8, address: u8, data: u8) -> Result<(), Self::Error>;

    /// Puts the sensor in object mode and reads the detected objects into `objs`.
    async fn get_objects(
        &mut self,
        objs: &mut [pag7665qn::types::Object; 16],
    ) -> Result<Option<u8>, Self::Error>;

    async fn switch_to_idle(&mut self) -> Result<(), Self::Error>;

    /// Enters Image with ROI temporarily disabled. `restore_object` reinstates the live ROI.
    async fn switch_to_image(&mut self) -> Result<(), Self::Error>;

    /// Polls one full-resolution native-orientation frame. Never waits for a future frame.
    async fn try_get_image(&mut self, image: &mut [u8; IMAGE_PIXELS]) -> Result<bool, Self::Error>;

    /// Releases a report-buffer lock and restores Object even after a failed transition.
    async fn restore_object(&mut self) -> Result<(), Self::Error>;
}

#[expect(
    async_fn_in_trait,
    reason = "Sensor and interrupt implementations borrow hardware across async operations"
)]
pub trait ImuSensor {
    type Error: defmt::Format;

    /// Reads one accel/gyro sample with its timestamp.
    async fn read_data(&mut self) -> Result<ImuData, Self::Error>;

    /// Whether another captured sample can be read without waiting for an IRQ.
    fn has_pending_data(&self) -> bool {
        false
    }

    /// How much later motion shows in the samples than their timestamps say, in microseconds.
    fn latency_us(&self) -> u32 {
        0
    }
}

#[expect(
    missing_debug_implementations,
    reason = "fields are embassy or driver types without Debug"
)]
pub struct ImuData {
    /// Board-frame acceleration in m/s².
    pub accel: [f32; 3],
    /// Board-frame angular velocity in rad/s.
    pub gyro: [f32; 3],
    pub timestamp_micros: u32,
}

#[expect(
    async_fn_in_trait,
    reason = "Sensor and interrupt implementations borrow hardware across async operations"
)]
pub trait ImuInterrupt {
    /// Waits for the IMU data-ready interrupt.
    async fn wait(&mut self);
}

#[expect(
    async_fn_in_trait,
    reason = "Sensor and interrupt implementations borrow hardware across async operations"
)]
pub trait PagInterrupt {
    /// Waits for the PAG data-ready interrupt.
    async fn wait(&mut self);
}

/// Reads the persisted PAG settings back from the sensor's bank 0 registers.
async fn read_pag_settings<P: PagSensor>(pag: &mut P) -> Result<PagSettings, P::Error> {
    let exposure = pag.read_register(0, 0x67).await?;
    let gain = pag.read_register(0, 0x68).await?;
    let light_threshold = pag.read_register(0, 0x6D).await?;
    let area_min_lo = pag.read_register(0, 0x6E).await?;
    let area_min_hi = pag.read_register(0, 0x6F).await?;
    let area_max_lo = pag.read_register(0, 0x70).await?;
    let area_max_hi = pag.read_register(0, 0x71).await?;
    let circle_r_min = pag.read_register(0, 0x23).await?;
    let circle_r_max = pag.read_register(0, 0x24).await?;
    let circle_k_min = pag.read_register(0, 0x77).await?;
    let circle_k_max = pag.read_register(0, 0x78).await?;
    let frame_rate = pag.read_register(0, 0x13).await?;

    Ok(PagSettings {
        exposure,
        gain,
        light_threshold,
        area_min: u16::from_le_bytes([area_min_lo, area_min_hi]),
        area_max: u16::from_le_bytes([area_max_lo, area_max_hi]),
        circle_r_min,
        circle_r_max,
        circle_k_min,
        circle_k_max,
        frame_rate,
        auto_exposure: None,
    })
}

/// Hardware handed to [`run`]. Settings are borrowed synchronously through `with_settings`.
#[expect(
    missing_debug_implementations,
    reason = "fields are embassy or driver types without Debug"
)]
pub struct ObjectModeContext<'a, P, I, PI, II>
where
    P: PagSensor,
    I: ImuSensor,
    PI: PagInterrupt,
    II: ImuInterrupt,
{
    pub pag: &'a AsyncMutex<NoopRawMutex, P>,
    pub pag_int: PI,
    pub imu: I,
    pub imu_int: II,
    /// USB bulk IN endpoints: responses and events on one, reports on the other.
    pub usb_snd: UsbTx,
    /// USB bulk OUT: commands from the host.
    pub usb_rcv: Endpoint<'static, Out>,
    pub usb_configured: UsbConfigHandle,
    pub ota: ota_channel::OtaHandle,
}

/// Runs object mode forever: the USB reader and the receive, IMU, marker, battery and send
/// loops run concurrently. Which streams are enabled is one set for the whole device, so a
/// stream enabled over either transport keeps flowing when reports move to the other.
pub async fn run<P, I, PI, II>(mut ctx: ObjectModeContext<'_, P, I, PI, II>)
where
    P: PagSensor,
    I: ImuSensor,
    PI: PagInterrupt,
    II: ImuInterrupt,
{
    defmt::info!("[object_mode] Starting object mode");
    device_control::register_usb_sink(try_send_usb_reply);

    // Message queues live in statics: built as locals they inflate main's poll frame enough
    // to overflow the startup stack once task spawns stack on top of it.
    static REPORTS: Channel<UnitMsg, 64> = Channel::new();
    static USB_REQUESTS: Channel<UsbRequest, USB_REQUEST_QUEUE> = Channel::new();
    static IMAGE_REQUESTS: Channel<ImageRequest, 2> = Channel::new();
    static IMAGE_DATA: Channel<UnitMsg, IMAGE_QUEUE> = Channel::new();
    let (usb_requests, usb_replies, image_requests, image_data) =
        (&USB_REQUESTS, &USB_REPLIES, &IMAGE_REQUESTS, &IMAGE_DATA);
    let image_state = ImageState::new();
    let stream_infos = StreamInfos::new();
    let (exposure, gain, frame_rate, threshold, area_min, area_max) =
        crate::settings::with_settings(|s| {
            let pag = &s.pag;
            (
                pag.exposure,
                pag.gain,
                pag.frame_rate,
                pag.light_threshold,
                pag.area_min,
                pag.area_max,
            )
        });
    USER_EXPOSURE.store(exposure, Ordering::Relaxed);
    USER_GAIN.store(gain, Ordering::Relaxed);
    USER_FRAME_RATE.store(frame_rate, Ordering::Relaxed);
    let [min_lo, min_hi] = area_min.to_le_bytes();
    let [max_lo, max_hi] = area_max.to_le_bytes();
    for (register, value) in USER_DETECTION
        .iter()
        .zip([threshold, min_lo, min_hi, max_lo, max_hi])
    {
        register.store(value, Ordering::Relaxed);
    }

    let l2cap = l2cap_bridge::channels();

    let usb_read_task = usb_read_loop(&mut ctx.usb_rcv, usb_requests.sender(), ctx.usb_configured);

    let recv_task = recv_loop(
        ctx.pag,
        &stream_infos,
        &l2cap,
        ctx.ota,
        usb_requests.receiver(),
        usb_replies.sender(),
        image_requests.sender(),
        &image_state,
        ctx.usb_configured,
    );

    let motion_clock = MotionClock::default();
    let motion = RefCell::default();
    let imu_task = imu_loop(
        &mut ctx.imu,
        &mut ctx.imu_int,
        &motion_clock,
        &motion,
        REPORTS.sender(),
        &stream_infos,
    );

    let obj_task = obj_loop(
        ctx.pag,
        &mut ctx.pag_int,
        &motion_clock,
        &motion,
        REPORTS.sender(),
        &stream_infos,
        image_requests.receiver(),
        usb_replies.sender(),
        image_data,
        &image_state,
        ctx.usb_configured,
    );

    let stream_task = stream_loop(
        REPORTS.receiver(),
        usb_replies.receiver(),
        image_data.receiver(),
        &image_state,
        &l2cap,
        &mut ctx.usb_snd,
        ctx.usb_configured,
    );

    let battery_task = battery_loop(REPORTS.sender(), &stream_infos);

    let mut usb_read_task = core::pin::pin!(usb_read_task);
    let mut recv_task = core::pin::pin!(recv_task);
    let mut imu_task = core::pin::pin!(imu_task);
    let mut obj_task = core::pin::pin!(obj_task);
    let mut stream_task = core::pin::pin!(stream_task);
    let mut battery_task = core::pin::pin!(async {
        battery_task.await;
    });
    // Trait-object polling keeps task state machines out of one poll function.
    let tasks: [core::pin::Pin<&mut (dyn Future<Output = ()> + '_)>; 6] = [
        usb_read_task.as_mut(),
        recv_task.as_mut(),
        imu_task.as_mut(),
        obj_task.as_mut(),
        stream_task.as_mut(),
        battery_task.as_mut(),
    ];
    embassy_futures::join::join_array(tasks).await;
}

/// Reads requests from USB bulk OUT into `requests` while a host has the endpoint enabled.
async fn usb_read_loop<const N: usize>(
    usb_rcv: &mut Endpoint<'static, Out>,
    requests: Sender<'_, UsbRequest, N>,
    usb_configured: UsbConfigHandle,
) {
    let mut usb_buf = [0u8; UNIT_USB_RX];
    loop {
        let generation = usb_configured.generation();
        let transfer = match select(
            usb_configured.wait_until_generation_changes(generation),
            usb_rcv.read_transfer(&mut usb_buf),
        )
        .await
        {
            Either::First(()) => continue,
            Either::Second(result) => result,
        };
        match transfer {
            Ok(n) => {
                if generation != usb_configured.generation() {
                    continue;
                }
                for request in device_control::requests(&usb_buf[..n]) {
                    match request {
                        Ok(msg) => requests.send(UsbRequest { msg, generation }).await,
                        Err(id) => try_send_usb_reply(
                            UnitMsg::Response {
                                id,
                                key: ERROR_KEY,
                                result: Err(Error::Unsupported),
                            },
                            generation,
                        ),
                    }
                }
            }
            Err(EndpointError::Disabled) => {
                defmt::debug!("[object_mode] USB endpoint disabled, waiting for a host");
                usb_rcv.wait_enabled().await;
            }
            Err(e) => {
                defmt::error!("[object_mode] USB read error: {:?}", e);
                Timer::after_millis(10).await;
            }
        }
    }
}

/// Queues `msg` for the transport a request arrived on. Returns `false` when the queue is full.
/// With `blocking`, a BLE message waits for room instead.
async fn reply<const R: usize>(
    msg: UnitMsg,
    request_transport: TransportMode,
    usb_generation: u32,
    ble_session: u32,
    blocking: bool,
    usb_replies: Sender<'_, UsbReply, R>,
    l2cap: &L2capChannels,
) -> bool {
    match atslite_transport::reply_transport(request_transport, usb_device::is_active()) {
        // stream_loop owns the USB IN endpoint. try_send keeps a USB host that stopped reading
        // from stalling the BLE requests behind it.
        Some(TransportMode::Usb) => usb_replies
            .try_send(UsbReply {
                msg,
                generation: usb_generation,
            })
            .is_ok(),
        Some(TransportMode::Ble) if ble_session == l2cap_bridge::session_generation() => {
            if blocking {
                l2cap.control_tx.send(msg).await;
                true
            } else {
                l2cap.try_send(msg).is_ok()
            }
        }
        Some(TransportMode::Ble) => {
            // The handler awaited sensor I/O across a disconnect. Its reply belongs to the old
            // session, even if another central has already reconnected.
            defmt::debug!("[object_mode] BLE session changed before reply, dropping it");
            true
        }
        None => {
            defmt::debug!("[object_mode] USB went away before the reply, dropping it");
            true
        }
    }
}

/// Handles requests from both transports as they arrive. Neither transport is ever switched
/// off here: a host may send over BLE while USB carries the reports, and is answered over BLE.
async fn recv_loop<P: PagSensor, const Q: usize, const R: usize>(
    pag: &AsyncMutex<NoopRawMutex, P>,
    stream_infos: &StreamInfos,
    l2cap: &L2capChannels,
    ota: ota_channel::OtaHandle,
    usb_requests: Receiver<'_, UsbRequest, Q>,
    usb_replies: Sender<'_, UsbReply, R>,
    image_requests: Sender<'_, ImageRequest, 2>,
    image_state: &ImageState,
    usb_configured: UsbConfigHandle,
) {
    loop {
        let (request_transport, msg, usb_generation) = match select3(
            usb_requests.receive(),
            l2cap.control_rx.receive(),
            l2cap.data_rx.receive(),
        )
        .await
        {
            Either3::First(request) => (TransportMode::Usb, request.msg, request.generation),
            Either3::Second(msg) | Either3::Third(msg) => (TransportMode::Ble, msg, 0),
        };
        if request_transport == TransportMode::Usb && usb_generation != usb_configured.generation()
        {
            continue;
        }
        let ble_session = match request_transport {
            TransportMode::Usb => 0,
            TransportMode::Ble => l2cap_bridge::session_generation(),
        };
        let HostMsg::Request { id, body } = msg;
        let key = body.key();
        let origin = match request_transport {
            TransportMode::Usb => Origin::UsbBulk {
                generation: usb_generation,
            },
            TransportMode::Ble => Origin::Ble {
                session: Some(ble_session),
            },
        };

        let mut reset_after_reply = false;
        // A status that follows the response, for commands whose outcome is an event.
        let mut event = None;
        // `None` when another task answers.
        let result: Option<Result<Response, Error>> = if !matches!(&body, Request::Hello(_))
            && !device_control::is_negotiated(origin)
            && !(matches!(&body, Request::Ota(_) | Request::NrfDfu(_))
                && device_control::ota_ready(origin))
        {
            Some(Err(Error::Unsupported))
        } else {
            match body {
                Request::SetAutoExposure(enabled) => {
                    let mut sensor = pag.lock().await;
                    if enabled == auto_exposure_enabled() {
                        Some(Ok(Response::Ok))
                    } else if !image_state.ownership.settings_writable() {
                        Some(Err(Error::Busy))
                    } else {
                        let result = if enabled {
                            Ok(())
                        } else {
                            write_setting(&mut *sensor, user_setting().start()).await
                        };
                        match result {
                            Ok(()) => {
                                crate::settings::with_settings(|s| {
                                    s.pag.auto_exposure = Some(enabled);
                                });
                                if !enabled {
                                    RESET_EXPOSURE.store(true, Ordering::Relaxed);
                                }
                                Some(Ok(Response::Ok))
                            }
                            Err(e) => {
                                defmt::error!(
                                    "[object_mode] Could not restore manual exposure: {:?}",
                                    e
                                );
                                Some(Err(Error::Failed))
                            }
                        }
                    }
                }
                Request::SetTrackingExposure(pair) => {
                    if pair.exposure == 0 || pair.exposure > 127 || pair.gain == 0 || pair.gain > 8
                    {
                        Some(Err(Error::InvalidArgument))
                    } else if !image_state.ownership.settings_writable() {
                        Some(Err(Error::Busy))
                    } else {
                        let mut sensor = pag.lock().await;
                        if !image_state.ownership.settings_writable() {
                            Some(Err(Error::Busy))
                        } else {
                            let latest = user_setting();
                            let setting = Setting {
                                exposure: pair.exposure,
                                gain: pair.gain,
                            };
                            let limits = latest.limits();
                            let accepted = ExposureController::new(setting, limits).setting();
                            if accepted != setting {
                                Some(Err(Error::InvalidArgument))
                            } else {
                                match write_setting(&mut *sensor, setting).await {
                                    Ok(()) => {
                                        let configured = (latest.exposure & EXPOSURE_LED_ALWAYS_ON)
                                            | pair.exposure;
                                        USER_EXPOSURE.store(configured, Ordering::Relaxed);
                                        USER_GAIN.store(pair.gain, Ordering::Relaxed);
                                        crate::settings::with_settings(|s| {
                                            s.pag.exposure = configured;
                                            s.pag.gain = pair.gain;
                                            s.pag.auto_exposure = Some(false);
                                        });
                                        RESET_EXPOSURE.store(true, Ordering::Relaxed);
                                        Some(Ok(Response::Ok))
                                    }
                                    Err(e) => {
                                        defmt::error!(
                                            "[object_mode] Tracking exposure write failed: {:?}",
                                            e
                                        );
                                        Some(Err(Error::Failed))
                                    }
                                }
                            }
                        }
                    }
                }

                Request::WriteRegister(_) if !image_state.ownership.settings_writable() => {
                    Some(Err(Error::Busy))
                }
                Request::WriteRegister(register) if register.port != Port::Nf => {
                    Some(Err(Error::InvalidArgument))
                }
                Request::WriteRegister(register) => {
                    let mut pag = pag.lock().await;
                    // The ownership state may have changed while this request waited on the
                    // sensor mutex. Never ACK a write that cleanup would subsequently overwrite.
                    if !image_state.ownership.settings_writable() {
                        Some(Err(Error::Busy))
                    } else {
                        match pag
                            .write_register(register.bank, register.address, register.data)
                            .await
                        {
                            Ok(()) => {
                                let user = match (register.bank, register.address) {
                                    (0, EXPOSURE_REGISTER) => Some(&USER_EXPOSURE),
                                    (0, GAIN_REGISTER) => Some(&USER_GAIN),
                                    (0, FRAME_RATE_REGISTER) => Some(&USER_FRAME_RATE),
                                    (
                                        0,
                                        address @ LIGHT_THRESHOLD_REGISTER..=AREA_MAX_HIGH_REGISTER,
                                    ) => Some(
                                        &USER_DETECTION
                                            [usize::from(address - LIGHT_THRESHOLD_REGISTER)],
                                    ),
                                    _ => None,
                                };
                                if let Some(user) = user {
                                    user.store(register.data, Ordering::Relaxed);
                                }
                                Some(Ok(Response::Ok))
                            }
                            Err(e) => {
                                defmt::error!("[object_mode] WriteRegister failed: {:?}", e);
                                Some(Err(Error::Failed))
                            }
                        }
                    }
                }

                Request::ReadRegister(register)
                    if register.port == Port::Wf && register.bank == 0xff =>
                {
                    let data = match register.address {
                        EXPOSURE_REGISTER => Some(USER_EXPOSURE.load(Ordering::Relaxed)),
                        GAIN_REGISTER => Some(USER_GAIN.load(Ordering::Relaxed)),
                        _ => None,
                    };
                    Some(match data {
                        Some(data) => Ok(Response::Register(ReadRegisterResponse {
                            bank: register.bank,
                            address: register.address,
                            data,
                        })),
                        None => Err(Error::InvalidArgument),
                    })
                }
                Request::ReadRegister(register) if register.port != Port::Nf => {
                    Some(Err(Error::InvalidArgument))
                }
                Request::ReadRegister(register) => {
                    let mut pag = pag.lock().await;
                    match pag.read_register(register.bank, register.address).await {
                        Ok(data) => Some(Ok(Response::Register(ReadRegisterResponse {
                            bank: register.bank,
                            address: register.address,
                            data,
                        }))),
                        Err(e) => {
                            defmt::error!("[object_mode] ReadRegister failed: {:?}", e);
                            Some(Err(Error::Failed))
                        }
                    }
                }

                Request::StreamUpdate(update) => {
                    Some(stream_infos.update(update).map(|()| Response::Ok))
                }

                Request::ImageCommand(command) => {
                    let generation = match command {
                        ImageCommand::Start { generation, .. }
                        | ImageCommand::Stop { generation }
                        | ImageCommand::Renew { generation } => generation,
                    };
                    let usb = request_transport == TransportMode::Usb;
                    event = match command {
                        ImageCommand::Renew { .. } => {
                            if usb {
                                let _ = image_requests.try_send(ImageRequest {
                                    command,
                                    usb_generation,
                                });
                            }
                            None
                        }
                        _ if !usb => Some(image_status(generation, ImageStatusCode::UsbRequired)),
                        ImageCommand::Start { config, .. } if config.camera != Port::Nf => {
                            Some(image_status(generation, ImageStatusCode::UnsupportedCamera))
                        }
                        ImageCommand::Start { config, .. } if !(1..=15).contains(&config.fps) => {
                            Some(image_status(generation, ImageStatusCode::CaptureError))
                        }
                        _ => image_requests
                            .try_send(ImageRequest {
                                command,
                                usb_generation,
                            })
                            .err()
                            // The sensor owner reports once it has actually changed or restored
                            // mode.
                            .map(|_| image_status(generation, ImageStatusCode::Busy)),
                    };
                    Some(Ok(Response::Ok))
                }

                Request::MarkerHint(hint) => {
                    match hint.validate() {
                        Ok(()) => MARKER_HINT.signal((hint, now_ms())),
                        Err(_) => defmt::warn!("[object_mode] Rejected invalid marker hint"),
                    }
                    Some(Ok(Response::Ok))
                }

                // OTA needs the image-state abort and the reset after the reply, so object mode
                // serves it.
                Request::Ota(step) => Some(ota.step(&step).await.map(|(status, reset)| {
                    reset_after_reply = reset;
                    if reset {
                        image_state.abort.signal(());
                    }
                    Response::Ota(status)
                })),
                Request::NrfDfu(step) if request_transport == TransportMode::Usb => ota
                    .nrf_dfu(&step)
                    .await
                    .map(|reply| reply.map(Response::NrfDfu))
                    .transpose(),
                Request::NrfDfu(_) => Some(Err(Error::Unsupported)),

                // FlashSettings needs the PAG registers, so object mode serves it; device control
                // serves every other request.
                Request::FlashSettings => {
                    defmt::info!("[object_mode] FlashSettings received");

                    // Snapshot the PAG registers (NF sensor only) so they persist too.
                    let pag_settings = {
                        let mut pag = pag.lock().await;
                        read_pag_settings(&mut *pag).await
                    };

                    crate::settings::with_settings(|settings| {
                        if let Ok(mut pag_settings) = pag_settings {
                            pag_settings.exposure = USER_EXPOSURE.load(Ordering::Relaxed);
                            pag_settings.gain = USER_GAIN.load(Ordering::Relaxed);
                            pag_settings.auto_exposure = settings.pag.auto_exposure;
                            settings.pag = pag_settings;
                            settings.pag_write();
                        } else {
                            defmt::error!(
                                "[object_mode] Failed to read PAG settings, saving general only"
                            );
                        }
                        settings.general_write();
                    });
                    defmt::info!("[object_mode] Settings queued for flash");
                    Some(Ok(Response::Ok))
                }

                request => {
                    device_control::try_send_forwarded(id, request, origin);
                    None
                }
            }
        };

        let responses = result
            .map(|result| UnitMsg::Response { id, key, result })
            .into_iter()
            .chain(event);
        let mut queued = true;
        for msg in responses {
            queued = reply(
                msg,
                request_transport,
                usb_generation,
                ble_session,
                reset_after_reply,
                usb_replies,
                l2cap,
            )
            .await;
            if !queued {
                defmt::warn!(
                    "[object_mode] Dropped {:?} reply - queue full",
                    request_transport
                );
                break;
            }
        }
        if reset_after_reply && queued {
            while !image_state.ownership.settings_writable() {
                image_state.restore_complete.wait().await;
            }
            Timer::after_millis(100).await;
            crate::settings::settings_wait_settled(Duration::from_millis(500)).await;
            cortex_m::peripheral::SCB::sys_reset();
        }
    }
}

/// Sends a battery report once a second while the battery stream is enabled.
async fn battery_loop<const N: usize>(
    pkt_snd: Sender<'_, UnitMsg, N>,
    stream_infos: &StreamInfos,
) -> ! {
    loop {
        Timer::after_secs(1).await;
        if stream_infos.battery.enabled() {
            let percent = crate::power_state::SOC_PERCENT.load(Ordering::Relaxed);
            let charging = crate::power_state::VBUS_PRESENT.load(Ordering::Relaxed);
            let msg = UnitMsg::BatteryReport(BatteryReport { percent, charging });
            if pkt_snd.try_send(msg).is_err() {
                defmt::warn!("[battery_loop] channel full, dropping packet");
            }
        }
    }
}

/// Owns the outgoing side. Reports go over USB while a USB host is using the device and to the
/// L2CAP queues otherwise. Replies to USB requests go over USB or nowhere. A USB write in
/// progress is abandoned the moment USB goes away, so reports move to BLE without waiting for
/// a stalled transfer. Each bulk IN endpoint has its own writer, so a report that the host
/// does not read cannot hold back a reply.
async fn stream_loop<const N: usize, const R: usize>(
    reports: Receiver<'_, UnitMsg, N>,
    usb_replies: Receiver<'_, UsbReply, R>,
    image_data: Receiver<'_, UnitMsg, IMAGE_QUEUE>,
    image_state: &ImageState,
    l2cap: &L2capChannels,
    usb_snd: &mut UsbTx,
    usb_configured: UsbConfigHandle,
) {
    defmt::info!("[stream_loop] Started");
    embassy_futures::join::join(
        control_loop(
            usb_replies,
            image_data,
            image_state,
            l2cap,
            &mut usb_snd.control,
            usb_configured,
        ),
        report_loop(
            reports,
            image_state,
            l2cap,
            &mut usb_snd.data,
            usb_configured,
        ),
    )
    .await;
}

/// Writes replies to USB requests and image chunks on the control endpoint.
async fn control_loop<const R: usize>(
    usb_replies: Receiver<'_, UsbReply, R>,
    image_data: Receiver<'_, UnitMsg, IMAGE_QUEUE>,
    image_state: &ImageState,
    l2cap: &L2capChannels,
    endpoint: &mut Endpoint<'static, In>,
    usb_configured: UsbConfigHandle,
) {
    let mut buf = [0u8; PACKING_TARGET];
    loop {
        let (pkt, generation, event) =
            match select(usb_replies.receive(), image_data.receive()).await {
                Either::First(reply) => {
                    if reply.generation != usb_configured.generation() {
                        continue;
                    }
                    (reply.msg, reply.generation, false)
                }
                Either::Second(pkt) => {
                    let UnitMsg::ImageChunk(chunk) = &pkt else {
                        continue;
                    };
                    if !image_state
                        .ownership
                        .accepts(chunk.generation, usb_configured.generation())
                    {
                        continue;
                    }
                    (pkt, image_state.ownership.usb_generation(), true)
                }
            };
        if atslite_transport::reply_transport(TransportMode::Usb, usb_device::is_active()).is_none()
        {
            defmt::debug!("[stream_loop] Dropped USB reply - USB went away");
            continue;
        }
        if event && !device_control::is_negotiated(Origin::UsbBulk { generation }) {
            continue;
        }
        write_usb(
            pkt,
            || None,
            &mut buf,
            endpoint,
            generation,
            l2cap,
            image_state,
            usb_configured,
        )
        .await;
    }
}

/// Writes reports on the data endpoint, or queues them for BLE while no USB host is active.
async fn report_loop<const N: usize>(
    reports: Receiver<'_, UnitMsg, N>,
    image_state: &ImageState,
    l2cap: &L2capChannels,
    endpoint: &mut Endpoint<'static, In>,
    usb_configured: UsbConfigHandle,
) {
    let mut buf = [0u8; PACKING_TARGET];
    let mut held_report = None;
    loop {
        let pkt = match held_report.take() {
            Some(pkt) => pkt,
            None => reports.receive().await,
        };
        let generation = usb_configured.generation();
        match atslite_transport::report_transport(usb_device::is_active()) {
            TransportMode::Usb => {
                if !device_control::is_negotiated(Origin::UsbBulk { generation }) {
                    continue;
                }
                held_report = write_usb(
                    pkt,
                    || reports.try_receive().ok(),
                    &mut buf,
                    endpoint,
                    generation,
                    l2cap,
                    image_state,
                    usb_configured,
                )
                .await;
            }
            TransportMode::Ble => {
                let origin = Origin::Ble {
                    session: Some(l2cap_bridge::session_generation()),
                };
                if !device_control::is_negotiated(origin) {
                    continue;
                }
                if l2cap.try_send(pkt).is_err() {
                    defmt::warn!("[stream_loop] Dropped packet - L2CAP queue full");
                }
            }
        }
    }
}

/// Packs `first` with what `queued` yields into one transfer and writes it on `endpoint`, giving
/// up when USB connection `generation` ends. Returns the queued message that did not fit.
#[expect(
    clippy::too_many_arguments,
    reason = "both endpoint writers pass their whole context"
)]
async fn write_usb(
    first: UnitMsg,
    queued: impl FnMut() -> Option<UnitMsg>,
    buf: &mut [u8; PACKING_TARGET],
    endpoint: &mut Endpoint<'static, In>,
    generation: u32,
    l2cap: &L2capChannels,
    image_state: &ImageState,
    usb_configured: UsbConfigHandle,
) -> Option<UnitMsg> {
    // Reports queued for BLE before USB came up would still go out over BLE next to
    // the newer ones on USB, so they are dropped. The data queue holds only reports;
    // replies to BLE requests are on the control queue and still go out.
    l2cap.data_tx.clear();
    let (used, unsent) = match crate::packing::pack_queued(first, queued, buf) {
        Ok(packed) => packed,
        Err(error) => {
            defmt::error!(
                "[stream_loop] USB serialization failed: {}",
                defmt::Debug2Format(&error)
            );
            return None;
        }
    };
    match select(
        usb_configured.wait_until_generation_changes(generation),
        endpoint.write_transfer(&buf[..used], true),
    )
    .await
    {
        Either::First(()) => {
            defmt::info!("[stream_loop] USB epoch changed mid-write, packet dropped");
        }
        Either::Second(Ok(())) => {}
        Either::Second(Err(e)) => {
            image_state.abort.signal(());
            defmt::error!("[stream_loop] USB write error: {:?}", e);
        }
    }
    unsent
}

/// Streams every IMU sample and raises impact reports when acceleration crosses the threshold.
async fn imu_loop<I: ImuSensor, II: ImuInterrupt, const N: usize>(
    imu: &mut I,
    imu_int: &mut II,
    motion_clock: &MotionClock,
    motion: &RefCell<ImuBatcher>,
    pkt_snd: Sender<'_, UnitMsg, N>,
    stream_infos: &StreamInfos,
) {
    let mut last_impact_ts_micros: Option<u32> = None;

    loop {
        if !imu.has_pending_data() {
            imu_int.wait().await;
        }

        let imu_data = match imu.read_data().await {
            Ok(data) => data,
            Err(e) => {
                defmt::error!("[object_mode] IMU read failed: {:?}", e);
                motion.replace(ImuBatcher::default());
                continue;
            }
        };

        let accel = Vector3::from(imu_data.accel);
        let gyro = Vector3::from(imu_data.gyro);
        let ts_micros = imu_data.timestamp_micros;
        // Frames get the timestamp of the samples that show the same moment.
        let read_at = Instant::now().as_micros() as u32;
        motion_clock.sampled(ts_micros, read_at.wrapping_sub(imu.latency_us()));

        let report_hz = crate::settings::with_settings(|s| s.general.imu_config.report_hz);
        let batch = motion.borrow_mut().push(ts_micros, accel, gyro, report_hz);
        if let Some(batch) = batch
            && stream_infos.imu.enabled()
            && pkt_snd.try_send(UnitMsg::ImuBatch(batch)).is_err()
        {
            defmt::warn!("[object_mode] IMU channel full, dropping packet");
        }

        // The threshold is in m/s². Impacts closer together than suppress_ms are dropped.
        if stream_infos.impact.enabled() {
            let accel_magnitude_ms2 = accel.magnitude();
            let (threshold, suppress_ms) = crate::settings::with_settings(|s| {
                (s.general.impact_threshold, s.general.suppress_ms)
            });
            let threshold_ms2 = threshold as f32;

            if accel_magnitude_ms2 >= threshold_ms2 {
                let suppress_us = u32::from(suppress_ms) * 1000;
                let should_send = match last_impact_ts_micros {
                    Some(last_ts) => ts_micros.wrapping_sub(last_ts) >= suppress_us,
                    None => true,
                };

                if should_send {
                    last_impact_ts_micros = Some(ts_micros);
                    let msg = UnitMsg::ImpactReport(odyssey_protocol::ImpactReport {
                        timestamp: ts_micros,
                    });
                    if pkt_snd.try_send(msg).is_err() {
                        defmt::warn!("[object_mode] Impact channel full, dropping packet");
                    }
                }
            }
        }
    }
}

/// Runs the PAG sensor: object tracking, and image sessions on request.
///
/// Image transitions, capture and cleanup never block USB receive or the IMU loop. No PAG mutex
/// guard is held across USB delivery. Outside image sessions, marker reports carry every
/// detected centroid.
async fn obj_loop<P: PagSensor, PI: PagInterrupt, const N: usize>(
    pag: &AsyncMutex<NoopRawMutex, P>,
    pag_int: &mut PI,
    motion_clock: &MotionClock,
    motion: &RefCell<ImuBatcher>,
    pkt_snd: Sender<'_, UnitMsg, N>,
    stream_infos: &StreamInfos,
    image_requests: Receiver<'_, ImageRequest, 2>,
    usb_replies: Sender<'_, UsbReply, USB_REPLY_QUEUE>,
    image_data: &Channel<UnitMsg, IMAGE_QUEUE>,
    image_state: &ImageState,
    usb_configured: UsbConfigHandle,
) {
    // A single static frame avoids both a 75 KiB task-stack temporary and heap allocation.
    static IMAGE: static_cell::ConstStaticCell<[u8; IMAGE_PIXELS]> =
        static_cell::ConstStaticCell::new([0; IMAGE_PIXELS]);
    let image = IMAGE.take();
    let mut objs = [pag7665qn::types::Object::DEFAULT; 16];
    let mut frame_id = 0u32;
    let mut restore_pending = false;
    let mut saved_image_settings = [0; IMAGE_SAVED_REGISTERS.len()];
    let mut user = user_setting();
    let mut exposure = ExposureController::new(user.start(), user.limits());
    let mut last_summary_ms = 0u32;

    loop {
        if restore_pending {
            restore_pending = restore_image_settings(pag, &saved_image_settings)
                .await
                .is_err();
            image_state.ownership.finish_restore(!restore_pending);
            if !restore_pending {
                image_state.restore_complete.signal(());
            }
        }
        let request = match select(image_requests.receive(), async {
            if (stream_infos.marker.enabled() || stream_infos.spots.enabled()) && !restore_pending {
                let _ = with_timeout(Duration::from_millis(50), pag_int.wait()).await;
            } else {
                Timer::after_millis(50).await;
            }
        })
        .await
        {
            Either::First(request) => Some(request),
            Either::Second(_) => None,
        };
        let ready_at = Instant::now().as_micros() as u32;
        if let Some(request) = request {
            if !request.belongs_to(usb_configured.generation()) || !usb_device::is_active() {
                continue;
            }
            let usb_replies = UsbReplies {
                sender: usb_replies,
                generation: request.usb_generation,
            };
            match request.command {
                ImageCommand::Renew { .. } => {}
                ImageCommand::Stop { generation } => {
                    let status = if restore_pending {
                        ImageStatusCode::CaptureError
                    } else {
                        ImageStatusCode::Stopped
                    };
                    let _ = usb_replies.try_send(image_status(generation, status));
                }
                ImageCommand::Start { generation, config } => {
                    if !usb_device::is_active() {
                        continue;
                    }
                    if restore_pending {
                        let _ = usb_replies
                            .try_send(image_status(generation, ImageStatusCode::CaptureError));
                        continue;
                    }
                    image_state.abort.reset();
                    image_data.clear();
                    image_state.restore_complete.reset();
                    image_state
                        .ownership
                        .begin(generation, request.usb_generation);
                    let snapshot = async {
                        let mut sensor = pag.lock().await;
                        for (index, register) in IMAGE_SAVED_REGISTERS.iter().enumerate() {
                            saved_image_settings[index] =
                                sensor.read_register(0, *register).await?;
                        }
                        Ok::<(), P::Error>(())
                    }
                    .await;
                    if let Err(e) = snapshot {
                        image_state.ownership.finish_capture();
                        image_state.ownership.finish_restore(true);
                        image_state.restore_complete.signal(());
                        defmt::error!("[image] Cannot snapshot live settings: {:?}", e);
                        let _ = usb_replies
                            .try_send(image_status(generation, ImageStatusCode::CaptureError));
                        continue;
                    }
                    let end = image_session(
                        pag,
                        image,
                        &mut frame_id,
                        generation,
                        request.usb_generation,
                        config,
                        image_requests,
                        usb_replies,
                        image_data,
                        image_state,
                        usb_configured,
                    )
                    .await;
                    image_state.ownership.finish_capture();
                    image_data.clear();
                    let restored = restore_image_settings(pag, &saved_image_settings).await;
                    restore_pending = restored.is_err();
                    image_state.ownership.finish_restore(!restore_pending);
                    if !restore_pending {
                        image_state.restore_complete.signal(());
                    }
                    if let Err(e) = &restored {
                        defmt::error!("[obj_loop] Failed to restore Object: {:?}", e);
                    }
                    match end {
                        ImageEnd::Stop { generation } => {
                            let status = if restored.is_ok() {
                                ImageStatusCode::Stopped
                            } else {
                                ImageStatusCode::CaptureError
                            };
                            let _ = usb_replies.try_send(image_status(generation, status));
                        }
                        ImageEnd::LeaseExpired => {
                            let status = if restored.is_ok() {
                                ImageStatusCode::LeaseExpired
                            } else {
                                ImageStatusCode::CaptureError
                            };
                            let _ = usb_replies.try_send(image_status(generation, status));
                        }
                        ImageEnd::CaptureError => {
                            let _ = usb_replies
                                .try_send(image_status(generation, ImageStatusCode::CaptureError));
                        }
                        ImageEnd::Disconnected => {}
                    }
                }
            }
            continue;
        }
        if (!stream_infos.marker.enabled() && !stream_infos.spots.enabled()) || restore_pending {
            continue;
        }
        let latest = user_setting();
        if RESET_EXPOSURE.swap(false, Ordering::Relaxed) {
            exposure = ExposureController::new(latest.start(), latest.limits());
            user = latest;
        } else if latest != user {
            if latest.start() != user.start() {
                let mut live = exposure.setting();
                let setting = latest.start();
                if latest.exposure != user.exposure {
                    live.exposure = setting.exposure;
                }
                if latest.gain != user.gain {
                    live.gain = setting.gain;
                }
                exposure = ExposureController::new(live, latest.limits());
            } else {
                exposure.set_limits(latest.limits());
            }
            user = latest;
        }
        // The guard must be gone before the exposure write locks the sensor again.
        let objects = pag.lock().await.get_objects(&mut objs).await;
        match objects {
            Ok(Some(count)) => {
                let mut spots = [NO_SPOT; 16];
                let count = usize::from(count).min(spots.len());
                // Entries past `count` still hold objects of earlier frames.
                let exposure_us = u32::from(exposure.setting().exposure) * 100;
                let taken_at = ready_at.wrapping_sub(OBJECT_READY_DELAY_US + exposure_us / 2);
                let timestamp = motion_clock.at(taken_at).unwrap_or(taken_at);
                send_markers(pkt_snd, stream_infos, motion, timestamp, &objs[..count]);
                for (spot, obj) in spots.iter_mut().zip(&objs[..count]) {
                    *spot = Spot {
                        x: obj.x(),
                        y: obj.y(),
                        area: obj.area().value(),
                        avg: obj.avg(),
                        is_circle: obj.is_circle(),
                    };
                }
                if stream_infos.spots.enabled() {
                    let setting = exposure.setting();
                    let features = spots[..count]
                        .iter()
                        .map(|spot| SpotFeature {
                            x: spot.x,
                            y: spot.y,
                            area: spot.area,
                            avg: spot.avg,
                            is_circle: spot.is_circle,
                        })
                        .collect();
                    let report = SpotsReport {
                        exposure: setting.exposure,
                        gain: setting.gain,
                        spots: List(features),
                    };
                    let _ = pkt_snd.try_send(UnitMsg::SpotsReport(report));
                }
                let hint = MARKER_HINT.try_take();
                let adaptive = auto_exposure_enabled();
                if adaptive && let Some((hint, at_ms)) = hint {
                    exposure.set_hint(hint.points(), at_ms, hint.brightness);
                }
                let now = now_ms();
                if now.wrapping_sub(last_summary_ms) >= SPOT_SUMMARY_MS {
                    last_summary_ms = now;
                    let seen = &spots[..count];
                    let setting = exposure.setting();
                    defmt::debug!(
                        "[obj_loop] {} spots, avg {}..{}, largest area {}, exposure {} gain {}",
                        count,
                        seen.iter().map(|s| s.avg).min().unwrap_or(0),
                        seen.iter().map(|s| s.avg).max().unwrap_or(0),
                        seen.iter().map(|s| s.area).max().unwrap_or(0),
                        setting.exposure,
                        setting.gain
                    );
                }
                if adaptive && let Some(new) = exposure.update(&spots[..count], now) {
                    let mut sensor = pag.lock().await;
                    if RESET_EXPOSURE.load(Ordering::Relaxed) {
                        continue;
                    }
                    match write_setting(&mut *sensor, new).await {
                        Ok(()) => defmt::info!(
                            "[obj_loop] Exposure now {} x 100 us, gain {} (user setting {}, {})",
                            new.exposure,
                            new.gain,
                            user.start().exposure,
                            user.gain
                        ),
                        Err(e) => defmt::error!("[obj_loop] Exposure write failed: {:?}", e),
                    }
                }
            }
            Ok(None) => {}
            Err(e) => defmt::error!("[obj_loop] get_objects failed: {:?}", e),
        }
    }
}

/// From the end of a frame's exposure to the interrupt that reports its objects, in microseconds.
///
/// TODO: Measure this on a Lite1. The datasheets only bound it, and this is the middle. It takes
/// at least 2.7 ms, because the sensor hands its 320x240 bytes to the PAG7665QN over 4 bits at
/// 56.5 MHz. It takes at most a frame interval, 5.6 ms at 180 fps, going by the PAG7665QN
/// firmware datasheet, figure 20.
const OBJECT_READY_DELAY_US: u32 = 4_100;

/// How often the tracking loop logs its spot summary; every frame would flood RTT at 180 fps.
const SPOT_SUMMARY_MS: u32 = 500;

const NO_SPOT: Spot = Spot {
    x: 0,
    y: 0,
    area: 0,
    avg: 0,
    is_circle: false,
};

fn now_ms() -> u32 {
    Instant::now().as_millis() as u32
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct UserExposure {
    exposure: u8,
    gain: u8,
    frame_rate: u8,
    detection: [u8; 5],
}

impl UserExposure {
    fn start(self) -> Setting {
        Setting {
            exposure: self.exposure & !EXPOSURE_LED_ALWAYS_ON,
            gain: self.gain,
        }
    }

    fn limits(self) -> Limits {
        let [threshold, min_lo, min_hi, max_lo, max_hi] = self.detection;
        Limits::new(
            self.start(),
            self.frame_rate,
            u16::from_le_bytes([min_lo, min_hi]),
            u16::from_le_bytes([max_lo, max_hi]),
            threshold,
        )
    }
}

fn user_setting() -> UserExposure {
    UserExposure {
        exposure: USER_EXPOSURE.load(Ordering::Relaxed),
        gain: USER_GAIN.load(Ordering::Relaxed),
        frame_rate: USER_FRAME_RATE.load(Ordering::Relaxed),
        detection: core::array::from_fn(|i| USER_DETECTION[i].load(Ordering::Relaxed)),
    }
}

fn auto_exposure_enabled() -> bool {
    crate::settings::with_settings(|s| s.pag.auto_exposure == Some(true))
}

/// Writes an exposure and gain setting to the PAG.
///
/// Registers only accept writes in Idle, so this costs the sensor a frame gap. The Object
/// restore runs even when a write fails.
async fn write_setting<P: PagSensor>(sensor: &mut P, setting: Setting) -> Result<(), P::Error> {
    let live = sensor.read_register(0, EXPOSURE_REGISTER).await?;
    let exposure = (live & EXPOSURE_LED_ALWAYS_ON) | setting.exposure;
    if live == exposure && sensor.read_register(0, GAIN_REGISTER).await? == setting.gain {
        return Ok(());
    }
    let write = async {
        sensor.switch_to_idle().await?;
        sensor
            .write_register(0, EXPOSURE_REGISTER, exposure)
            .await?;
        sensor.write_register(0, GAIN_REGISTER, setting.gain).await
    }
    .await;
    let object = sensor.restore_object().await;
    write?;
    object
}

/// Reapplies the exact pre-session registers in Idle and attempts Object restoration even if
/// cleanup or a settings write fails. A failed attempt remains pending in the sensor loop.
async fn restore_image_settings<P: PagSensor>(
    pag: &AsyncMutex<NoopRawMutex, P>,
    settings: &[u8; IMAGE_SAVED_REGISTERS.len()],
) -> Result<(), P::Error> {
    let mut sensor = pag.lock().await;
    let restore = async {
        sensor.restore_object().await?;
        sensor.switch_to_idle().await?;
        for (register, value) in IMAGE_SAVED_REGISTERS.iter().zip(settings) {
            sensor.write_register(0, *register, *value).await?;
        }
        Ok::<(), P::Error>(())
    }
    .await;
    let object = sensor.restore_object().await;
    restore?;
    object
}

/// Queues a frame's markers right after the motion up to them. The report writer cannot run in
/// between, because nothing here awaits, so it finds both and packs them into one transfer.
fn send_markers<const N: usize>(
    reports: Sender<'_, UnitMsg, N>,
    streams: &StreamInfos,
    motion: &RefCell<ImuBatcher>,
    timestamp: u32,
    objs: &[pag7665qn::types::Object],
) {
    if streams.marker.enabled() {
        if streams.imu.enabled()
            && let Some(batch) = motion.borrow_mut().take()
            && reports.try_send(UnitMsg::ImuBatch(batch)).is_err()
        {
            defmt::warn!("[object_mode] IMU channel full, dropping packet");
        }
        let mut points = [nalgebra::Point2::origin(); 16];
        for (point, obj) in points.iter_mut().zip(objs) {
            *point = nalgebra::Point2::new(obj.x(), obj.y());
        }
        let report = odyssey_protocol::MarkersReport { timestamp, points };
        let _ = reports.try_send(report.into());
    }
}

fn image_status(generation: u32, status: ImageStatusCode) -> UnitMsg {
    UnitMsg::ImageStatus(ImageStatus { generation, status })
}

enum ImageEnd {
    Stop { generation: u32 },
    Disconnected,
    LeaseExpired,
    CaptureError,
}

/// Waits without starving a stop, disconnect or lease expiry while an image packet is
/// backpressured.
async fn image_wait<F: Future>(
    future: F,
    generation: u32,
    usb_generation: u32,
    lease: &mut Instant,
    requests: Receiver<'_, ImageRequest, 2>,
    replies: UsbReplies<'_, USB_REPLY_QUEUE>,
    state: &ImageState,
    usb: UsbConfigHandle,
) -> Result<F::Output, ImageEnd> {
    let mut future = core::pin::pin!(future);
    loop {
        if usb.generation() != usb_generation || !usb_device::is_active() {
            return Err(ImageEnd::Disconnected);
        }
        // Check the epoch cancellation first. A brief deconfigure/reconfigure must win over
        // a new host's already queued command and over a ready packet-send future.
        // Cancellation and expiry are polled before requests, so a Renew queued after the
        // deadline cannot revive the session.
        match select3(
            select3(
                state.abort.wait(),
                usb.wait_until_generation_changes(usb_generation),
                Timer::at(*lease),
            ),
            requests.receive(),
            future.as_mut(),
        )
        .await
        {
            Either3::First(Either3::First(())) => return Err(ImageEnd::CaptureError),
            Either3::First(Either3::Second(())) => return Err(ImageEnd::Disconnected),
            Either3::First(Either3::Third(())) => return Err(ImageEnd::LeaseExpired),
            Either3::Second(request) => {
                if !request.belongs_to(usb_generation) {
                    continue;
                }
                match request.command {
                    ImageCommand::Renew {
                        generation: renewed,
                    } => {
                        if renewed == generation {
                            *lease = Instant::now() + Duration::from_millis(IMAGE_LEASE_TIMEOUT_MS);
                        }
                    }
                    ImageCommand::Stop {
                        generation: stopped,
                    } if stopped == generation => {
                        return Err(ImageEnd::Stop { generation });
                    }
                    ImageCommand::Stop {
                        generation: stopped,
                    } => {
                        let _ = replies.try_send(image_status(stopped, ImageStatusCode::Stopped));
                    }
                    ImageCommand::Start {
                        generation: started,
                        ..
                    } => {
                        let _ = replies.try_send(image_status(started, ImageStatusCode::Busy));
                    }
                }
            }
            Either3::Third(value) => return Ok(value),
        }
    }
}

async fn image_session<P: PagSensor>(
    pag: &AsyncMutex<NoopRawMutex, P>,
    image: &mut [u8; IMAGE_PIXELS],
    frame_id: &mut u32,
    generation: u32,
    usb_generation: u32,
    config: ImageStreamConfig,
    requests: Receiver<'_, ImageRequest, 2>,
    replies: UsbReplies<'_, USB_REPLY_QUEUE>,
    data: &Channel<UnitMsg, IMAGE_QUEUE>,
    state: &ImageState,
    usb: UsbConfigHandle,
) -> ImageEnd {
    let period = Duration::from_millis(1000 / u64::from(config.fps));
    let mut lease = Instant::now() + Duration::from_millis(IMAGE_LEASE_TIMEOUT_MS);
    if let Err(e) = pag.lock().await.switch_to_image().await {
        defmt::error!("[image] Image transition failed: {:?}", e);
        return ImageEnd::CaptureError;
    }
    if usb.generation() != usb_generation || !usb_device::is_active() {
        return ImageEnd::Disconnected;
    }
    if replies
        .try_send(image_status(generation, ImageStatusCode::Started))
        .is_err()
    {
        return ImageEnd::CaptureError;
    }
    loop {
        let frame_start = Instant::now();
        let capture_deadline = Instant::now() + Duration::from_secs(1);
        let timestamp_us = loop {
            match pag.lock().await.try_get_image(image).await {
                Ok(true) => break Instant::now().as_micros() as u32,
                Ok(false) if Instant::now() < capture_deadline => {}
                Ok(false) => return ImageEnd::CaptureError,
                Err(e) => {
                    defmt::error!("[image] Capture failed: {:?}", e);
                    return ImageEnd::CaptureError;
                }
            }
            if let Err(end) = image_wait(
                Timer::after_millis(5),
                generation,
                usb_generation,
                &mut lease,
                requests,
                replies,
                state,
                usb,
            )
            .await
            {
                return end;
            }
        };
        *frame_id = frame_id.wrapping_add(1);
        for (index, pixels) in image.chunks(IMAGE_CHUNK_CAPACITY).enumerate() {
            let mut chunk = ImageChunk {
                generation,
                frame_id: *frame_id,
                timestamp_us,
                objects_timestamp_us: 0,
                camera: config.camera,
                width: IMAGE_WIDTH,
                height: IMAGE_HEIGHT,
                object_count: 0,
                offset: (index * IMAGE_CHUNK_CAPACITY) as u32,
                len: pixels.len() as u16,
                data: [0; IMAGE_CHUNK_CAPACITY],
            };
            chunk.data[..pixels.len()].copy_from_slice(pixels);
            match image_wait(
                with_timeout(
                    Duration::from_millis(500),
                    data.send(UnitMsg::ImageChunk(chunk)),
                ),
                generation,
                usb_generation,
                &mut lease,
                requests,
                replies,
                state,
                usb,
            )
            .await
            {
                Ok(Ok(())) => {}
                Ok(Err(_)) => return ImageEnd::CaptureError,
                Err(end) => return end,
            }
        }
        if let Err(end) = image_wait(
            Timer::at(frame_start + period),
            generation,
            usb_generation,
            &mut lease,
            requests,
            replies,
            state,
            usb,
        )
        .await
        {
            return end;
        }
    }
}
