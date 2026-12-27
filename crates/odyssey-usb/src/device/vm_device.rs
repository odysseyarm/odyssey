//! The tracker client: [`VmDevice`] opens a unit over USB, Bluetooth, a dongle or a simulated
//! link, and dispatches what the unit sends to requests, report streams and image sessions.

use std::sync::{Arc, OnceLock};
use std::time::Duration;

use backon::Retryable as _;
use futures::{Stream, StreamExt as _, stream};
use nusb::DeviceInfo;
use odyssey_protocol::legacy::CombinedMarkersReport;
use odyssey_protocol::v1::{
    Hello, HostHello, HostMsg, Request, Response, StreamAction, StreamUpdate, TransportMode,
    UnitMsg, WireKey,
};
use odyssey_protocol::{BatteryReport, ImpactReport, ImuReport, MarkersReport, SpotsReport};
use parking_lot::Mutex;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use tracing::{debug, trace, warn};

use super::control_transfer::{QUICK_REQUEST_TIMEOUT, REQUEST_TIMEOUT};
use super::hex_address::HexAddress;
use super::mux_device::MuxDevice;
use super::pairing::Pairing;
use super::retry::{STREAM_CONTROL_ATTEMPT_TIMEOUT, STREAM_CONTROL_ATTEMPTS, resend_schedule};
use super::session::{InterfaceGeneration, SchemaMismatch, Session, interface_generation, judge};
use super::transport::{Incoming, LinkKind, TransferTx, Transport, messages};
use super::usb_bulk_io::find_vendor_interface;
use crate::{Error, Result};

mod image_session;
mod operations;
mod registers;
mod streams;
#[cfg(test)]
mod test_peer;

pub use streams::{MarkerReport, MotionReport, Report, StreamKind};
#[cfg(test)]
mod tests;

/// How often `Hello` is sent over a radio before its silence counts as firmware without it.
const RADIO_HELLO_ATTEMPTS: usize = 3;

/// How long a unit may take to answer `request`.
fn request_timeout(request: &Request) -> Duration {
    match request {
        Request::Hello(_)
        | Request::ReadProp(_)
        | Request::ReadConfig(_)
        | Request::WriteConfig(_)
        | Request::ListBonds
        | Request::CancelPairing
        | Request::GetTransportMode
        | Request::SetTransportMode(_)
        | Request::Reboot
        | Request::PowerOff => QUICK_REQUEST_TIMEOUT,
        Request::SupportedEndpoints
        | Request::StreamUpdate(_)
        | Request::ReadRegister(_)
        | Request::WriteRegister(_)
        | Request::MarkerHint(_)
        | Request::Vendor(_)
        | Request::ImageCommand(_)
        | Request::GetAutoExposure
        | Request::SetAutoExposure(_)
        | Request::SetTrackingExposure(_)
        // Over USB, the unit may take 2 s to get its radio ready before it answers.
        | Request::StartPairing(_)
        // The rest write flash.
        | Request::FlashSettings
        | Request::SetName(_)
        | Request::AddBond(_)
        | Request::RemoveBond(_)
        | Request::ClearBonds
        | Request::Ota(_)
        | Request::NrfDfu(_) => REQUEST_TIMEOUT,
    }
}

/// Whether a USB connection insists on the device being in USB data mode.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum UsbModeRequirement {
    /// The device must report USB transport. Anything else is an error.
    Required,
    /// Connect whatever the transport mode, e.g. to pair while in BLE mode.
    NotRequired,
}

/// What the client tasks and every clone of a [`VmDevice`] share.
#[derive(Debug)]
pub(super) struct Core {
    pub(super) requests: Arc<super::request_table::RequestTable<Response>>,
    pub(super) tx: TransferTx,
    pub(super) hello: OnceLock<Hello>,
    report_support: OnceLock<[bool; 7]>,
    endpoints: OnceLock<Option<Vec<WireKey>>>,
    relay_only: bool,
    streams: streams::Streams,
    /// Where the dispatcher sends image messages while a capture session runs.
    pub(super) images: Mutex<Option<mpsc::Sender<UnitMsg>>>,
    pub(super) pairing: Pairing,
    link: CancellationToken,
}

