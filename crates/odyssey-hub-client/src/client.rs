use futures::StreamExt as _;
use hyper_util::rt::TokioIo;
use interprocess::local_socket::tokio::prelude::LocalSocketStream;
#[cfg(not(windows))]
use interprocess::local_socket::traits::tokio::Stream as _;
use interprocess::local_socket::{
    GenericFilePath, GenericNamespaced, Name, NameType as _, ToFsName as _, ToNsName as _,
};
use odyssey_hub_common as common;
use odyssey_hub_common::config::ScreenId;
/// Re-exported by this client since: Unreleased.
pub use odyssey_hub_common::zero::ZeroOutcome;
use odyssey_hub_server_interface as proto;
use odyssey_hub_server_interface::internal_client::InternalClient;
use odyssey_hub_server_interface::service_client::ServiceClient;
use odyssey_hub_server_interface::{SOCKET_NAME, SOCKET_PATH};
use tonic::transport::{Channel, Endpoint, Uri};
use tower::service_fn;

pub use crate::error::{ClientError, FailureReason, RpcError};

/// Connection to the hub's local gRPC socket.
///
/// Clones share one connection and may be used concurrently. Device-specific
/// calls go through [`Client::device`].
///
/// Since: Odyssey Desktop 0.5.0 (earliest tagged release).
#[derive(Clone, Debug)]
pub struct Client {
    rpc: ServiceClient<Channel>,
    internal: InternalClient<Channel>,
}

/// A client for calls addressed to one device.
///
/// It holds the device's wire form. Clones share the [`Client`]'s connection.
///
/// Since: Odyssey Desktop 0.7.0.
#[derive(Clone, Debug)]
pub struct DeviceClient {
    rpc: ServiceClient<Channel>,
    device: proto::Device,
}

/// Keeps a screen's markers lit while it lives. See [`Client::hold_markers`].
///
/// Since: Unreleased.
#[derive(Debug)]
pub struct MarkerHold(tonic::Streaming<proto::EmptyReply>);

impl MarkerHold {
    /// Waits until the hub stops keeping the markers lit, for example because the connection to
    /// it is lost. To light them again, call [`Client::hold_markers`] again.
    ///
    /// Since: Unreleased.
    pub async fn ended(&mut self) {
        while let Ok(Some(_)) = self.0.message().await {}
    }
}

#[cfg(not(windows))]
async fn dial(name: Name<'static>) -> std::io::Result<LocalSocketStream> {
    LocalSocketStream::connect(name).await
}

/// A hub that is frozen leaves its pipe busy, and connecting by `name` waits for a busy pipe
/// forever. interprocess has a time limit only for connecting by path: it ignores the one in its
/// local socket options on Windows.
#[cfg(windows)]
async fn dial(_name: Name<'static>) -> std::io::Result<LocalSocketStream> {
    use interprocess::ConnectWaitMode;
    use interprocess::os::windows::named_pipe::local_socket::tokio::Stream;
    use interprocess::os::windows::named_pipe::pipe_mode::Bytes;
    use interprocess::os::windows::named_pipe::tokio::DuplexPipeStream;

    const ACCEPT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);

    let pipe = DuplexPipeStream::<Bytes>::connect_by_path_with_wait_mode(
        format!(r"\\.\pipe\{SOCKET_NAME}"),
        ConnectWaitMode::Timeout(ACCEPT_TIMEOUT),
    )
    .await?;
    Ok(Stream::from(pipe).into())
}

fn invalid_reply(message: &'static str) -> RpcError {
    tonic::Status::data_loss(message).into()
}

fn devices_from_reply(
    reply: proto::DeviceListReply,
) -> Result<Vec<common::device::Device>, RpcError> {
    reply
        .device_list
        .into_iter()
        .map(TryInto::try_into)
        .collect::<Result<_, _>>()
        .map_err(invalid_reply)
}

fn event_stream(
    stream: impl futures::Stream<Item = Result<proto::Event, tonic::Status>>,
) -> impl futures::Stream<Item = Result<common::events::Event, RpcError>> + Unpin {
    // Malformed events do not terminate the subscription.
    Box::pin(stream.filter_map(|item| async move {
        match item {
            Ok(event) => {
                if let Ok(event) = common::events::Event::try_from(event) {
                    Some(Ok(event))
                } else {
                    tracing::warn!("Ignoring malformed or unsupported hub event");
                    None
                }
            }
            Err(status) => Some(Err(RpcError::from(status))),
        }
    }))
}

