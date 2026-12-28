//! Object mode for the legacy boards: tracking with the two PAJ7025 sensors, IMU reports, and
//! request handling over USB bulk and BLE.
//!
//! A sensor or control error that ends tracking cancels the background loops. Entering PAJ7025
//! image mode cancels tracking and releases the register SPI for good. A stop or disconnect then
//! ends reception, and only a reboot or power cycle restores tracking.

use core::cell::{Cell, RefCell};
use core::convert::Infallible;
use core::sync::atomic::{AtomicBool, AtomicU8, Ordering};

use donger_common::links;
use donger_common::streams::{StreamSet, Streams};
use embassy_futures::join::join3;
use embassy_futures::select::{Either, Either3, select, select3};
use embassy_nrf::spim::Error;
use embassy_nrf::usb::{Endpoint, In, Out};
use embassy_sync::blocking_mutex::raw::NoopRawMutex;
use embassy_sync::mutex::Mutex as AsyncMutex;
use embassy_usb::driver::EndpointError;
use embedded_hal_bus::spi::DeviceError;
use nalgebra::Vector3;
use paj7025::Paj7025Error;
use report_queue::ReportQueue;

use crate::Paj;
use crate::control::Control;
use crate::fodtrigger::FodTrigger;
use crate::image_mode::{ImageHandoff, ImageStart};
use crate::odyssey_protocol::control::device::TransportMode;
use crate::odyssey_protocol::image::{
    ImageCommand, ImageStatus, ImageStatusCode, ImageStreamConfig,
};
use crate::odyssey_protocol::v1::frame::{WriteError, Writer, pack_queued};
use crate::odyssey_protocol::v1::rpc::{ERROR_KEY, tracker_requests};
use crate::odyssey_protocol::v1::{
    Error as ControlError, HostMsg, MAX_MESSAGE, MAX_RELAYED_TRANSFER, Request, Response,
    UNIT_USB_RX, UnitMsg,
};
use crate::odyssey_protocol::{self, BatteryReport, ImuBatcher, ReadRegisterResponse};
use crate::platform::{
    Imu, ImuInterrupt, L2capChannels, L2capReceiver, L2capSender, Link, Platform,
};
use crate::settings::{PajsSettings, Settings, paj_exposure_us, store_and_reset};
use crate::usb::{self, UsbConfigHandle, UsbTx};

type Channel<T, const N: usize> = embassy_sync::channel::Channel<NoopRawMutex, T, N>;
type Sender<'a, T, const N: usize> = embassy_sync::channel::Sender<'a, NoopRawMutex, T, N>;
type Receiver<'a, T, const N: usize> = embassy_sync::channel::Receiver<'a, NoopRawMutex, T, N>;
type Reports = ReportQueue<NoopRawMutex, 64>;

/// Everything object mode needs from the board.
#[expect(
    missing_debug_implementations,
    reason = "fields are embassy or driver types without Debug"
)]
pub struct ObjectModeContext<'a, 'd, P: Platform> {
    /// Near-field sensor.
    pub paj7025r2: &'a AsyncMutex<NoopRawMutex, Paj<'d>>,
    /// Wide-field sensor.
    pub paj7025r3: &'a AsyncMutex<NoopRawMutex, Paj<'d>>,
    /// Frame-of-detection trigger for both sensors; started when tracking runs.
    pub fod: FodTrigger<'d, P::Timer>,
    pub imu: P::Imu,
    pub imu_int: P::ImuInterrupt,
    pub usb_snd: UsbTx,
    pub usb_rcv: Endpoint<'static, Out>,
    pub usb_configured: UsbConfigHandle,
    pub settings: &'static mut Settings,
    pub l2cap_channels: P::L2capChannels,
    /// Transport that carries reports right now. Requests are accepted from every transport.
    pub data_mode: fn() -> TransportMode,
    /// Complete SemVer build identity.
    pub firmware_version_string: &'static str,
    /// Battery state of charge in percent (0 to 100), updated by `power_state_task`.
    pub battery_soc: &'static AtomicU8,
    /// Whether VBUS (USB power or charging) is present, updated by `power_state_task`.
    pub battery_charging: &'static AtomicBool,
}