impl Core {
    /// The sender, limited to what the peer announced it accepts.
    fn sender(&self) -> TransferTx {
        match self.hello.get() {
            Some(hello) => self.tx.with_limit(usize::from(hello.max_message)),
            None => self.tx.clone(),
        }
    }

    /// Sends `body` and waits for its response, `timeout` for both together.
    pub(super) async fn request_within(
        &self,
        body: Request,
        timeout: Duration,
    ) -> Result<Response> {
        self.check_request(&body)?;
        self.requests
            .exchange(body.key(), timeout, async |id| {
                self.sender().send(&HostMsg::Request { id, body }).await
            })
            .await
    }

    pub(super) async fn request(&self, body: Request) -> Result<Response> {
        let timeout = request_timeout(&body);
        self.request_within(body, timeout).await
    }

    pub(super) async fn request_ok_within(&self, body: Request, timeout: Duration) -> Result<()> {
        match self.request_within(body, timeout).await? {
            Response::Ok => Ok(()),
            other => Err(Error::unexpected(&other)),
        }
    }

    pub(super) async fn request_ok(&self, body: Request) -> Result<()> {
        let timeout = request_timeout(&body);
        self.request_ok_within(body, timeout).await
    }

    /// Sends a request whose answer nobody awaits.
    pub(super) async fn send_detached(&self, body: Request) -> Result<()> {
        self.check_request(&body)?;
        let id = self.requests.detached_id();
        tokio::time::timeout(
            REQUEST_TIMEOUT,
            self.sender().send(&HostMsg::Request { id, body }),
        )
        .await
        .map_err(|_elapsed| Error::Timeout(REQUEST_TIMEOUT))?
    }

    fn check_request(&self, request: &Request) -> Result<()> {
        if self.hello.get().is_some_and(|hello| {
            (self.relay_only || !hello.protocol_compatibility().is_eq())
                && !matches!(request, Request::Ota(_) | Request::NrfDfu(_))
        }) {
            return Err(Error::UpdateRequired);
        }
        Ok(())
    }

    /// Asks the unit to stop every stream, re-sending until it acknowledges.
    pub(super) async fn disable_all_streams(&self) -> Result<()> {
        (async || {
            tokio::time::timeout(
                STREAM_CONTROL_ATTEMPT_TIMEOUT,
                self.request_ok(Request::StreamUpdate(StreamUpdate {
                    stream: odyssey_protocol::v1::Stream::Markers,
                    action: StreamAction::DisableAll,
                })),
            )
            .await
        })
        .retry(resend_schedule(STREAM_CONTROL_ATTEMPTS))
        .await
        .map_err(|_elapsed| Error::NoResponse {
            attempts: STREAM_CONTROL_ATTEMPTS,
            per_attempt: STREAM_CONTROL_ATTEMPT_TIMEOUT,
        })?
    }
}

fn report_support(hello: &Hello) -> [bool; 7] {
    std::array::from_fn(|tag| hello.supports_report(tag as u8))
}

/// A unit's client: requests, report streams and image sessions over one link.
///
/// Clones share the link, which closes when the last clone drops.
#[derive(Clone, Debug)]
pub struct VmDevice {
    core: Arc<Core>,
    // Arc drops the guards exactly once even when clones drop concurrently.
    keepalive: Arc<(tokio_util::sync::DropGuard, tokio_util::sync::DropGuard)>,
    image_requests: mpsc::Sender<image_session::ImageRequest>,
    image_link: bool,
    image_mode_check: bool,
}

