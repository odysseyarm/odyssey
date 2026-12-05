use std::sync::atomic::Ordering;
use std::sync::{Arc, Weak};
use std::time::Duration;

use backon::Retryable as _;
use nusb::{DeviceInfo, Interface};
use odyssey_protocol::control::device::{DeviceMsg, PairingOutcome, TransportMode};
use odyssey_protocol::legacy::{CombinedMarkersReport, MotData, ObjectReport};
use odyssey_protocol::marker_hint::MarkerHint;
use odyssey_protocol::{MarkersReport, VendorData};
use tokio::sync::{mpsc, oneshot};
use tokio_stream::wrappers::ReceiverStream;
use tokio_stream::{Stream, StreamExt as _};
use tokio_util::sync::CancellationToken;
use tracing::{debug, info, instrument, trace, warn};

use super::control_transfer::ControlLink;
use super::general_settings::GeneralSettings;
use super::hex_address::HexAddress;
use super::mux_device::MuxDevice;
use super::packet_stream::PacketStream;
use super::packet_transport::{PacketTransport, PacketTransportTx};
use super::response_slots::{Delivery, NO_REPLY_ID, ResponseSlot, State};
use super::retry::{STREAM_CONTROL_ATTEMPT_TIMEOUT, STREAM_CONTROL_ATTEMPTS, resend_schedule};
use super::usb_bulk_io::{find_vendor_interface, open_bulk_endpoints};
use crate::packets::vm::{
    AccelReport, BatteryReport, ConfigKind, GeneralConfig, ImpactReport, Packet, PacketData,
    PacketType, Port, PropKind, Props, Register, StreamUpdate, StreamUpdateAction, WriteRegister,
};
use crate::{Error, Result};

mod control_endpoint;
mod image_session;
mod registers;
#[cfg(test)]
mod tests;

/// Upper bound on a single request/response round trip.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(5);
/// Replies a stream may have queued for its consumer before new ones are dropped.
const STREAM_REPLY_BUFFER: usize = 100;
/// Pairing results queued for `wait_pairing_event` on a packet-link control path.
const PAIRING_EVENT_BUFFER: usize = 4;

/// Whether a USB connection insists on the device being in USB data mode.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum UsbModeRequirement {
    /// The device must report USB transport. Anything else is an error.
    Required,
    /// Connect whatever the transport mode, e.g. to pair while in BLE mode.
    NotRequired,
}

/// Since: Odyssey Desktop 0.6.0.
#[derive(Clone, Debug)]
pub struct VmDevice {
    transport: PacketTransportTx,
    thread_state: Weak<State>,
    // Arc drops the guards exactly once even when clones drop concurrently.
    keepalive: Arc<(tokio_util::sync::DropGuard, tokio_util::sync::DropGuard)>,
    ctrl_if: Option<ControlLink<DeviceMsg>>,
    /// Device control travels as `PacketData::DeviceControl` on the packet link,
    /// because the unit is reached over Bluetooth with no USB control endpoint.
    packet_control: bool,
    // Serialize request/reply pairs. Retain pairing events encountered while
    // waiting for a different reply.
    ctrl: Arc<tokio::sync::Mutex<Option<PairingOutcome>>>,
    /// Pairing results the unit pushes on the packet link after the start reply.
    pairing_events: Arc<tokio::sync::Mutex<mpsc::Receiver<PairingOutcome>>>,
    image_requests: mpsc::Sender<image_session::ImageRequest>,
    image_link: bool,
    image_mode_check: bool,
}

impl VmDevice {
    /// Since: Odyssey Desktop 0.6.0.
    pub fn from_transport(transport: PacketTransport, ctrl_if: Option<Interface>) -> Self {
        Self::from_control_link(transport, ctrl_if.map(ControlLink::usb))
    }