impl Client {
    /// Connects to the hub on this machine.
    ///
    /// The connection is driven by a task on the Tokio runtime that is current
    /// when this is called. Once that runtime shuts down, every call on this
    /// client and its clones fails. Dropping a returned stream ends that
    /// subscription on the hub.
    ///
    /// # Errors
    ///
    /// Returns [`ClientError::Io`] if the socket name is invalid on this platform, or
    /// [`ClientError::Transport`] if no hub accepts the connection. On Windows, a hub that is
    /// running but frozen counts as such after a few seconds.
    ///
    /// Since: Odyssey Desktop 0.5.0 (earliest tagged release).
    pub async fn connect() -> Result<Self, ClientError> {
        let name = if GenericNamespaced::is_supported() {
            SOCKET_NAME.to_ns_name::<GenericNamespaced>()?
        } else {
            SOCKET_PATH.to_fs_name::<GenericFilePath>()?
        };

        // Connect eagerly rather than lazily: no RPC works without the socket. The
        // connector dials the local socket and ignores this URI.
        let channel = Endpoint::try_from("http://[::]:50051")?
            .connect_with_connector(service_fn(move |_: Uri| {
                let connection = dial(name.clone());
                async { connection.await.map(TokioIo::new) }
            }))
            .await?;

        Ok(Self::over(channel))
    }

    pub(crate) fn over(channel: Channel) -> Self {
        Self {
            rpc: ServiceClient::new(channel.clone()),
            internal: InternalClient::new(channel),
        }
    }

    /// Returns a client for calls addressed to `device`.
    ///
    /// Since: Odyssey Desktop 0.7.0.
    pub fn device(&self, device: common::device::Device) -> DeviceClient {
        DeviceClient {
            rpc: self.rpc.clone(),
            device: device.into(),
        }
    }

    /// Returns the devices connected to the hub.
    ///
    /// # Errors
    ///
    /// Returns an error if the hub RPC fails.
    ///
    /// Since: Odyssey Desktop 0.5.0 (earliest tagged release).
    pub async fn get_device_list(&self) -> Result<Vec<common::device::Device>, ClientError> {
        let reply = self
            .rpc
            .clone()
            .get_device_list(proto::DeviceListRequest {})
            .await?
            .into_inner();
        Ok(devices_from_reply(reply)?)
    }

    /// Brings the Odyssey Desktop window to the front.
    ///
    /// # Errors
    ///
    /// Returns an error if the hub RPC fails.
    ///
    /// Since: Odyssey Desktop 0.5.0 (earliest tagged release).
    pub async fn bring_to_front(&self) -> Result<(), ClientError> {
        self.internal
            .clone()
            .bring_to_front(proto::EmptyRequest {})
            .await?;
        Ok(())
    }

    /// Streams the device list, once at the start and again after every change.
    ///
    /// # Errors
    ///
    /// Returns an error if the subscription request fails.
    ///
    /// Since: Odyssey Desktop 0.5.0 (earliest tagged release).
    pub async fn subscribe_device_list(
        &self,
    ) -> Result<
        impl futures::Stream<Item = Result<Vec<common::device::Device>, RpcError>> + use<>,
        ClientError,
    > {
        let stream = self
            .rpc
            .clone()
            .subscribe_device_list(proto::SubscribeDeviceListRequest {})
            .await?
            .into_inner();

        Ok(stream.map(|item| item.map_err(RpcError::from).and_then(devices_from_reply)))
    }

    /// Returns every configured accessory with its settings and whether it is connected.
    ///
    /// # Errors
    ///
    /// Returns an error if the hub RPC fails or the reply is malformed.
    ///
    /// Since: Odyssey Desktop 0.5.0 (earliest tagged release).
    pub async fn get_accessory_map(&self) -> Result<common::accessory::AccessoryMap, ClientError> {
        let reply = self
            .rpc
            .clone()
            .get_accessory_map(proto::AccessoryMapRequest {})
            .await?
            .into_inner();
        Ok(reply.try_into().map_err(invalid_reply)?)
    }