impl VmDevice {
    /// Starts the client tasks on `transport`. The peer has not said hello yet.
    fn start(transport: Transport, relay_only: bool) -> Self {
        let Transport {
            writer,
            incoming,
            cancel: link,
            kind,
            limit,
        } = transport;
        let core = Arc::new(Core {
            requests: Arc::new(super::request_table::RequestTable::new()),
            tx: TransferTx { writer, limit },
            hello: OnceLock::new(),
            report_support: OnceLock::new(),
            endpoints: OnceLock::new(),
            relay_only,
            streams: streams::Streams::default(),
            images: Mutex::new(None),
            pairing: Pairing::default(),
            link: link.clone(),
        });
        let image_link = !kind.is_radio();
        let image_mode_check = kind == LinkKind::Usb;

        let cancel_token = CancellationToken::new();
        let dispatcher_cancel = cancel_token.clone();
        let image_cancel = cancel_token.clone();
        let supervisor_cancel = cancel_token.clone();
        let dispatcher_link = link.clone();
        let (image_requests, image_receiver) = mpsc::channel(1);
        let dispatcher_core = Arc::clone(&core);
        let image_core = Arc::clone(&core);
        tokio::spawn(async move {
            // One supervised lifetime: image cleanup is awaited, never spawned from Drop or
            // detached from the dispatcher.
            tokio::join!(
                async {
                    run_dispatcher(dispatcher_core, incoming, dispatcher_cancel).await;
                    image_cancel.cancel();
                },
                image_session::supervise(image_core, image_receiver, supervisor_cancel),
            );
            dispatcher_link.cancel();
        });

        Self {
            core,
            keepalive: Arc::new((cancel_token.drop_guard(), link.drop_guard())),
            image_requests,
            image_link,
            image_mode_check,
        }
    }

    /// Says hello on a fresh link and judges the answer.
    async fn open(transport: Transport, relay_only: bool) -> Result<Session> {
        let radio = transport.kind.is_radio();
        let device = Self::start(transport, relay_only);
        let request = Request::Hello(HostHello::CURRENT);
        let answer = if radio {
            device
                .request_with_retry(request, QUICK_REQUEST_TIMEOUT, RADIO_HELLO_ATTEMPTS)
                .await
        } else {
            device.core.request(request).await
        };
        let hello = match answer {
            Ok(Response::Hello(hello)) => hello,
            Ok(other) => return Err(Error::unexpected(&other)),
            // A unit without this wire format has no descriptor over a radio to say so, and
            // does not answer a message it cannot read. A link that closed says nothing about
            // the firmware.
            Err(
                Error::NoResponse { .. } | Error::Device(odyssey_protocol::v1::Error::Unsupported),
            ) if radio => return Err(Error::ConnectOverUsb),
            Err(error) => return Err(error),
        };
        // Once only: `open` is the sole writer, before any clone exists.
        let _ = device.core.hello.set(hello.clone());
        let _ = device.core.report_support.set(report_support(&hello));
        Ok(judge(device, hello, radio))
    }

    /// Opens a simulated unit over in-process channels of whole transfers, with the descriptor
    /// protocol byte the simulated device announces.
    ///
    /// What the host sends comes out of the receiver paired with `outgoing`, and what is put
    /// into the sender paired with `incoming` arrives as if from the unit. Dropping that sender
    /// closes the link.
    ///
    /// # Errors
    /// Returns a request error from `Hello`.
    #[cfg(any(test, feature = "sim"))]
    pub async fn connect_simulated(
        interface_protocol: u8,
        outgoing: mpsc::Sender<Vec<u8>>,
        incoming: mpsc::Receiver<(odyssey_protocol::v1::Channel, Vec<u8>)>,
    ) -> Result<Session> {
        match interface_generation(interface_protocol) {
            InterfaceGeneration::BelowFloor => return Ok(Session::UpdateRequired),
            InterfaceGeneration::Newer => {
                return Ok(Session::DesktopUpdateRequired);
            }
            InterfaceGeneration::Current => {}
        }
        Self::open(Transport::from_channels(outgoing, incoming), false).await
    }

    /// A simulated link whose peer already said hello, for tests that play the unit by hand.
    #[cfg(any(test, feature = "sim"))]
    pub fn from_hello_channels(
        hello: Hello,
        outgoing: mpsc::Sender<Vec<u8>>,
        incoming: mpsc::Receiver<(odyssey_protocol::v1::Channel, Vec<u8>)>,
    ) -> Self {
        let device = Self::start(Transport::from_channels(outgoing, incoming), false);
        let _ = device.core.report_support.set(report_support(&hello));
        let _ = device.core.hello.set(hello);
        device
    }