/// Runs tracking until the host requests image mode. The chosen sensor is then switched to
/// image output, which releases its register SPI for good. The returned handoff lets the board
/// drop both sensors and build the image receiver on the same peripheral and pins.
///
/// # Errors
///
/// Returns the sensor error that ended tracking.
pub async fn object_mode<'a, P: Platform>(
    mut ctx: ObjectModeContext<'a, '_, P>,
) -> Result<ImageHandoff<P::L2capChannels>, Paj7025Error<DeviceError<Error, Infallible>>> {
    defmt::info!("Entering Object Mode on {}", P::NAME);
    let mut pkt_rcv = RequestReader::new(&mut ctx.usb_rcv);
    let reports = Reports::new();
    let reply_channel = Channel::<(UnitMsg, u32), 4>::new();
    let streams = Streams::without_spots();
    let streams_on = || {
        let session = ctx.l2cap_channels.session_generation();
        streams.on(report_link((ctx.data_mode)(), session))
    };
    let impact_settings = ImpactSettings::new(&ctx.settings.general);
    let near = ctx.paj7025r2;
    let wide = ctx.paj7025r3;
    let mut control = Control {
        pid: P::PRODUCT as u16,
        device_id: P::device_id(),
        firmware_version_string: ctx.firmware_version_string,
        capabilities: P::CAPABILITIES,
        settings: ctx.settings,
        netcore_version: P::netcore_version,
        bootloader_version: P::bootloader_version,
        set_ble_name: P::set_ble_name,
        data_mode: ctx.data_mode,
        forward: P::forward_control,
        set_pending_ship_flag: P::set_pending_ship_flag,
        ota: P::OTA,
    };

    let near_exposure_us = Cell::new(None);
    let a = usb_rcv_loop::<P>(
        near,
        wide,
        &streams,
        reply_channel.sender(),
        &mut pkt_rcv,
        ctx.usb_configured,
        &mut control,
        &ctx.l2cap_channels,
        &impact_settings,
        &near_exposure_us,
    );
    let b = usb_snd_loop(
        &mut ctx.usb_snd,
        &reports,
        reply_channel.receiver(),
        ctx.usb_configured,
        &ctx.l2cap_channels,
        ctx.data_mode,
    );
    let motion_clock = odyssey_protocol::MotionClock::default();
    let motion = RefCell::default();
    let c = imu_loop::<P>(
        &mut ctx.imu,
        &mut ctx.imu_int,
        &motion_clock,
        &motion,
        &reports,
        &streams_on,
        &impact_settings,
    );
    let d = obj_loop(
        near,
        wide,
        ctx.fod,
        &motion_clock,
        &near_exposure_us,
        &motion,
        &reports,
        &streams_on,
    );
    let e = battery_loop(&reports, &streams_on, ctx.battery_soc, ctx.battery_charging);
    // A sensor/control error must cancel the other loops, not wait forever for
    // the background reporting loops to finish.
    let start = match select3(a, d, join3(b, c, e)).await {
        Either3::First(result) => result?,
        Either3::Second(Err(error)) => return Err(error),
        Either3::Second(Ok(never)) => match never {},
        Either3::Third(_) => unreachable!("background reporting loops never return"),
    };
    // select3 has dropped tracking, register request handling and FOD before
    // the irreversible sensor transition. No sensor-register task survives it.
    let sensor = if start.config.camera == odyssey_protocol::Port::Nf {
        near
    } else {
        wide
    };
    let prepared = crate::image_mode::prepare(&mut *sensor.lock().await, start.config.camera)
        .await
        .is_ok();
    Ok(ImageHandoff {
        start,
        prepared,
        usb_snd: ctx.usb_snd,
        usb_rcv: ctx.usb_rcv,
        usb_configured: ctx.usb_configured,
        l2cap_channels: ctx.l2cap_channels,
        control,
    })
}