    /// Streams the accessory map, once at the start and again after every change.
    ///
    /// # Errors
    ///
    /// Returns an error if the subscription request fails.
    ///
    /// Since: Odyssey Desktop 0.5.0 (earliest tagged release).
    pub async fn subscribe_accessory_map(
        &self,
    ) -> Result<
        impl futures::Stream<Item = Result<common::accessory::AccessoryMap, RpcError>> + use<>,
        ClientError,
    > {
        let stream = self
            .rpc
            .clone()
            .subscribe_accessory_map(proto::SubscribeAccessoryMapRequest {})
            .await?
            .into_inner();

        Ok(stream.map(|item| {
            item.map_err(RpcError::from)
                .and_then(|reply| reply.try_into().map_err(invalid_reply))
        }))
    }

    /// Returns the radios the hub can use for accessories, with their connections and nearby
    /// accessories.
    ///
    /// # Errors
    ///
    /// Returns an error if the hub RPC fails or the reply is malformed.
    ///
    /// Since: Odyssey Desktop 0.7.4.
    pub async fn get_accessory_radios(
        &self,
    ) -> Result<Vec<common::accessory::AccessoryRadioInfo>, ClientError> {
        let reply = self
            .internal
            .clone()
            .get_accessory_radios(proto::EmptyRequest {})
            .await?
            .into_inner();
        Ok(reply.try_into().map_err(invalid_reply)?)
    }

    /// Streams the accessory radio list, once at the start and again after every change.
    ///
    /// # Errors
    ///
    /// Returns an error if the subscription request fails.
    ///
    /// Since: Odyssey Desktop 0.7.4.
    pub async fn subscribe_accessory_radios(
        &self,
    ) -> Result<
        impl futures::Stream<Item = Result<Vec<common::accessory::AccessoryRadioInfo>, RpcError>>
        + use<>,
        ClientError,
    > {
        let stream = self
            .internal
            .clone()
            .subscribe_accessory_radios(proto::EmptyRequest {})
            .await?
            .into_inner();
        Ok(stream.map(|item| {
            item.map_err(RpcError::from)
                .and_then(|reply| reply.try_into().map_err(invalid_reply))
        }))
    }

    /// Enrolls the accessory securely on the selected radio, then saves it. One that is paired
    /// again keeps what it belongs to.
    ///
    /// # Errors
    ///
    /// Returns an error if the hub RPC fails.
    ///
    /// Since: Odyssey Desktop 0.7.4.
    pub async fn enroll_accessory(
        &self,
        address: [u8; 6],
        accessory: common::accessory::NewAccessory,
    ) -> Result<(), ClientError> {
        self.internal
            .clone()
            .enroll_accessory(proto::EnrollAccessoryRequest::from((address, accessory)))
            .await?;
        Ok(())
    }

    /// Briefly connects to a configured marker board and sets its mode back to Auto.
    ///
    /// # Errors
    ///
    /// Returns an error if the hub RPC fails.
    ///
    /// Since: Odyssey Desktop 0.7.4.
    pub async fn reset_marker_mode(&self, address: [u8; 6]) -> Result<(), ClientError> {
        self.internal
            .clone()
            .reset_marker_mode(proto::ResetMarkerModeRequest::from(address))
            .await?;
        Ok(())
    }

    /// Streams hub events and requests marker illumination until this stream is dropped.
    ///
    /// # Errors
    ///
    /// Returns an error if the subscription request fails.
    ///
    /// Since: Odyssey Desktop 0.5.0 (earliest tagged release).
    pub async fn subscribe_events(
        &self,
    ) -> Result<
        impl futures::Stream<Item = Result<common::events::Event, RpcError>> + Unpin + use<>,
        ClientError,
    > {
        self.subscribe_events_with_demand(false, None).await
    }

    /// Streams hub events without requesting marker illumination.
    ///
    /// # Errors
    ///
    /// Returns an error if the subscription request fails.
    ///
    /// Since: Odyssey Desktop 0.7.4.
    pub async fn subscribe_events_passive(
        &self,
    ) -> Result<
        impl futures::Stream<Item = Result<common::events::Event, RpcError>> + Unpin + use<>,
        ClientError,
    > {
        self.subscribe_events_with_demand(true, None).await
    }