    /// Connects to a unit over USB that must be in USB data mode, and stops any streams left
    /// from a previous session.
    ///
    /// # Errors
    /// Returns USB, interface discovery, request, or transport-mode errors. A failure to stop
    /// old streams is logged, not returned.
    pub async fn connect_usb(info: DeviceInfo) -> Result<Session> {
        Self::connect_usb_inner(info, UsbModeRequirement::Required).await
    }

    /// Connects whatever the transport mode, for operations that work in either mode such as
    /// pairing while the device runs in BLE mode.
    ///
    /// # Errors
    /// Returns USB, interface discovery, or request errors.
    pub async fn connect_usb_any_mode(info: DeviceInfo) -> Result<Session> {
        Self::connect_usb_inner(info, UsbModeRequirement::NotRequired).await
    }

    async fn connect_usb_inner(info: DeviceInfo, usb_mode: UsbModeRequirement) -> Result<Session> {
        let vendor = find_vendor_interface(&info)?;
        // The descriptor tells the generation before anything is sent to the device.
        match interface_generation(vendor.protocol) {
            InterfaceGeneration::BelowFloor => return Ok(Session::UpdateRequired),
            InterfaceGeneration::Newer => {
                return Ok(Session::DesktopUpdateRequired);
            }
            InterfaceGeneration::Current => {}
        }
        let dev = info.open().await?;
        let iface = dev.claim_interface(vendor.number).await?;
        let session = Self::open(Transport::usb(&iface)?, false).await?;
        let Session::Ready { device, .. } = &session else {
            return Ok(session);
        };
        if usb_mode == UsbModeRequirement::Required {
            // Ask first: a unit with a manual transport mode answers requests over BLE while
            // in BLE mode, so clearing streams first would spend every `DisableAll` resend
            // before reporting the wrong mode.
            let mode = device.get_transport_mode().await?;
            if mode != TransportMode::Usb {
                return Err(Error::WrongTransportMode {
                    expected: TransportMode::Usb,
                    actual: mode,
                });
            }
            if let Err(e) = device.clear_all_streams().await {
                warn!("could not clear streams left from a previous session: {e:#}");
            }
        }
        Ok(session)
    }

    /// Opens a link to the unit through `mux` and stops any streams left from a previous
    /// session before the caller starts loading settings.
    ///
    /// # Errors
    /// Returns mux transport, `Hello` or stream-disable errors, or [`Error::ConnectOverUsb`]
    /// when the unit does not answer the wire-protocol `Hello`.
    pub async fn connect_via_mux(mux: MuxDevice, unit: [u8; 6]) -> Result<Session> {
        let session = Self::open_via_mux(mux, unit).await?;
        if let Session::Ready { device, .. } = &session {
            debug!("sending DisableAll to clear any active streams");
            device.core.disable_all_streams().await?;
        }
        Ok(session)
    }

    /// Opens a link through `mux` without touching the unit's streams.
    ///
    /// For a unit whose stream subscriptions are shared by all its links: a `DisableAll` sent
    /// while it streams over USB would stop those reports too.
    ///
    /// # Errors
    /// Returns [`Error::ConnectOverUsb`] when the unit does not answer `Hello`, plus
    /// transport errors.
    pub async fn open_via_mux(mux: MuxDevice, unit: [u8; 6]) -> Result<Session> {
        debug!("VmDevice::open_via_mux() for {}", HexAddress(unit));
        let restricted = !mux.hello().protocol_compatibility().is_eq();
        let session = Self::open(Transport::relay(mux, unit), restricted).await?;
        Ok(match session {
            Session::Ready { device, hello } if restricted => {
                if hello.ota_revision == odyssey_protocol::OTA_PROTOCOL_REVISION {
                    Session::UpdateOnly { device, hello }
                } else {
                    Session::UpdateRequired
                }
            }
            other => other,
        })
    }