    fn from_control_link(
        transport: PacketTransport,
        ctrl_if: Option<ControlLink<DeviceMsg>>,
    ) -> Self {
        let packet_control = ctrl_if.is_none() && is_ble(&transport);
        let (pairing_tx, pairing_events) = mpsc::channel(PAIRING_EVENT_BUFFER);
        let image_link = matches!(
            transport.kind,
            super::packet_transport::LinkKind::Usb | super::packet_transport::LinkKind::Simulated
        );
        let image_mode_check =
            transport.kind == super::packet_transport::LinkKind::Usb && ctrl_if.is_some();
        let (tx_only, incoming, transport_cancel) = transport.split();

        let state = Arc::new(State::new());
        let thread_state = Arc::downgrade(&state);

        let cancel_token = CancellationToken::new();
        let dispatcher_transport_cancel = Arc::clone(&transport_cancel);
        let dispatcher_cancel = cancel_token.clone();
        let (image_requests, image_receiver) = mpsc::channel(1);
        let image_transport = tx_only.clone();
        let image_state = Weak::clone(&thread_state);
        let image_cancel = cancel_token.clone();
        let supervisor_cancel = cancel_token.clone();
        tokio::spawn(async move {
            // One supervised lifetime: image cleanup is awaited, never spawned
            // from Drop or detached from the owning transport dispatcher.
            tokio::join!(
                async {
                    run_dispatcher(state, incoming, pairing_tx, dispatcher_cancel).await;
                    image_cancel.cancel();
                },
                image_session::supervise(
                    image_transport,
                    image_state,
                    image_receiver,
                    supervisor_cancel
                ),
            );
            dispatcher_transport_cancel.cancel();
        });

        Self {
            transport: tx_only,
            thread_state,
            keepalive: Arc::new((
                cancel_token.drop_guard(),
                transport_cancel.as_ref().clone().drop_guard(),
            )),
            ctrl_if,
            packet_control,
            ctrl: Arc::new(tokio::sync::Mutex::new(None)),
            pairing_events: Arc::new(tokio::sync::Mutex::new(pairing_events)),
            image_requests,
            image_link,
            image_mode_check,
        }
    }

    /// Opens an opt-in simulator link using bounded packet and control channels.
    /// The peer receives host requests on `outgoing` and `control_outgoing`.
    ///
    /// Since: Odyssey Desktop 0.7.0.
    #[cfg(feature = "sim")]
    pub fn from_simulated_channels(
        outgoing: mpsc::Sender<Packet>,
        incoming: mpsc::Receiver<Packet>,
        control_outgoing: mpsc::Sender<DeviceMsg>,
        control_incoming: mpsc::Receiver<DeviceMsg>,
    ) -> Self {
        Self::from_control_link(
            PacketTransport::from_channels(outgoing, incoming),
            Some(ControlLink::simulated(control_outgoing, control_incoming)),
        )
    }

    /// # Errors
    /// Returns USB, interface discovery, transport-mode, or stream-cleanup errors.
    /// Since: Odyssey Desktop 0.6.0.
    pub async fn connect_usb(info: DeviceInfo) -> Result<Self> {
        Self::connect_usb_inner(info, UsbModeRequirement::Required).await
    }

    /// Connects whatever the transport mode, for control-endpoint operations
    /// such as pairing while the device runs in BLE mode.
    ///
    /// # Errors
    /// Returns USB, interface discovery, or control-endpoint errors.
    /// Since: Odyssey Desktop 0.6.0.
    pub async fn connect_usb_any_mode(info: DeviceInfo) -> Result<Self> {
        Self::connect_usb_inner(info, UsbModeRequirement::NotRequired).await
    }