    /// Streams hub events and requests marker illumination for screen `screen_id` only.
    ///
    /// Events for every screen still arrive.
    ///
    /// # Errors
    ///
    /// Returns an error if the screen ID is out of range or the subscription request fails.
    ///
    /// Since: Odyssey Desktop 0.7.4.
    pub async fn subscribe_events_for_screen(
        &self,
        screen_id: ScreenId,
    ) -> Result<
        impl futures::Stream<Item = Result<common::events::Event, RpcError>> + Unpin + use<>,
        ClientError,
    > {
        if !screen_id.is_tracked() {
            return Err(tonic::Status::invalid_argument("screen id out of range").into());
        }
        self.subscribe_events_with_demand(false, Some(screen_id))
            .await
    }

    /// Keeps the markers of one screen lit until the returned hold is dropped.
    ///
    /// # Errors
    /// Returns an error if the screen ID is out of range or the hub RPC fails.
    /// Since: Unreleased.
    pub async fn hold_markers(&self, screen_id: ScreenId) -> Result<MarkerHold, ClientError> {
        let stream = self
            .rpc
            .clone()
            .hold_markers(proto::HoldMarkersRequest {
                screen_id: u32::from(screen_id),
            })
            .await?
            .into_inner();
        Ok(MarkerHold(stream))
    }

    async fn subscribe_events_with_demand(
        &self,
        passive_tracking: bool,
        screen_id: Option<ScreenId>,
    ) -> Result<
        impl futures::Stream<Item = Result<common::events::Event, RpcError>> + Unpin + use<>,
        ClientError,
    > {
        let stream = self
            .rpc
            .clone()
            .subscribe_events(proto::SubscribeEventsRequest {
                passive_tracking,
                screen_id: screen_id.map(u32::from),
            })
            .await?
            .into_inner();

        Ok(event_stream(stream))
    }

    /// Returns the corners of screen `id`, in meters, from its calibration.
    ///
    /// # Errors
    ///
    /// Returns an error if the hub RPC fails, screen `id` is not calibrated, or the reply is
    /// malformed.
    ///
    /// Since: Odyssey Desktop 0.5.0 (earliest tagged release).
    pub async fn get_screen_info_by_id(
        &self,
        id: ScreenId,
    ) -> Result<common::ScreenInfo, ClientError> {
        let reply = self
            .rpc
            .clone()
            .get_screen_info_by_id(proto::ScreenInfoByIdRequest { id: id.into() })
            .await?
            .into_inner();
        Ok(reply.try_into().map_err(invalid_reply)?)
    }

    /// Returns every calibrated screen, by ID, with its corners in meters.
    ///
    /// # Errors
    ///
    /// Returns an error if the hub RPC fails or the reply is malformed. A hub from before this call
    /// fails it with [`FailureReason::HubTooOld`].
    ///
    /// Since: Unreleased.
    pub async fn get_screen_list(&self) -> Result<Vec<common::ScreenInfo>, ClientError> {
        let reply = self
            .rpc
            .clone()
            .get_screen_list(proto::ScreenListRequest {})
            .await?
            .into_inner();
        Ok(reply.try_into().map_err(invalid_reply)?)
    }

    /// Streams the list of calibrated screens, once at the start and again after every
    /// calibration. A calibration can leave the corners as they were.
    ///
    /// # Errors
    ///
    /// Returns an error if the subscription request fails. A hub from before this call fails
    /// it with [`FailureReason::HubTooOld`].
    ///
    /// Since: Unreleased.
    pub async fn subscribe_screen_list(
        &self,
    ) -> Result<
        impl futures::Stream<Item = Result<Vec<common::ScreenInfo>, RpcError>> + use<>,
        ClientError,
    > {
        let stream = self
            .rpc
            .clone()
            .subscribe_screen_list(proto::SubscribeScreenListRequest {})
            .await?
            .into_inner();
        Ok(stream.map(|item| {
            item.map_err(RpcError::from)
                .and_then(|reply| reply.try_into().map_err(invalid_reply))
        }))
    }

    /// Forgets a paired accessory.
    ///
    /// # Errors
    ///
    /// Returns an error if the accessory isn't paired, or the hub RPC fails.
    ///
    /// Since: Unreleased.
    pub async fn forget_accessory(&self, address: [u8; 6]) -> Result<(), ClientError> {
        self.rpc
            .clone()
            .forget_accessory(proto::ForgetAccessoryRequest::from(address))
            .await?;
        Ok(())
    }