    /// Opens a link straight to the unit with BLE address `address` over the host's own
    /// Bluetooth adapter, without touching the unit's streams.
    ///
    /// Like [`Self::open_via_mux`]: a unit whose firmware picks its own transport shares one
    /// set of stream subscriptions between USB and BLE, so a `DisableAll` here could stop
    /// reports a cable is carrying. The address is little-endian, as on air.
    ///
    /// # Errors
    /// Returns the Bluetooth error when the unit cannot be reached or the host is not one of
    /// its bonds, or [`Error::ConnectOverUsb`] when the unit does not answer `Hello`.
    #[cfg(target_os = "linux")]
    pub async fn connect_via_l2cap(address: [u8; 6]) -> Result<Session> {
        debug!("VmDevice::connect_via_l2cap() to {}", HexAddress(address));
        Self::open(Transport::l2cap(address).await?, false).await
    }

    /// What the unit reported in its `Hello`.
    ///
    /// # Panics
    /// Panics if the unit never answered `Hello`, which cannot happen for a device obtained
    /// from a [`Session::Ready`].
    #[must_use]
    pub fn hello(&self) -> &Hello {
        self.core
            .hello
            .get()
            .expect("a VmDevice is returned only after the unit answered Hello")
    }

    /// Whether this link supports the compact report variant at `tag`.
    #[must_use]
    pub fn supports_report(&self, tag: u8) -> bool {
        self.hello().supports_report(tag)
    }

    /// Whether the link can carry normal control and report traffic.
    #[must_use]
    pub fn control_ready(&self) -> bool {
        !self.core.relay_only && self.hello().protocol_compatibility().is_eq()
    }

    /// How the unit's data-schema hash compares with this build's. The caller decides what a
    /// mismatch means.
    #[must_use]
    pub fn schema_mismatch(&self) -> Option<SchemaMismatch> {
        super::session::schema_mismatch(self.hello())
    }

    /// Resolves once the link to the unit has closed: the cable was pulled, a read or write
    /// failed for good, or the Bluetooth or dongle link ended. Requests then fail with
    /// [`Error::Closed`] and report streams end.
    ///
    /// The link through a dongle stays open when only the unit leaves the dongle. Watch
    /// [`MuxDevice::receive_snapshot`] for that.
    ///
    /// Waiting doesn't keep the link open, so it also resolves once every clone of the device is
    /// gone.
    pub fn closed(&self) -> impl Future<Output = ()> + Send + use<> {
        self.core.link.clone().cancelled_owned()
    }

    /// Sends `body` and waits for its response. A device that never answers (it rebooted or
    /// switched transport mid-request) yields a timeout instead of hanging the caller.
    ///
    /// # Errors
    /// Returns transport-closed, timeout, request-slot, or [`Error::Device`] errors.
    pub async fn request(&self, body: Request) -> Result<Response> {
        self.core.request_within(body, REQUEST_TIMEOUT).await
    }

    /// Queries endpoint keys supported by the connected firmware.
    ///
    /// Returns `None` when firmware predates endpoint discovery.
    ///
    /// # Errors
    /// Returns errors from the request transport or an unexpected reply.
    pub async fn supported_endpoints(&self) -> Result<Option<&[WireKey]>> {
        if self.core.endpoints.get().is_none() {
            let keys = match self.request(Request::SupportedEndpoints).await {
                Ok(Response::SupportedEndpoints(keys)) => Some(keys.0.into_iter().collect()),
                Err(Error::Device(odyssey_protocol::v1::Error::Unsupported)) => None,
                Ok(other) => return Err(Error::unexpected(&other)),
                Err(error) => return Err(error),
            };
            let _ = self.core.endpoints.set(keys);
        }
        Ok(self.known_endpoints())
    }
    /// Reports whether firmware advertises Nordic Secure DFU support.
    ///
    /// Returns `false` when endpoint discovery is unsupported or DFU endpoint is absent.
    ///
    /// # Errors
    /// Returns transport or unexpected-reply errors from endpoint discovery.
    pub async fn supports_nrf_dfu(&self) -> Result<bool> {
        if !self.control_ready() {
            return Ok(false);
        }
        let dfu_key = odyssey_protocol::v1::rpc::endpoint_key::<
            odyssey_protocol::v1::rpc::tracker_endpoints::NrfDfuEp,
        >();
        Ok(self
            .supported_endpoints()
            .await?
            .is_some_and(|keys| keys.contains(&dfu_key)))
    }