    async fn connect_usb_inner(info: DeviceInfo, usb_mode: UsbModeRequirement) -> Result<Self> {
        let dev = info.open().await?;

        let vendor_iface_num = find_vendor_interface(&info)?;
        let iface = dev.claim_interface(vendor_iface_num).await?;
        let (in_ep, out_ep) = open_bulk_endpoints(&iface)?;

        let transport = PacketTransport::usb(in_ep, out_ep);
        let device = Self::from_transport(transport, Some(iface));
        if usb_mode == UsbModeRequirement::Required {
            // Ask over the control endpoint first: firmware with a manual
            // transport mode (legacy vm-fw) answers bulk requests over BLE while
            // in BLE mode, so clearing streams first would spend every `DisableAll`
            // resend before reporting the wrong mode.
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
        Ok(device)
    }

    /// # Errors
    /// Returns mux transport or stream-disable errors.
    /// Since: Odyssey Desktop 0.6.0.
    pub async fn connect_via_mux(mux: MuxDevice, device_addr: [u8; 6]) -> Result<Self> {
        let device = Self::open_via_mux(mux, device_addr);

        // Stop any streams lingering from a previous session before the caller
        // starts loading settings.
        debug!("Sending DisableAll to clear any active streams...");
        device.disable_all_streams().await?;
        debug!("Ready to proceed with settings loading (slot reservation prevents conflicts)");

        Ok(device)
    }

    /// Opens a link through `mux` without touching the unit's streams.
    ///
    /// For a unit whose stream subscriptions are shared by all its links: a
    /// `DisableAll` sent while it streams over USB would stop those reports too.
    ///
    /// Since: Odyssey Desktop 0.7.0.
    pub fn open_via_mux(mux: MuxDevice, device_addr: [u8; 6]) -> Self {
        debug!(
            "VmDevice::open_via_mux() creating new device for {}",
            HexAddress(device_addr)
        );
        Self::from_transport(PacketTransport::mux(mux, device_addr), None)
    }

    /// Opens a link straight to the unit with BLE address `address` over the host's
    /// own Bluetooth adapter, without touching the unit's streams.
    ///
    /// Like [`Self::open_via_mux`]: a unit whose firmware picks its own transport shares
    /// one set of stream subscriptions between USB and BLE, so a `DisableAll` here
    /// could stop reports a cable is carrying. The caller resets streams only for
    /// firmware that keeps one set per link. The address is little-endian, as on air.
    ///
    /// # Errors
    /// Returns the Bluetooth error when the unit cannot be reached or the host is not
    /// one of its bonds.
    /// Since: Unreleased.
    #[cfg(target_os = "linux")]
    pub async fn connect_via_l2cap(address: [u8; 6]) -> Result<Self> {
        debug!(
            "VmDevice::connect_via_l2cap() opening link to {}",
            HexAddress(address)
        );
        Ok(Self::from_transport(
            PacketTransport::l2cap(address).await?,
            None,
        ))
    }

    /// Resolves once the link to the unit has closed: the unit disconnected or the
    /// transport failed.
    ///
    /// Since: Unreleased.
    pub async fn closed(&self) {
        self.transport.writer.closed().await;
    }

    /// Asks the device to stop every stream, re-sending until it acknowledges.
    async fn disable_all_streams(&self) -> Result<()> {
        let acknowledged = (async || {
            tokio::time::timeout(
                STREAM_CONTROL_ATTEMPT_TIMEOUT,
                self.request(PacketData::StreamUpdate(StreamUpdate {
                    packet_id: PacketType::End(),
                    action: StreamUpdateAction::DisableAll,
                })),
            )
            .await
        })
        .retry(resend_schedule(STREAM_CONTROL_ATTEMPTS))
        .await
        .map_err(|_elapsed| Error::NoResponse {
            attempts: STREAM_CONTROL_ATTEMPTS,
            per_attempt: STREAM_CONTROL_ATTEMPT_TIMEOUT,
        })??;
        match acknowledged {
            PacketData::Ack() => Ok(()),
            other => Err(Error::unexpected(&other)),
        }
    }

    /// Sends packet over device transport.
    ///
    /// # Errors
    /// Returns the unsent packet if transport receiver closes.
    /// Since: Odyssey Desktop 0.6.0.
    #[expect(
        clippy::result_large_err,
        reason = "SendError<Packet> hands the unsent packet back and is part of the public API"
    )]
    pub async fn send(&self, pkt: Packet) -> Result<(), mpsc::error::SendError<Packet>> {
        self.transport.send(pkt).await
    }

    /// Sends a packet that expects no reply.
    async fn send_without_reply(&self, data: PacketData) -> Result<()> {
        self.transport
            .send(Packet {
                id: NO_REPLY_ID,
                data,
            })
            .await
            .map_err(|_closed| Error::Closed)
    }

    /// Send a request and wait for its reply. A device that never answers (e.g. it
    /// rebooted or switched transport mid-request) yields an error instead of
    /// hanging the caller forever.
    ///
    /// # Errors
    /// Returns transport-closed, timeout, or request-slot errors.
    /// Since: Odyssey Desktop 0.6.0.
    pub async fn request(&self, data: PacketData) -> Result<PacketData> {
        tokio::time::timeout(REQUEST_TIMEOUT, self.request_unbounded(data))
            .await
            .map_err(|_elapsed| Error::Timeout(REQUEST_TIMEOUT))?
    }

    async fn request_unbounded(&self, data: PacketData) -> Result<PacketData> {
        let (mut slot, recv) = self.get_oneshot_slot()?;
        self.send(Packet { id: slot.id, data })
            .await
            .map_err(|_closed| Error::Closed)?;
        slot.sent = true;
        let reply = recv.await.map_err(|_dropped| Error::Closed)?;
        slot.finished = true;
        Ok(reply)
    }

    /// Like [`Self::request`], but re-sends when no reply arrives within `timeout`,
    /// up to `limit` attempts. Only a missing reply is retried. Any other error
    /// (send failure, closed transport) is returned immediately. Only for
    /// idempotent requests, since the first packet after a device (re)boots is
    /// sometimes lost. A zero limit sends nothing and returns [`Error::NoResponse`].
    ///
    /// # Errors
    /// Returns [`Error::NoResponse`] when no attempt receives a reply, or other transport errors.
    /// Since: Odyssey Desktop 0.6.5.
    pub async fn request_with_retry(
        &self,
        data: PacketData,
        timeout: Duration,
        limit: usize,
    ) -> Result<PacketData> {
        if limit == 0 {
            return Err(Error::NoResponse {
                attempts: 0,
                per_attempt: timeout,
            });
        }
        (async || tokio::time::timeout(timeout, self.request_unbounded(data.clone())).await)
            .retry(resend_schedule(limit))
            .await
            .map_err(|_elapsed| Error::NoResponse {
                attempts: limit,
                per_attempt: timeout,
            })?
    }

    /// The shared request table, or [`Error::Closed`] once the dispatcher that
    /// owns it has exited.
    fn live_state(&self) -> Result<Arc<State>> {
        self.thread_state.upgrade().ok_or(Error::Closed)
    }

    fn get_oneshot_slot(&self) -> Result<(ResponseSlot, oneshot::Receiver<PacketData>)> {
        self.live_state()?.reserve_oneshot()
    }

    fn get_stream_slot(
        &self,
        buffer: usize,
        stream_type: PacketType,
    ) -> Result<(ResponseSlot, mpsc::Receiver<PacketData>)> {
        self.live_state()?.reserve_stream(buffer, stream_type)
    }

    /// Reads sensor register and verifies reply address.
    ///
    /// # Errors
    /// Returns transport, timeout, request-slot, or unexpected-reply errors.
    /// Since: Odyssey Desktop 0.6.0.
    #[instrument(skip(self))]
    pub async fn read_register(&self, port: Port, bank: u8, address: u8) -> Result<u8> {
        let reply = self
            .request(PacketData::ReadRegister(Register {
                port,
                bank,
                address,
            }))
            .await?;
        let PacketData::ReadRegisterResponse(r) = reply else {
            return Err(Error::unexpected(&reply));
        };
        info!(data = r.data);
        if (r.bank, r.address) != (bank, address) {
            return Err(Error::unexpected(&r));
        }
        Ok(r.data)
    }

    /// Writes sensor register without waiting for a reply.
    ///
    /// # Errors
    /// Returns transport-closed errors.
    /// Since: Odyssey Desktop 0.6.0.
    pub async fn write_register(&self, port: Port, bank: u8, address: u8, data: u8) -> Result<()> {
        info!("write_register: port={port:?} bank={bank} addr={address} data={data}");
        self.send_without_reply(PacketData::WriteRegister(WriteRegister {
            port,
            bank,
            address,
            data,
        }))
        .await
    }

    /// Sends payload under a vendor packet tag.
    ///
    /// # Errors
    /// Returns [`Error::InvalidArgument`] for out-of-range tags or oversized payloads, and transport errors.
    /// Since: Odyssey Desktop 0.6.0.
    pub async fn write_vendor(&self, tag: u8, data: &[u8]) -> Result<()> {
        // Both ends of the range are marker ids, not tags a payload may carry.
        let first_tag = u8::from(PacketType::VendorStart()) + 1;
        if !(first_tag..u8::from(PacketType::VendorEnd())).contains(&tag) {
            return Err(Error::InvalidArgument(
                "vendor tag outside the vendor range",
            ));
        }
        if data.len() > VendorData::CAPACITY {
            return Err(Error::InvalidArgument(
                "vendor payload larger than VendorData::CAPACITY",
            ));
        }
        let mut padded = [0; VendorData::CAPACITY];
        padded[..data.len()].copy_from_slice(data);
        self.send_without_reply(PacketData::Vendor(
            tag,
            VendorData {
                // At most `VendorData::CAPACITY`, checked above.
                len: data.len() as u8,
                data: padded,
            },
        ))
        .await
    }

    /// Sends a marker hint without waiting for a reply. Needs device protocol
    /// 0.3.0 or newer, so callers gate on the version.
    ///
    /// # Errors
    /// Returns transport-closed errors.
    /// Since: Unreleased.
    pub async fn send_marker_hint(&self, hint: MarkerHint) -> Result<()> {
        self.send_without_reply(PacketData::MarkerHint(hint)).await
    }

    /// # Errors
    /// Returns transport, timeout, request-slot, or unexpected-reply errors.
    /// Since: Odyssey Desktop 0.6.0.
    pub async fn read_config(&self, kind: ConfigKind) -> Result<GeneralConfig> {
        let reply = self.request(PacketData::ReadConfig(kind)).await?;
        let PacketData::ReadConfigResponse(r) = reply else {
            return Err(Error::unexpected(&reply));
        };
        info!("config: {:?}", r);
        Ok(r)
    }

    /// Writes general configuration without waiting for a reply.
    ///
    /// # Errors
    /// Returns transport-closed errors.
    /// Since: Odyssey Desktop 0.6.0.
    pub async fn write_config(&self, config: GeneralConfig) -> Result<()> {
        info!("write_config: {config:?}");
        self.send_without_reply(PacketData::WriteConfig(config))
            .await
    }

    /// # Errors
    /// Returns transport, timeout, request-slot, or unexpected-reply errors.
    /// Since: Odyssey Desktop 0.6.0.
    pub async fn read_prop(&self, kind: PropKind) -> Result<Props> {
        let reply = self.request(PacketData::ReadProp(kind)).await?;
        let PacketData::ReadPropResponse(r) = reply else {
            return Err(Error::unexpected(&reply));
        };
        info!("prop: {:?}", r);
        Ok(r)
    }
    /// Reads the complete firmware identity property.
    ///
    /// Callers must gate this request on device protocol 0.4.1 or newer.
    /// # Errors
    /// Returns transport, timeout, request-slot, or unexpected-reply errors.
    /// Since: Unreleased.
    pub async fn read_firmware_version(&self) -> Result<odyssey_protocol::FirmwareVersionString> {
        match self.read_prop(PropKind::FirmwareVersion).await? {
            Props::FirmwareVersion(version) => Ok(version),
            other => Err(Error::unexpected(&other)),
        }
    }

    /// Reads each general configuration section.
    ///
    /// # Errors
    /// Returns the first section-read error.
    /// Since: Odyssey Desktop 0.6.0.
    pub async fn read_all_config(&self) -> Result<GeneralSettings> {
        GeneralSettings::read_with(|kind| self.read_config(kind)).await
    }

    /// Reads legacy near-field and wide-field object arrays.
    ///
    /// # Errors
    /// Returns transport, timeout, request-slot, or unexpected-reply errors.
    /// Since: Odyssey Desktop 0.7.5.
    pub async fn get_legacy_frame(&self) -> Result<([MotData; 16], [MotData; 16])> {
        let reply = self
            .request(PacketData::LegacyObjectReportRequest())
            .await?;
        let PacketData::LegacyObjectReport(r) = reply else {
            return Err(Error::unexpected(&reply));
        };
        Ok((r.mot_data_nf, r.mot_data_wf))
    }

    /// Starts one USB-only image session. The owned stream is Send + 'static,
    /// cancels on drop and keeps only the most recent complete frame. Its
    /// supervised stop handshake completes before a replacement can start.
    ///
    /// # Errors
    /// Returns USB-mode, argument, capacity, transport, or image-start errors.
    /// Since: Odyssey Desktop 0.7.0.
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
        // A direct handle opened for pairing may still have BLE data selected.
        // Check the control endpoint before issuing any image data command.
        if self.image_mode_check && self.get_transport_mode().await? != TransportMode::Usb {
            return Err(Error::ImageUsbRequired);
        }
        let cancel = CancellationToken::new();
        let guard = cancel.clone().drop_guard();
        let (ready, response) = oneshot::channel();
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

    /// # Errors
    /// Returns stream-slot, duplicate-subscription, or transport errors.
    /// Since: Odyssey Desktop 0.6.0.
    pub async fn stream(
        &self,
        stream_type: PacketType,
    ) -> Result<impl Stream<Item = PacketData> + Send + Sync + use<>> {
        let thread_state = self.live_state()?;
        let _control = thread_state.stream_control.lock().await;
        if thread_state.streams_active[stream_type].swap(true, Ordering::Relaxed) {
            return Err(Error::StreamOpen(stream_type));
        }
        // A subscription that fails below must not leave the type marked busy.
        let release_stream_type = || {
            thread_state.streams_active[stream_type].store(false, Ordering::Relaxed);
        };
        let (slot, receiver) = match self.get_stream_slot(STREAM_REPLY_BUFFER, stream_type) {
            Ok(reserved) => reserved,
            Err(e) => {
                release_stream_type();
                return Err(e);
            }
        };
        trace!(
            "Requesting stream: type={:?}, slot_id={}",
            stream_type, slot.id
        );
        let enable = Packet {
            id: slot.id,
            data: PacketData::StreamUpdate(StreamUpdate {
                packet_id: stream_type,
                action: StreamUpdateAction::Enable,
            }),
        };
        // Construct the guard before the cancellable send: dropping this
        // future must release both its slot and the stream-type reservation.
        let stream = PacketStream {
            slot: Some(slot),
            receiver: ReceiverStream::new(receiver),
            sender: self.transport.writer.clone(),
            stream_type,
        };
        self.transport
            .send(enable)
            .await
            .map_err(|_closed| Error::Closed)?;
        Ok(stream)
    }

    /// A stream narrowed to the one report type `extract` picks out.
    async fn stream_of<T>(
        &self,
        stream_type: PacketType,
        extract: fn(PacketData) -> Option<T>,
    ) -> Result<impl Stream<Item = T> + Send + Sync + use<T>> {
        Ok(self.stream(stream_type).await?.filter_map(extract))
    }

    /// # Errors
    /// Returns stream reservation or transport errors.
    /// Since: Odyssey Desktop 0.7.5.
    pub async fn stream_legacy_objects(
        &self,
    ) -> Result<impl Stream<Item = ObjectReport> + Send + Sync + use<>> {
        self.stream_of(
            PacketType::LegacyObjectReport(),
            PacketData::legacy_object_report,
        )
        .await
    }

    /// # Errors
    /// Returns stream reservation or transport errors.
    /// Since: Odyssey Desktop 0.7.5.
    pub async fn stream_legacy_combined_markers(
        &self,
    ) -> Result<impl Stream<Item = CombinedMarkersReport> + Send + Sync + use<>> {
        self.stream_of(
            PacketType::LegacyCombinedMarkersReport(),
            PacketData::legacy_combined_markers_report,
        )
        .await
    }

    /// # Errors
    /// Returns stream reservation or transport errors.
    /// Since: Odyssey Desktop 0.7.5.
    pub async fn stream_markers(
        &self,
    ) -> Result<impl Stream<Item = MarkersReport> + Send + Sync + use<>> {
        self.stream_of(PacketType::MarkersReport(), PacketData::markers_report)
            .await
    }

    /// # Errors
    /// Returns stream reservation or transport errors.
    /// Since: Odyssey Desktop 0.6.0.
    pub async fn stream_accel(
        &self,
    ) -> Result<impl Stream<Item = AccelReport> + Send + Sync + use<>> {
        self.stream_of(PacketType::AccelReport(), PacketData::accel_report)
            .await
    }

    /// Streams impact reports.
    ///
    /// # Errors
    /// Returns stream reservation or transport errors.
    /// Since: Odyssey Desktop 0.6.0.
    pub async fn stream_impact(
        &self,
    ) -> Result<impl Stream<Item = ImpactReport> + Send + Sync + use<>> {
        self.stream_of(PacketType::ImpactReport(), PacketData::impact_report)
            .await
    }

    /// Streams battery reports.
    ///
    /// # Errors
    /// Returns stream reservation or transport errors.
    /// Since: Odyssey Desktop 0.6.0.
    pub async fn stream_battery(
        &self,
    ) -> Result<impl Stream<Item = BatteryReport> + Send + Sync + use<>> {
        self.stream_of(PacketType::BatteryReport(), PacketData::battery_report)
            .await
    }

    /// Persists current settings to device flash.
    ///
    /// # Errors
    /// Returns transport-closed errors.
    /// Since: Odyssey Desktop 0.6.0.
    pub async fn flash_settings(&self) -> Result<()> {
        self.send_without_reply(PacketData::FlashSettings()).await
    }

    /// Stops firmware streaming and closes existing subscriptions. Generation
    /// checks keep old subscription guards from disabling their replacements.
    ///
    /// # Errors
    /// Returns closed-dispatcher or stream-disable errors.
    /// Since: Odyssey Desktop 0.6.0.
    pub async fn clear_all_streams(&self) -> Result<()> {
        let state = self.live_state()?;
        let _control = state.stream_control.lock().await;
        self.disable_all_streams().await?;
        state.clear_streams();
        Ok(())
    }

    /// Closes this link's subscriptions without telling the device, so dropping
    /// them sends no Disable. For a device whose subscriptions are shared with
    /// another link that keeps streaming: a Disable over this link would stop
    /// that link's reports too.
    ///
    /// Since: Odyssey Desktop 0.7.0.
    pub fn forget_streams(&self) {
        if let Some(state) = self.thread_state.upgrade() {
            state.clear_streams();
        }
    }
}