    /// Has a paired accessory belong to `assignment`, or to nothing.
    ///
    /// # Errors
    ///
    /// Returns an error if the accessory isn't paired, its type doesn't go with `assignment`, or the
    /// hub RPC fails.
    ///
    /// Since: Unreleased.
    pub async fn assign_accessory(
        &self,
        address: [u8; 6],
        assignment: Option<common::accessory::AccessoryAssignment>,
    ) -> Result<(), ClientError> {
        self.rpc
            .clone()
            .assign_accessory(proto::AssignAccessoryRequest::from((address, assignment)))
            .await?;
        Ok(())
    }

    /// Replaces the saved accessory settings with `map` and applies them.
    ///
    /// A change that another app made since you read the map is lost. To change one accessory, use
    /// [`Self::assign_accessory`] or [`Self::forget_accessory`].
    ///
    /// # Errors
    ///
    /// Returns an error if the hub RPC fails.
    ///
    /// Since: Odyssey Desktop 0.5.0 (earliest tagged release).
    pub async fn update_accessory_info_map(
        &self,
        map: common::accessory::AccessoryInfoMap,
    ) -> Result<(), ClientError> {
        self.rpc
            .clone()
            .update_accessory_info_map(proto::AccessoryInfoMap::from(map))
            .await?;
        Ok(())
    }
}

impl DeviceClient {
    /// Sends `data` to the device under vendor tag `tag`.
    ///
    /// # Errors
    ///
    /// Returns an error if the hub RPC fails, including when `tag` is outside `0x81..=0xFE` or
    /// `data` is too long.
    ///
    /// Since: Odyssey Desktop 0.7.0.
    pub async fn write_vendor(&self, tag: u8, data: Vec<u8>) -> Result<(), ClientError> {
        self.rpc
            .clone()
            .write_vendor(proto::WriteVendorRequest {
                device: Some(self.device.clone()),
                tag: tag.into(),
                data,
            })
            .await?;
        Ok(())
    }

    /// Reads one sensor register on the device.
    ///
    /// # Errors
    ///
    /// Returns an error if the hub RPC fails or the register value in the reply does not fit
    /// in a `u8`.
    ///
    /// Since: Odyssey Desktop 0.7.0.
    pub async fn read_register(&self, port: u8, bank: u8, address: u8) -> Result<u8, ClientError> {
        let reply = self
            .rpc
            .clone()
            .read_register(proto::ReadRegisterRequest {
                device: Some(self.device.clone()),
                port: u32::from(port),
                bank: u32::from(bank),
                address: u32::from(address),
            })
            .await?
            .into_inner();
        Ok(u8::try_from(reply.data)
            .map_err(|_conversion_error| invalid_reply("register reply exceeds u8"))?)
    }

    /// Writes one sensor register on the device.
    ///
    /// # Errors
    ///
    /// Returns an error if the hub RPC fails.
    ///
    /// Since: Odyssey Desktop 0.7.0.
    pub async fn write_register(
        &self,
        port: u8,
        bank: u8,
        address: u8,
        data: u8,
    ) -> Result<(), ClientError> {
        self.rpc
            .clone()
            .write_register(proto::WriteRegisterRequest {
                device: Some(self.device.clone()),
                port: u32::from(port),
                bank: u32::from(bank),
                address: u32::from(address),
                data: u32::from(data),
            })
            .await?;
        Ok(())
    }

    /// Saves the device's current settings to its flash memory.
    ///
    /// # Errors
    ///
    /// Returns an error if the hub RPC fails.
    ///
    /// Since: Odyssey Desktop 0.7.0.
    pub async fn flash_settings(&self) -> Result<(), ClientError> {
        self.rpc
            .clone()
            .flash_settings(proto::FlashSettingsRequest {
                device: Some(self.device.clone()),
            })
            .await?;
        Ok(())
    }

    /// Restores the device's saved zero, or removes its zero if none is saved.
    ///
    /// Every client also gets a `ZeroResult` event.
    ///
    /// # Errors
    ///
    /// Returns an error if the hub RPC fails.
    ///
    /// Since: Odyssey Desktop 0.7.0.
    pub async fn reset_zero(&self) -> Result<ZeroOutcome, ClientError> {
        let reply = self.rpc.clone().reset_zero(self.device.clone()).await?;
        Ok(reply.into_inner().into())
    }