    /// Returns the endpoint list already discovered on this link, without sending a request.
    #[must_use]
    pub fn known_endpoints(&self) -> Option<&[WireKey]> {
        self.core.endpoints.get().and_then(Option::as_deref)
    }

    /// Like [`Self::request`], but re-sends when no reply arrives within `timeout`, up to
    /// `limit` attempts.
    ///
    /// Only a missing reply is retried. Use it only for idempotent requests: the first message
    /// after a device (re)boots is sometimes lost. A zero limit sends nothing and returns
    /// [`Error::NoResponse`].
    ///
    /// # Errors
    /// Returns [`Error::NoResponse`] when no attempt receives a reply, or other transport
    /// errors.
    pub async fn request_with_retry(
        &self,
        body: Request,
        timeout: Duration,
        limit: usize,
    ) -> Result<Response> {
        if limit == 0 {
            return Err(Error::NoResponse {
                attempts: 0,
                per_attempt: timeout,
            });
        }
        (async || self.core.request_within(body.clone(), timeout).await)
            .retry(resend_schedule(limit))
            .when(|error| matches!(error, Error::Timeout(_)))
            .await
            .map_err(|error| match error {
                Error::Timeout(_) => Error::NoResponse {
                    attempts: limit,
                    per_attempt: timeout,
                },
                other => other,
            })
    }

    /// Starts one USB-only image session.
    ///
    /// The owned stream is `Send + 'static`, cancels on drop and keeps only the most recent
    /// complete frame. Its supervised stop handshake completes before a replacement can start.
    ///
    /// # Errors
    /// Returns USB-mode, argument, capacity, transport, or image-start errors.
    pub async fn stream_images(
        &self,
        config: odyssey_protocol::image::ImageStreamConfig,
    ) -> Result<crate::image::ImageStream> {
        if !self.image_link {
            return Err(Error::ImageUsbRequired);
        }
        if !(1..=15).contains(&config.fps) {
            return Err(Error::InvalidArgument("image FPS must be in 1..=15"));
        }
        // A direct handle opened for pairing may still have BLE data selected. Check the mode
        // before issuing any image command.
        if self.image_mode_check && self.get_transport_mode().await? != TransportMode::Usb {
            return Err(Error::ImageUsbRequired);
        }
        let cancel = CancellationToken::new();
        let guard = cancel.clone().drop_guard();
        let (ready, response) = tokio::sync::oneshot::channel();
        self.image_requests
            .try_send(image_session::ImageRequest {
                config,
                cancel,
                ready,
                _keepalive: Arc::clone(&self.keepalive),
            })
            .map_err(|error| match error {
                mpsc::error::TrySendError::Full(_) => {
                    Error::ImageStatus(odyssey_protocol::image::ImageStatusCode::Busy)
                }
                mpsc::error::TrySendError::Closed(_) => Error::Closed,
            })?;
        let result = response.await.map_err(|_closed| Error::Closed)?;
        guard.disarm();
        result
    }

    /// A stream narrowed to the one report type `extract` picks out.
    async fn stream_of<T>(
        &self,
        kind: StreamKind,
        extract: fn(Report) -> Option<T>,
    ) -> Result<impl Stream<Item = T> + Send + Sync + use<T>> {
        let (transfers, mut failed) = self.core.open_streams(&[kind]).await;
        if let Some((_, error)) = failed.pop() {
            return Err(error);
        }
        Ok(
            transfers
                .flat_map(move |reports| stream::iter(reports.into_iter().filter_map(extract))),
        )
    }

    /// Streams the reports of all `kinds` as the unit sends them: each item holds those of one
    /// transfer, in order. A camera frame thus stays together with the motion up to it, which
    /// separate streams would pull apart.
    ///
    /// Returns the kinds that did not open as well. The stream goes on without them, and ends at
    /// once if none opened. While it is open, no other stream can take its kinds.
    pub async fn stream_reports(
        &self,
        kinds: &[StreamKind],
    ) -> (
        impl Stream<Item = Vec<Report>> + Send + Sync + use<>,
        Vec<(StreamKind, Error)>,
    ) {
        self.core.open_streams(kinds).await
    }