#[cfg(target_os = "linux")]
fn is_ble(transport: &PacketTransport) -> bool {
    transport.kind == super::packet_transport::LinkKind::Ble
}

#[cfg(not(target_os = "linux"))]
fn is_ble(_transport: &PacketTransport) -> bool {
    false
}

/// Hands `reply` to the request or stream waiting for its id.
fn deliver(
    state: &State,
    pairing_events: &mpsc::Sender<PairingOutcome>,
    dispatcher_id: u32,
    reply: Packet,
) {
    let id = reply.id;
    let pairing_result = match &reply.data {
        PacketData::DeviceControl(DeviceMsg::PairingResult(outcome)) => Some(outcome.clone()),
        _ => None,
    };
    match state.deliver(reply) {
        Delivery::Delivered => {
            debug!("Dispatcher: [ID:{dispatcher_id}] delivered packet id={id}");
        }
        Delivery::Unregistered | Delivery::LateReplyDropped if pairing_result.is_some() => {
            // A pairing result outlives the request that started
            // it, so no waiting slot claims it.
            if let Some(outcome) = pairing_result
                && pairing_events.try_send(outcome).is_err()
            {
                warn!("pairing result dropped: nobody is waiting for it");
            }
        }
        Delivery::Unregistered => {
            warn!("Packet received for unregistered slot {id}");
        }
        Delivery::LateReplyDropped => {
            debug!("Dispatcher: [ID:{dispatcher_id}] dropping late reply for abandoned slot {id}");
        }
        Delivery::Undeliverable(why) => {
            debug!("Dispatcher: [ID:{dispatcher_id}] dropped reply id={id}: {why:?}");
        }
    }
}