    /// Zeroes the device on `target` and keeps its sight offset, which the user may have measured.
    ///
    /// With `tracking_event`, the hub uses that event's pose. With `None`, it uses the device's
    /// current tracking. Every client also gets a `ZeroResult` event.
    ///
    /// # Errors
    ///
    /// Returns an error if the hub RPC fails. Odyssey Desktop 0.7.5 and older can't keep the sight
    /// offset, and fail it with [`FailureReason::HubTooOld`].
    ///
    /// Since: Unreleased.
    pub async fn rezero(
        &self,
        target: proto::Vector2,
        tracking_event: Option<common::events::TrackingEvent>,
    ) -> Result<ZeroOutcome, ClientError> {
        let answer = self.send_zero(None, target, tracking_event).await;
        Ok(answer.map_err(RpcError::from_rezero)?)
    }

    /// Zeroes the device so that its aimpoint lands on `target`.
    ///
    /// `translation` is where the sight line starts relative to the tracker, in meters. With
    /// `tracking_event`, the hub uses that event's pose. With `None`, it uses the device's current
    /// tracking. Every client also gets a `ZeroResult` event.
    ///
    /// # Errors
    ///
    /// Returns an error if the hub RPC fails.
    ///
    /// Since: Odyssey Desktop 0.7.0.
    pub async fn zero(
        &self,
        translation: proto::Vector3,
        target: proto::Vector2,
        tracking_event: Option<common::events::TrackingEvent>,
    ) -> Result<ZeroOutcome, ClientError> {
        let answer = self.send_zero(Some(translation), target, tracking_event);
        Ok(answer.await?)
    }

    async fn send_zero(
        &self,
        translation: Option<proto::Vector3>,
        target: proto::Vector2,
        tracking_event: Option<common::events::TrackingEvent>,
    ) -> Result<ZeroOutcome, tonic::Status> {
        let request = proto::ZeroRequest {
            device: Some(self.device.clone()),
            translation,
            target: Some(target),
            tracking_event: tracking_event.map(Into::into),
        };
        let reply = self.rpc.clone().zero(request).await?;
        Ok(reply.into_inner().into())
    }

    /// Saves the device's current zero so that it survives restarts.
    ///
    /// Every client also gets a `SaveZeroResult` event.
    ///
    /// # Errors
    ///
    /// Returns an error if the hub RPC fails.
    ///
    /// Since: Odyssey Desktop 0.7.0.
    pub async fn save_zero(&self) -> Result<ZeroOutcome, ClientError> {
        let reply = self.rpc.clone().save_zero(self.device.clone()).await?;
        Ok(reply.into_inner().into())
    }

    /// Removes the device's current zero. The saved zero stays until the next
    /// [`save_zero`](Self::save_zero).
    ///
    /// Every client also gets a `ZeroResult` event.
    ///
    /// # Errors
    ///
    /// Returns an error if the hub RPC fails.
    ///
    /// Since: Odyssey Desktop 0.7.0.
    pub async fn clear_zero(&self) -> Result<ZeroOutcome, ClientError> {
        let reply = self.rpc.clone().clear_zero(self.device.clone()).await?;
        Ok(reply.into_inner().into())
    }

    /// Sets the device's shot delay back to the default and returns it, in milliseconds.
    ///
    /// # Errors
    ///
    /// Returns an error if the hub RPC fails or the value in the reply does not fit in a `u16`.
    ///
    /// Since: Odyssey Desktop 0.7.0.
    pub async fn reset_shot_delay(&self) -> Result<u16, ClientError> {
        let reply = self
            .rpc
            .clone()
            .reset_shot_delay(self.device.clone())
            .await?
            .into_inner();
        Ok(u16::try_from(reply.delay_ms)
            .map_err(|_conversion_error| invalid_reply("shot delay reply exceeds u16"))?)
    }

    /// Returns the device's shot delay, in milliseconds.
    ///
    /// # Errors
    ///
    /// Returns an error if the hub RPC fails or the value in the reply does not fit in a `u16`.
    ///
    /// Since: Odyssey Desktop 0.7.0.
    pub async fn get_shot_delay(&self) -> Result<u16, ClientError> {
        let reply = self
            .rpc
            .clone()
            .get_shot_delay(self.device.clone())
            .await?
            .into_inner();
        Ok(u16::try_from(reply.delay_ms)
            .map_err(|_conversion_error| invalid_reply("shot delay reply exceeds u16"))?)
    }