    /// Streams marker reports in the legacy combined form.
    ///
    /// # Errors
    /// Returns stream reservation or transport errors.
    pub async fn stream_legacy_combined_markers(
        &self,
    ) -> Result<impl Stream<Item = CombinedMarkersReport> + Send + Sync + use<>> {
        self.stream_of(StreamKind::Markers, |report| match report {
            Report::Markers(MarkerReport::Legacy(report)) => Some(report),
            _ => None,
        })
        .await
    }

    /// Streams marker reports in the current form.
    ///
    /// # Errors
    /// Returns stream reservation or transport errors.
    pub async fn stream_markers(
        &self,
    ) -> Result<impl Stream<Item = MarkersReport> + Send + Sync + use<>> {
        self.stream_of(StreamKind::Markers, |report| match report {
            Report::Markers(MarkerReport::Current(report)) => Some(report),
            _ => None,
        })
        .await
    }

    /// Streams detections and exposure without entering image mode.
    ///
    /// # Errors
    /// Returns a reservation or transport error if the stream cannot open.
    pub async fn stream_spots(
        &self,
    ) -> Result<impl Stream<Item = SpotsReport> + Send + Sync + use<>> {
        self.stream_of(StreamKind::Spots, |report| match report {
            Report::Spots(report) => Some(report),
            _ => None,
        })
        .await
    }

    /// Streams marker reports of whichever form the unit sends. The unit has one marker stream,
    /// so this excludes [`Self::stream_markers`] and [`Self::stream_legacy_combined_markers`].
    ///
    /// # Errors
    /// Returns stream reservation or transport errors.
    pub async fn stream_marker_reports(
        &self,
    ) -> Result<impl Stream<Item = MarkerReport> + Send + Sync + use<>> {
        self.stream_of(StreamKind::Markers, |report| match report {
            Report::Markers(report) => Some(report),
            _ => None,
        })
        .await
    }

    /// Streams the unit's IMU samples one by one: 1000 a second from an ATS Lite, and 800 from an
    /// ATS VM. Each report carries the span it covers.
    ///
    /// The unit has one motion stream, so this excludes [`Self::stream_motion`].
    ///
    /// # Errors
    /// Returns stream reservation or transport errors.
    pub async fn stream_imu(&self) -> Result<impl Stream<Item = ImuReport> + Send + Sync + use<>> {
        let motion = self.stream_motion().await?;
        Ok(motion.flat_map(|motion| stream::iter(motion.into_reports())))
    }

    /// Streams the unit's motion as it sends it, one item per message.
    ///
    /// # Errors
    /// Returns stream reservation or transport errors.
    pub async fn stream_motion(
        &self,
    ) -> Result<impl Stream<Item = MotionReport> + Send + Sync + use<>> {
        self.stream_of(StreamKind::Imu, |report| match report {
            Report::Motion(motion) => Some(motion),
            _ => None,
        })
        .await
    }

    /// Streams impact reports.
    ///
    /// # Errors
    /// Returns stream reservation or transport errors.
    pub async fn stream_impact(
        &self,
    ) -> Result<impl Stream<Item = ImpactReport> + Send + Sync + use<>> {
        self.stream_of(StreamKind::Impact, |report| match report {
            Report::Impact(report) => Some(report),
            _ => None,
        })
        .await
    }

    /// Streams battery reports.
    ///
    /// # Errors
    /// Returns stream reservation errors.
    pub async fn stream_battery(
        &self,
    ) -> Result<impl Stream<Item = BatteryReport> + Send + Sync + use<>> {
        self.stream_of(StreamKind::Battery, |report| match report {
            Report::Battery(report) => Some(report),
            _ => None,
        })
        .await
    }

    /// Persists current settings to device flash.
    ///
    /// # Errors
    /// Returns transport, timeout, or device-refusal errors.
    pub async fn flash_settings(&self) -> Result<()> {
        self.core.request_ok(Request::FlashSettings).await
    }