async fn usb_rcv_loop<'d, P: Platform>(
    paj7025r2: &AsyncMutex<NoopRawMutex, Paj<'d>>,
    paj7025r3: &AsyncMutex<NoopRawMutex, Paj<'d>>,
    streams: &Streams,
    usb_replies: Sender<'_, (UnitMsg, u32), 4>,
    pkt_rcv: &mut RequestReader<'_>,
    usb_configured: UsbConfigHandle,
    control: &mut Control,
    l2cap_channels: &P::L2capChannels,
    impact_settings: &ImpactSettings,
    near_exposure_us: &Cell<Option<u32>>,
) -> Result<ImageStart, Paj7025Error<DeviceError<Error, Infallible>>> {
    // A cancelled USB read loses the packets the driver already copied, so the reader runs for
    // the whole loop and hands requests over through `inbox`, with the connection they arrived in.
    let inbox = Channel::<(Result<HostMsg, u16>, u32), 1>::new();
    let usb_reader = async {
        loop {
            match pkt_rcv.wait_for_transfer().await {
                Ok(transfer) => {
                    let generation = usb::generation();
                    for request in tracker_requests(transfer) {
                        inbox.send((request, generation)).await;
                    }
                }
                Err(EndpointError::Disabled) => {
                    defmt::debug!("USB endpoint disabled; waiting for a host...");
                    usb_configured.wait_until_active().await;
                    defmt::debug!("USB host attached; resuming request handling");
                }
                Err(e) => {
                    defmt::error!("Failed to read USB transfer: {}", e);
                    embassy_time::Timer::after_millis(100).await;
                }
            }
        }
    };
    let handler = async {
        loop {
            // Requests are taken from every transport whichever one carries reports, so neither is
            // parked on a transport choice that has gone stale.
            let (link, request) = match select3(
                inbox.receive(),
                l2cap_channels.control_rx().receive(),
                l2cap_channels.data_rx().receive(),
            )
            .await
            {
                Either3::First((request, generation)) => (Link::Usb { generation }, request),
                Either3::Second(msg) | Either3::Third(msg) => (
                    Link::Ble {
                        session: l2cap_channels.session_generation(),
                    },
                    Ok(msg),
                ),
            };

            let mut reset_after_reply = false;
            // A status that follows the response, for commands whose outcome is an event.
            let mut event = None;
            // `None` when another task answers.
            let (id, key, result) = match request {
                Err(id) => (id, ERROR_KEY, Some(Err(ControlError::Unsupported))),
                Ok(HostMsg::Request { id, body }) => {
                    let key = body.key();
                    let result = match control.handle(id, body, link).await {
                        Ok(handled) => {
                            reset_after_reply = handled.reset;
                            handled.result
                        }
                        Err(sensor) => Some(match sensor {
                            Request::WriteRegister(register) => {
                                let paj = match register.port {
                                    odyssey_protocol::Port::Nf => paj7025r2,
                                    odyssey_protocol::Port::Wf => paj7025r3,
                                };
                                let mut paj = paj.lock().await;
                                paj.write_register(
                                    register.bank,
                                    register.address,
                                    &[register.data],
                                )
                                .await?;
                                paj.ll
                                    .control()
                                    .bank_0()
                                    .bank_0_sync_updated_flag()
                                    .write_async(|x| x.set_value(1))
                                    .await?;
                                paj.ll
                                    .control()
                                    .bank_1()
                                    .bank_1_sync_updated_flag()
                                    .write_async(|x| x.set_value(1))
                                    .await?;
                                // The register may have been the exposure.
                                near_exposure_us.set(None);
                                Ok(Response::Ok)
                            }
                            Request::ReadRegister(register) => {
                                defmt::debug!("[app] ReadRegister: acquiring paj lock");
                                let paj = match register.port {
                                    odyssey_protocol::Port::Nf => paj7025r2,
                                    odyssey_protocol::Port::Wf => paj7025r3,
                                };
                                let mut paj = paj.lock().await;
                                let mut data: [u8; 1] = [0];
                                paj.read_register(register.bank, register.address, &mut data)
                                    .await?;
                                Ok(Response::Register(ReadRegisterResponse {
                                    bank: register.bank,
                                    address: register.address,
                                    data: data[0],
                                }))
                            }
                            Request::StreamUpdate(update) => {
                                streams.update(link, update).map(|()| Response::Ok)
                            }
                            Request::ImageCommand(command) => {
                                let usb = matches!(link, Link::Usb { .. });
                                event = match command {
                                    ImageCommand::Renew { .. } => None,
                                    ImageCommand::Start { generation, config }
                                        if !ImageStreamConfig::FPS.contains(&config.fps) =>
                                    {
                                        Some(image_status(
                                            generation,
                                            ImageStatusCode::CaptureError,
                                        ))
                                    }
                                    ImageCommand::Start { generation, config }
                                        if usb && (control.data_mode)() == TransportMode::Usb =>
                                    {
                                        return Ok(ImageStart {
                                            request_id: id,
                                            request_key: key,
                                            generation,
                                            config,
                                        });
                                    }
                                    ImageCommand::Start { generation, .. } => {
                                        Some(image_status(generation, ImageStatusCode::UsbRequired))
                                    }
                                    ImageCommand::Stop { generation } => Some(image_status(
                                        generation,
                                        if usb {
                                            ImageStatusCode::Stopped
                                        } else {
                                            ImageStatusCode::UsbRequired
                                        },
                                    )),
                                };
                                Ok(Response::Ok)
                            }
                            Request::WriteConfig(value) => {
                                control.settings.general.set_general_config(&value);
                                impact_settings.set(&control.settings.general);
                                Ok(Response::Ok)
                            }
                            Request::FlashSettings => {
                                control.settings.pajs = PajsSettings::read_from_pajs(
                                    &mut *paj7025r2.lock().await,
                                    &mut *paj7025r3.lock().await,
                                )
                                .await?;
                                control.settings.write();
                                defmt::info!("[app] FlashSettings: settings written to flash");
                                Ok(Response::Ok)
                            }
                            _ => unreachable!("Control::handle answers every other request"),
                        }),
                    };
                    (id, key, result)
                }
            };

            // Sensor I/O can span a disconnect/reconnect. Never hand the new central a response
            // belonging to the old session.
            let stale = matches!(link, Link::Ble { session }
                if session != l2cap_channels.session_generation());
            if !stale {
                let responses = result
                    .map(|result| UnitMsg::Response { id, key, result })
                    .into_iter()
                    .chain(event);
                for msg in responses {
                    match link {
                        Link::Usb { generation } => usb_replies.send((msg, generation)).await,
                        Link::Ble { .. } => {
                            let queue = if msg.is_report() {
                                l2cap_channels.data_tx()
                            } else {
                                l2cap_channels.control_tx()
                            };
                            if reset_after_reply {
                                queue.send(msg).await;
                            } else if queue.try_send(msg).is_err() {
                                defmt::warn!("[app] Dropped BLE response - channel full");
                            }
                        }
                    }
                }
            }
            if reset_after_reply {
                store_and_reset::<P>(embassy_time::Duration::from_millis(100)).await;
            }
        }
    };
    match select(handler, usb_reader).await {
        Either::First(result) => result,
        Either::Second(()) => unreachable!("the USB reader never returns"),
    }
}