/// Delivers `reply`, first splitting the compact report forms into the single
/// dense reports that streams carry. The reports keep their id and order.
fn deliver_expanded(
    state: &State,
    pairing_events: &mpsc::Sender<PairingOutcome>,
    dispatcher_id: u32,
    reply: Packet,
) {
    let id = reply.id;
    let send = |data| deliver(state, pairing_events, dispatcher_id, Packet { id, data });
    match reply.data {
        PacketData::SparseMarkersReport(sparse) => match MarkersReport::try_from(sparse) {
            Ok(report) => send(PacketData::MarkersReport(report)),
            Err(error) => warn!("sparse marker report rejected: {error}"),
        },
        PacketData::AccelBatch(batch) => {
            for report in batch.reports.0 {
                send(PacketData::AccelReport(report));
            }
        }
        data => send(data),
    }
}

/// Routes every packet the device sends to the request or stream waiting for
/// its id, until the transport closes or `cancel` fires.
///
/// On exit, explicitly close every response channel, even if a setup/reset
/// operation still holds `state`. Pending requests fail immediately and no new
/// request can reserve an id on the dead link.
async fn run_dispatcher(
    state: Arc<State>,
    mut incoming: ReceiverStream<Packet>,
    pairing_events: mpsc::Sender<PairingOutcome>,
    cancel: CancellationToken,
) {
    use rand::Rng as _;
    let dispatcher_id: u32 = rand::thread_rng().r#gen();
    debug!("Dispatcher: [ID:{dispatcher_id}] task started");
    loop {
        tokio::select! {
            maybe_reply = incoming.next() => {
                // Transport closed (USB reader died, mux unregistered): stop
                // dispatching.
                let Some(reply) = maybe_reply else {
                    debug!("Dispatcher: [ID:{dispatcher_id}] transport closed, exiting");
                    break;
                };
                if let Some(sender) = state.image_sender(&reply) {
                    // Reassembly drains independently of the UI. Backpressure
                    // this bounded queue instead of corrupting a pixel frame by
                    // dropping one arbitrary chunk during a USB burst.
                    tokio::select! {
                        () = cancel.cancelled() => break,
                        _ = sender.send(reply.data) => {},
                    }
                    continue;
                }
                deliver_expanded(&state, &pairing_events, dispatcher_id, reply);
            }
            () = cancel.cancelled() => {
                debug!("Dispatcher: [ID:{dispatcher_id}] cancelled, exiting");
                break;
            }
        }
    }
    state.close();
    debug!("Dispatcher: [ID:{dispatcher_id}] task exits");
}