    /// Stops firmware streaming and closes existing subscriptions. Generation checks keep old
    /// subscription guards from disabling their replacements.
    ///
    /// # Errors
    /// Returns closed-link or stream-disable errors.
    pub async fn clear_all_streams(&self) -> Result<()> {
        self.core.clear_streams().await
    }

    /// Closes this link's subscriptions without telling the device, so dropping them sends no
    /// `Disable`.
    ///
    /// For a device whose subscriptions are shared with another link that keeps streaming: a
    /// `Disable` over this link would stop that link's reports too.
    pub fn forget_streams(&self) {
        self.core.streams.clear();
    }
}

/// Routes every message the unit sends to the request, subscriber or session waiting for it,
/// until the transport closes or `cancel` fires.
///
/// On exit the request table closes even if an operation still holds the core: pending requests
/// fail at once and no new request can reserve an id on the dead link. The report streams end
/// after that, so a stream that is being opened fails instead of staying silent.
async fn run_dispatcher(
    core: Arc<Core>,
    mut incoming: mpsc::Receiver<Incoming>,
    cancel: CancellationToken,
) {
    debug!("dispatcher task started");
    'link: loop {
        let (channel, transfer) = tokio::select! {
            () = cancel.cancelled() => break,
            transfer = incoming.recv() => match transfer {
                Some(transfer) => transfer,
                // Transport closed (USB reader died, route removed): stop dispatching.
                None => break,
            },
        };
        let report_support = *core.report_support.get().unwrap_or(&[false; 7]);
        let mut reports = Vec::new();
        for item in messages::<UnitMsg>(channel, &transfer, "unit", Some(report_support)) {
            let message = match item {
                Ok(message) => message,
                Err(id) => {
                    core.requests.reject_reply(id);
                    continue;
                }
            };
            if !route(&core, message, &mut reports, &cancel).await {
                break 'link;
            }
        }
        core.streams.deliver(reports);
    }
    core.requests.close();
    core.streams.clear();
    core.pairing.close();
    debug!("dispatcher task exits");
}

/// Hands one message to its consumer, or adds it to the `reports` of its transfer. Returns false
/// when `cancel` fired meanwhile.
async fn route(
    core: &Core,
    message: UnitMsg,
    reports: &mut Vec<Report>,
    cancel: &CancellationToken,
) -> bool {
    match message {
        UnitMsg::Response { id, key, result } => {
            if !core.requests.deliver(id, key, result) {
                trace!("answer for request {id} nobody waits on");
            }
        }
        UnitMsg::PairingResult(result) => core.pairing.report(result),
        UnitMsg::MarkersReport(report) => {
            reports.push(Report::Markers(MarkerReport::Current(report)));
        }
        UnitMsg::SpotsReport(report) => reports.push(Report::Spots(report)),
        UnitMsg::SparseMarkersReport(sparse) => match MarkersReport::try_from(sparse) {
            Ok(report) => reports.push(Report::Markers(MarkerReport::Current(report))),
            Err(error) => warn!("sparse marker report rejected: {error}"),
        },
        UnitMsg::LegacyCombinedMarkersReport(report) => {
            reports.push(Report::Markers(MarkerReport::Legacy(report)));
        }
        UnitMsg::ImuReport(report) => reports.push(Report::Motion(MotionReport::Mean(report))),
        UnitMsg::ImuBatch(batch) => reports.push(Report::Motion(MotionReport::Samples(batch))),
        UnitMsg::ImpactReport(report) => reports.push(Report::Impact(report)),
        UnitMsg::BatteryReport(report) => reports.push(Report::Battery(report)),
        message @ (UnitMsg::ImageStatus(_) | UnitMsg::ImageChunk(_) | UnitMsg::ImageObject(_)) => {
            let sender = core.images.lock().clone();
            if let Some(sender) = sender {
                // Reassembly drains independently of the UI. Backpressure this bounded queue
                // instead of corrupting a pixel frame by dropping one arbitrary chunk during
                // a USB burst.
                tokio::select! {
                    () = cancel.cancelled() => return false,
                    _ = sender.send(message) => {}
                }
            }
        }
        UnitMsg::Vendor(_) => trace!("vendor message from the unit ignored"),
    }
    true
}