/// Sends reports over `data_mode()` and USB replies only to their original host. Each bulk IN
/// endpoint has its own writer, so a report that the host does not read cannot hold back a
/// reply. A USB write in progress is abandoned when USB goes away, so reports move to BLE
/// without waiting for a stalled transfer.
async fn usb_snd_loop<L: L2capChannels>(
    usb_snd: &mut UsbTx,
    reports: &Reports,
    usb_replies: Receiver<'_, (UnitMsg, u32), 4>,
    usb_configured: UsbConfigHandle,
    l2cap_channels: &L,
    data_mode: fn() -> TransportMode,
) -> ! {
    let control = async {
        let replies = usb::replies();
        loop {
            let (msg, generation) = match select(usb_replies.receive(), replies.receive()).await {
                Either::First(reply) | Either::Second(reply) => reply,
            };
            if generation == usb::generation() && usb::is_active() {
                write_usb(usb_configured, write_message(&mut usb_snd.control, &msg)).await;
            }
        }
    };
    let data = async {
        let mut buf = [0u8; MAX_RELAYED_TRANSFER];
        let mut held_report = None;
        loop {
            let msg = match held_report.take() {
                Some(report) => report,
                None => reports.receive().await,
            };
            let link = report_link(data_mode(), l2cap_channels.session_generation());
            // A report that was waiting when a host left may be of a format the next one doesn't
            // know.
            if !links::is_negotiated(link) {
                continue;
            }
            match link {
                Link::Usb { .. } => {
                    let queued = || reports.try_receive();
                    let (used, unsent) =
                        match pack_queued(msg, queued, &mut buf, MAX_RELAYED_TRANSFER) {
                            Ok(packed) => packed,
                            Err(error) => {
                                defmt::warn!(
                                    "USB report encoding failed: {}",
                                    defmt::Debug2Format(&error)
                                );
                                continue;
                            }
                        };
                    held_report = unsent;
                    write_usb(
                        usb_configured,
                        usb::write_transfer(&mut usb_snd.data, &buf[..used], true),
                    )
                    .await;
                }
                Link::Ble { .. } => {
                    let _ = l2cap_channels.data_tx().try_send(msg);
                }
            }
        }
    };
    match select(control, data).await {
        Either::First(never) | Either::Second(never) => never,
    }
}