    /// Sets the device's shot delay to `delay_ms` milliseconds.
    ///
    /// To keep it after a restart, call [`save_shot_delay`](Self::save_shot_delay).
    ///
    /// # Errors
    ///
    /// Returns an error if the hub RPC fails.
    ///
    /// Since: Odyssey Desktop 0.7.0.
    pub async fn set_shot_delay(&self, delay_ms: u16) -> Result<(), ClientError> {
        self.rpc
            .clone()
            .set_shot_delay(proto::SetShotDelayRequest {
                device: Some(self.device.clone()),
                delay_ms: delay_ms.into(),
            })
            .await?;
        Ok(())
    }

    /// Streams the device's shot delay, once at the start and again after every change.
    ///
    /// # Errors
    ///
    /// Returns an error if the subscription request fails. Stream items may contain RPC errors.
    ///
    /// Since: Odyssey Desktop 0.7.0.
    pub async fn subscribe_shot_delay(
        &self,
    ) -> Result<impl futures::Stream<Item = Result<u16, RpcError>> + use<>, ClientError> {
        let stream = self
            .rpc
            .clone()
            .subscribe_shot_delay(proto::SubscribeShotDelayRequest {
                device: Some(self.device.clone()),
            })
            .await?
            .into_inner();
        Ok(stream.map(|item| {
            item.map_err(RpcError::from).and_then(|reply| {
                u16::try_from(reply.delay_ms)
                    .map_err(|_conversion_error| invalid_reply("shot delay reply exceeds u16"))
            })
        }))
    }

    /// Saves the device's current shot delay so that it survives restarts.
    ///
    /// # Errors
    ///
    /// Returns an error if the hub RPC fails.
    ///
    /// Since: Odyssey Desktop 0.7.0.
    pub async fn save_shot_delay(&self) -> Result<(), ClientError> {
        self.rpc
            .clone()
            .save_shot_delay(self.device.clone())
            .await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use tonic::codec::Codec as _;
    use tonic_prost::ProstCodec;

    use super::*;

    #[tokio::test]
    async fn a_marker_hold_ends_with_its_stream() {
        let mut hold = MarkerHold(tonic::Streaming::new_request(
            ProstCodec::<proto::EmptyReply, proto::EmptyReply>::default().decoder(),
            tonic::body::Body::empty(),
            None,
            None,
        ));
        tokio::time::timeout(std::time::Duration::from_secs(5), hold.ended())
            .await
            .expect("the hub closed the stream");
    }

    #[tokio::test]
    async fn malformed_events_are_skipped_without_losing_subsequent_events_or_rpc_errors() {
        let valid = proto::Event {
            event_oneof: Some(proto::event::EventOneof::Device(proto::DeviceEvent {
                device: Some(proto::Device {
                    uuid: vec![0; 6],
                    ..proto::Device::default()
                }),
                device_event_oneof: Some(proto::device_event::DeviceEventOneof::Impact(
                    proto::device_event::ImpactEvent { timestamp: 42 },
                )),
            })),
        };
        // An event kind added after this client decodes without its `oneof`.
        let added_later = proto::Event {
            event_oneof: Some(proto::event::EventOneof::Device(proto::DeviceEvent {
                device: Some(proto::Device {
                    uuid: vec![0; 6],
                    ..proto::Device::default()
                }),
                device_event_oneof: None,
            })),
        };
        let mut events = event_stream(futures::stream::iter([
            Ok(proto::Event::default()),
            Ok(added_later),
            Ok(valid),
            Err(tonic::Status::unavailable("peer disconnected")),
        ]));
        let event = events
            .next()
            .await
            .expect("impact event")
            .expect("valid event");
        assert!(matches!(
            event,
            common::events::Event::DeviceEvent(common::events::DeviceEvent(
                _,
                common::events::DeviceEventKind::ImpactEvent(common::events::ImpactEvent {
                    timestamp: 42
                })
            ))
        ));
        let status = events
            .next()
            .await
            .expect("RPC error")
            .expect_err("error must not be skipped")
            .into_status();
        assert_eq!(status.code(), tonic::Code::Unavailable);
        assert!(events.next().await.is_none());
    }
}