/// The link that carries the reports now.
fn report_link(mode: TransportMode, ble_session: u32) -> Link {
    match mode {
        TransportMode::Usb => Link::Usb {
            generation: usb::generation(),
        },
        TransportMode::Ble => Link::Ble {
            session: ble_session,
        },
    }
}

async fn write_usb<E: core::fmt::Debug>(
    usb: UsbConfigHandle,
    write: impl Future<Output = Result<(), E>>,
) {
    match select(usb.wait_until_inactive(), write).await {
        Either::Second(Ok(())) => {}
        Either::Second(Err(error)) => {
            defmt::warn!(
                "[usb_snd_loop] USB write failed: {}",
                defmt::Debug2Format(&error)
            );
        }
        Either::First(()) => {
            defmt::debug!("[usb_snd_loop] USB went away mid-write, message dropped");
        }
    }
}

async fn battery_loop(
    reports: &Reports,
    streams_on: &impl Fn() -> StreamSet,
    battery_soc: &'static AtomicU8,
    battery_charging: &'static AtomicBool,
) -> ! {
    loop {
        embassy_time::Timer::after_secs(1).await;
        if streams_on().battery {
            let percent = battery_soc.load(Ordering::Relaxed);
            let charging = battery_charging.load(Ordering::Relaxed);
            reports.push(UnitMsg::BatteryReport(BatteryReport { percent, charging }));
        }
    }
}

async fn imu_loop<P: Platform>(
    imu: &mut P::Imu,
    imu_int: &mut P::ImuInterrupt,
    motion_clock: &odyssey_protocol::MotionClock,
    motion: &RefCell<ImuBatcher>,
    reports: &Reports,
    streams_on: &impl Fn() -> StreamSet,
    impact_settings: &ImpactSettings,
) {
    const G: f32 = 9.806_65;
    const DEG_TO_RAD: f32 = core::f32::consts::PI / 180.0;

    // Last impact time, for the suppression window.
    let mut last_impact_ts_micros: Option<u32> = None;

    loop {
        if !imu.has_pending_data() {
            imu_int.wait().await;
        }

        let imu_data = match imu.read_data().await {
            Ok(data) => data,
            Err(error) => {
                defmt::error!("Failed to read IMU data: {:?}", error);
                motion.replace(ImuBatcher::default());
                continue;
            }
        };

        let acc = imu_data.accel;
        let gyr = imu_data.gyro;
        let ts_micros = imu_data.timestamp_micros;
        let read_at = embassy_time::Instant::now().as_micros() as u32;
        motion_clock.sampled(ts_micros, read_at.wrapping_sub(imu.latency_us()));

        let acc_transformed = P::transform_accel(acc);
        let gyr_transformed = P::transform_gyro(gyr);

        let accel = Vector3::new(acc_transformed[0], acc_transformed[1], acc_transformed[2])
            .cast::<f32>()
            / P::ACC_LSB_PER_G
            * G;

        let gx = (gyr_transformed[0] as f32 / P::GYRO_LSB_PER_DPS) * DEG_TO_RAD;
        let gy = (gyr_transformed[1] as f32 / P::GYRO_LSB_PER_DPS) * DEG_TO_RAD;
        let gz = (gyr_transformed[2] as f32 / P::GYRO_LSB_PER_DPS) * DEG_TO_RAD;

        let gyro = Vector3::new(gx, gy, gz);
        let batch = motion.borrow_mut().push(ts_micros, accel, gyro);
        if let Some(batch) = batch
            && streams_on().imu
        {
            reports.push(UnitMsg::ImuBatch(batch));
        }

        // Impact threshold is in m/s^2.
        if streams_on().impact {
            let accel_magnitude_ms2 = accel.magnitude();

            let threshold_ms2 = impact_settings.threshold() as f32;
            if accel_magnitude_ms2 >= threshold_ms2 {
                let suppress_us = (impact_settings.suppress_ms() as u32) * 1000;
                let should_send = match last_impact_ts_micros {
                    Some(last_ts) => {
                        let elapsed = ts_micros.wrapping_sub(last_ts);
                        elapsed >= suppress_us
                    }
                    None => true,
                };

                if should_send {
                    last_impact_ts_micros = Some(ts_micros);
                    reports.push(UnitMsg::ImpactReport(odyssey_protocol::ImpactReport {
                        timestamp: ts_micros,
                    }));
                }
            }
        }
    }
}

async fn obj_loop<'d, T: embassy_nrf::timer::Instance>(
    r2: &AsyncMutex<NoopRawMutex, Paj<'d>>,
    r3: &AsyncMutex<NoopRawMutex, Paj<'d>>,
    mut trigger: FodTrigger<'_, T>,
    motion_clock: &odyssey_protocol::MotionClock,
    // Read from the sensor when it is `None`.
    near_exposure_us: &Cell<Option<u32>>,
    motion: &RefCell<ImuBatcher>,
    reports: &Reports,
    streams_on: &impl Fn() -> StreamSet,
) -> Result<Infallible, Paj7025Error<DeviceError<Error, Infallible>>> {
    // TODO: starting the trigger freezes everything when used with the raw USB driver.
    trigger.start();

    loop {
        if streams_on().markers {
            let exposure_us = if let Some(exposure_us) = near_exposure_us.get() {
                exposure_us
            } else {
                let exposure_us = paj_exposure_us(&mut *r2.lock().await).await?;
                near_exposure_us.set(Some(exposure_us));
                exposure_us
            };
            let exposed_at = trigger.wait_frame().await.as_micros() as u32;
            let taken_at = exposed_at.wrapping_add(exposure_us / 2);

            let mut objs = [[paj7025::types::ObjectFormat1::DEFAULT; 16]; 2];

            let mut bytes: [u8; 256] = [0; 256];
            r2.lock().await.read_register(5, 0, &mut bytes).await?;
            objs[0] = paj7025::parse_bank5(bytes);

            r3.lock().await.read_register(5, 0, &mut bytes).await?;
            objs[1] = paj7025::parse_bank5(bytes);

            let msg = UnitMsg::LegacyCombinedMarkersReport(
                odyssey_protocol::legacy::CombinedMarkersReport {
                    timestamp: motion_clock.at(taken_at).unwrap_or(taken_at),
                    nf_points: objs[0].map(|o| {
                        if o.cx().value() == 4095 && o.cy().value() == 4095 {
                            nalgebra::Point2::origin()
                        } else {
                            nalgebra::Point2::new(o.cx().value(), o.cy().value())
                        }
                    }),
                    wf_points: objs[1].map(|o| {
                        if o.cx().value() == 4095 && o.cy().value() == 4095 {
                            nalgebra::Point2::origin()
                        } else {
                            nalgebra::Point2::new(4095 - o.cx().value(), 4095 - o.cy().value())
                        }
                    }),
                },
            );
            // Nothing awaits between the two, so the report writer finds both and packs the frame
            // with the motion up to it.
            if streams_on().imu
                && let Some(batch) = motion.borrow_mut().take()
            {
                reports.push(UnitMsg::ImuBatch(batch));
            }
            reports.push(msg);
        } else {
            embassy_time::Timer::after_millis(50).await;
        }
    }
}

/// Reads the transfers the host sends on USB bulk OUT.
#[expect(
    missing_debug_implementations,
    reason = "fields are embassy or driver types without Debug"
)]
pub struct RequestReader<'a> {
    rcv: &'a mut Endpoint<'static, Out>,
    transfer: usb::TransferReader<UNIT_USB_RX>,
}

impl<'a> RequestReader<'a> {
    pub fn new(rcv: &'a mut Endpoint<'static, Out>) -> Self {
        Self {
            rcv,
            transfer: usb::TransferReader::new(),
        }
    }

    /// Waits for one complete transfer. One longer than the unit accepts fails with
    /// [`EndpointError::BufferOverflow`].
    ///
    /// # Errors
    ///
    /// Returns USB endpoint errors.
    pub async fn wait_for_transfer(&mut self) -> Result<&[u8], EndpointError> {
        defmt::debug!("Read transfer start");
        let data = self.transfer.read(self.rcv).await?;
        defmt::debug!("Read transfer done");
        Ok(data)
    }
}

/// Writes one message per transfer on USB bulk IN.
#[expect(
    missing_debug_implementations,
    reason = "fields are embassy or driver types without Debug"
)]
pub struct TransferWriter<'a> {
    pub(crate) snd: &'a mut UsbTx,
}

impl TransferWriter<'_> {
    /// # Errors
    ///
    /// Returns [`TransferError::Frame`] for a message that does not fit one transfer and
    /// [`TransferError::Usb`] for USB endpoint errors.
    pub async fn write_message(&mut self, msg: &UnitMsg) -> Result<(), TransferError> {
        let endpoint = if msg.is_report() {
            &mut self.snd.data
        } else {
            &mut self.snd.control
        };
        write_message(endpoint, msg).await
    }
}

async fn write_message(
    endpoint: &mut Endpoint<'static, In>,
    msg: &UnitMsg,
) -> Result<(), TransferError> {
    // The length prefix of a message up to MAX_MESSAGE takes at most two bytes.
    let mut buf = [0u8; MAX_MESSAGE + 2];
    let limit = buf.len();
    let mut writer = Writer::new(&mut buf, limit);
    writer.push(msg)?;
    let payload = writer.finish();
    defmt::debug!("[USB] write_message: payload_len={}", payload.len());
    usb::write_transfer(endpoint, payload, true).await?;
    Ok(())
}

#[derive(Debug)]
pub enum TransferError {
    Frame(WriteError),
    Usb(EndpointError),
}

impl From<WriteError> for TransferError {
    fn from(error: WriteError) -> Self {
        Self::Frame(error)
    }
}

impl From<EndpointError> for TransferError {
    fn from(error: EndpointError) -> Self {
        Self::Usb(error)
    }
}

fn image_status(generation: u32, status: ImageStatusCode) -> UnitMsg {
    UnitMsg::ImageStatus(ImageStatus { generation, status })
}

/// The general settings that `imu_loop` needs while the request loop may change them.
struct ImpactSettings {
    threshold: AtomicU8,
    suppress_ms: AtomicU8,
}

impl ImpactSettings {
    fn new(settings: &crate::settings::GeneralSettings) -> Self {
        Self {
            threshold: AtomicU8::new(settings.impact_threshold),
            suppress_ms: AtomicU8::new(settings.suppress_ms),
        }
    }

    fn threshold(&self) -> u8 {
        self.threshold.load(Ordering::Relaxed)
    }

    fn suppress_ms(&self) -> u8 {
        self.suppress_ms.load(Ordering::Relaxed)
    }

    fn set(&self, settings: &crate::settings::GeneralSettings) {
        self.threshold
            .store(settings.impact_threshold, Ordering::Relaxed);
        self.suppress_ms
            .store(settings.suppress_ms, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_streams_are_those_of_the_link_that_carries_the_reports() {
        use crate::odyssey_protocol::v1::{Stream, StreamAction, StreamUpdate};

        let streams = Streams::without_spots();
        let update = StreamUpdate {
            stream: Stream::Markers,
            action: StreamAction::Enable,
        };
        let ble = report_link(TransportMode::Ble, 7);
        streams.update(ble, update).unwrap();
        assert!(streams.on(ble).markers);
        // Reports go to USB now, whose host asked for nothing.
        let usb = report_link(TransportMode::Usb, 7);
        assert_eq!(streams.on(usb), StreamSet::default());
        // The cable is out again, and the Bluetooth host still gets what it asked for.
        assert!(streams.on(report_link(TransportMode::Ble, 7)).markers);
        // The next one doesn't.
        let next = report_link(TransportMode::Ble, 8);
        assert_eq!(streams.on(next), StreamSet::default());
    }
}
