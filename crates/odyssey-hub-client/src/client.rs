use futures::StreamExt as _;
use hyper_util::rt::TokioIo;
use interprocess::local_socket::tokio::prelude::LocalSocketStream;
#[cfg(not(windows))]
use interprocess::local_socket::traits::tokio::Stream as _;
use interprocess::local_socket::{
    GenericFilePath, GenericNamespaced, Name, NameType as _, ToFsName as _, ToNsName as _,
};
use odyssey_hub_common as common;
use odyssey_hub_common::accessory::MarkerUpdateStep;
use odyssey_hub_common::config::{
    ExposureMode, ScreenExposurePreset, ScreenGroupChange, ScreenGroupId, ScreenId,
};
use odyssey_hub_common::screens::{ScreenGroupChanged, ScreenGroupList, TrackerScreens};
/// Re-exported by this client since: Unreleased.
pub use odyssey_hub_common::zero::ZeroOutcome;
use odyssey_hub_server_interface as proto;
use odyssey_hub_server_interface::internal_client::InternalClient;
use odyssey_hub_server_interface::service_client::ServiceClient;
/// Re-exported by this client since: Unreleased.
pub use odyssey_hub_server_interface::{DonglePairing, SystemPairingResult};
use odyssey_hub_server_interface::{SOCKET_NAME, SOCKET_PATH};
use tonic::transport::{Channel, Endpoint, Uri};
use tower::service_fn;

pub use crate::dongle::{BondedTracker, DongleInfo, DongleState};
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
    internal: InternalClient<Channel>,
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

/// One stored BLE bond of a unit.
///
/// Since: Unreleased.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Bond {
    /// Identity address of the bonded host, in little-endian order as sent over the air.
    pub bd_addr: [u8; 6],
    /// Whether this host currently holds the unit's BLE link.
    pub connected: bool,
    /// Whether the bonded host is the Bluetooth adapter of the computer running the hub.
    pub this_computer: bool,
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

/// Image frames whose device lease is renewed from `poll_next`, so renewals stop
/// when the consumer stops polling, not merely when the process exits.
struct LeasedImages<S> {
    frames: S,
    renewals: futures::channel::mpsc::Sender<proto::StreamImagesRequest>,
    interval: tokio::time::Interval,
}

impl<S: futures::Stream + Unpin> futures::Stream for LeasedImages<S> {
    type Item = S::Item;

    fn poll_next(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<S::Item>> {
        while self.interval.poll_tick(cx).is_ready() {
            // Full means a renewal is already queued.
            let _ = self
                .renewals
                .try_send(proto::StreamImagesRequest::default());
        }
        self.frames.poll_next_unpin(cx)
    }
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
            internal: self.internal.clone(),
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

    /// Streams every screen group and calibrated screen, once at the start and again after every
    /// change. Unlike [`DeviceClient::subscribe_tracker_screens`], it needs no tracker.
    ///
    /// # Errors
    ///
    /// Returns an error if the subscription request fails.
    ///
    /// Since: Unreleased.
    pub async fn subscribe_screen_group_list(
        &self,
    ) -> Result<
        impl futures::Stream<Item = Result<ScreenGroupList, RpcError>> + Unpin + use<>,
        RpcError,
    > {
        let stream = self
            .internal
            .clone()
            .subscribe_screen_group_list(proto::EmptyRequest {})
            .await?
            .into_inner();
        Ok(stream.map(|item| {
            item.map_err(RpcError::from)
                .and_then(|reply| reply.try_into().map_err(invalid_reply))
        }))
    }

    /// Moves every tracker to `group`, connected or not. New trackers start there too.
    ///
    /// # Errors
    ///
    /// Returns an error if the group doesn't exist or has no screen, or the hub can't save the
    /// groups. The reply says when a connected tracker didn't follow.
    ///
    /// Since: Unreleased.
    pub async fn move_all_trackers(
        &self,
        group: ScreenGroupId,
    ) -> Result<ScreenGroupChanged, RpcError> {
        let reply = self
            .internal
            .clone()
            .move_all_trackers(proto::MoveAllTrackersRequest {
                group: group.into(),
            })
            .await?;
        Ok(reply.into_inner().into())
    }

    /// Sets the exposure and gain of every tracker that takes them from this group, now or when it
    /// next connects.
    ///
    /// # Errors
    ///
    /// Returns an error if the group doesn't exist, the values are out of range, the hub can't
    /// save the groups, or a connected tracker didn't change.
    ///
    /// Since: Unreleased.
    pub async fn set_group_exposure(
        &self,
        group: ScreenGroupId,
        preset: ScreenExposurePreset,
    ) -> Result<(), RpcError> {
        self.internal
            .clone()
            .set_group_exposure(proto::SetGroupExposureRequest {
                group: group.into(),
                preset: Some(preset.into()),
            })
            .await?;
        Ok(())
    }

    /// Moves some trackers to a screen group. The others stay, and none has to be connected.
    ///
    /// # Errors
    ///
    /// Returns an error if `trackers` is empty, the group doesn't exist or has no screen, or the
    /// hub can't save the groups. The reply says when a connected tracker didn't follow.
    ///
    /// Since: Unreleased.
    pub async fn move_trackers(
        &self,
        trackers: &[[u8; 6]],
        group: ScreenGroupId,
    ) -> Result<ScreenGroupChanged, RpcError> {
        let reply = self
            .internal
            .clone()
            .move_trackers(proto::MoveTrackersRequest {
                trackers: trackers.iter().map(|uuid| uuid.to_vec()).collect(),
                group: group.into(),
            })
            .await?;
        Ok(reply.into_inner().into())
    }

    /// Has some trackers use only `screens`, connected or not. With no screens, they use every
    /// screen of their group again.
    ///
    /// # Errors
    ///
    /// Returns an error if `trackers` is empty, a screen isn't calibrated, a tracker can't use the
    /// screens together, or the hub can't save the groups. The reply says when a connected tracker
    /// didn't follow.
    ///
    /// Since: Unreleased.
    pub async fn choose_screens(
        &self,
        trackers: &[[u8; 6]],
        screens: &[ScreenId],
    ) -> Result<ScreenGroupChanged, RpcError> {
        let reply = self
            .internal
            .clone()
            .choose_screens(proto::ChooseScreensRequest {
                trackers: trackers.iter().map(|uuid| uuid.to_vec()).collect(),
                screen_ids: screens.iter().copied().map(u32::from).collect(),
            })
            .await?;
        Ok(reply.into_inner().into())
    }

    /// Lets the hub decide again where the screens of a group go that someone made. Its trackers
    /// stay on its first screen.
    ///
    /// # Errors
    ///
    /// Returns an error if nobody made the group, it is gone, or the hub can't save the groups.
    ///
    /// Since: Unreleased.
    pub async fn remove_screen_group(
        &self,
        id: ScreenGroupId,
    ) -> Result<ScreenGroupChanged, RpcError> {
        let reply = self
            .internal
            .clone()
            .remove_screen_group(proto::RemoveScreenGroupRequest { id: id.into() })
            .await?;
        Ok(reply.into_inner().into())
    }

    /// Undoes a change to the screen groups. `change` comes from the reply to it.
    ///
    /// # Errors
    ///
    /// Returns an error if it isn't the last change, a screen or tracker moved since, the hub can't
    /// save the groups, or a connected tracker didn't follow.
    ///
    /// Since: Unreleased.
    pub async fn undo_screen_group_change(
        &self,
        change: ScreenGroupChange,
    ) -> Result<(), RpcError> {
        self.internal
            .clone()
            .undo_screen_group_change(proto::UndoScreenGroupChangeRequest {
                change: change.into(),
            })
            .await?;
        Ok(())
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
    /// Updates a configured marker board over its selected Bluetooth radio. The stream ends with
    /// [`MarkerUpdateStep::Installed`], [`MarkerUpdateStep::AlreadyCurrent`] or an error. The
    /// update goes on when the stream is dropped.
    ///
    /// # Errors
    ///
    /// Returns an error if the request fails, for example because the board isn't paired.
    pub async fn update_marker_ota(
        &self,
        address: [u8; 6],
        desktop_version: &str,
    ) -> Result<impl futures::Stream<Item = Result<MarkerUpdateStep, RpcError>> + use<>, ClientError>
    {
        let request = proto::MarkerOtaRequest::from((address, desktop_version.to_owned()));
        let steps = self
            .internal
            .clone()
            .update_marker_ota(request)
            .await?
            .into_inner();
        Ok(steps.map(|step| {
            step.map_err(RpcError::from)
                .and_then(|step| step.try_into().map_err(invalid_reply))
        }))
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

    /// Streams the dongle list, once at the start and again after every change.
    ///
    /// # Errors
    ///
    /// Returns an error if the subscription request fails.
    ///
    /// Since: Odyssey Desktop 0.5.0 (earliest tagged release).
    pub async fn subscribe_dongle_list(
        &self,
    ) -> Result<impl futures::Stream<Item = Result<Vec<DongleInfo>, RpcError>> + use<>, ClientError>
    {
        let stream = self
            .internal
            .clone()
            .subscribe_dongle_list(proto::SubscribeDongleListRequest {})
            .await?
            .into_inner();

        Ok(stream.map(|item| {
            item.map_err(RpcError::from).and_then(|reply| {
                reply
                    .dongle_list
                    .into_iter()
                    .map(DongleInfo::try_from)
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(invalid_reply)
            })
        }))
    }

    /// Puts dongle `dongle_id` in pairing mode for `timeout_ms` milliseconds.
    ///
    /// # Errors
    ///
    /// Returns an error if the hub RPC fails.
    ///
    /// Since: Odyssey Desktop 0.5.0 (earliest tagged release).
    pub async fn start_dongle_pairing(
        &self,
        dongle_id: String,
        timeout_ms: u32,
    ) -> Result<(), ClientError> {
        self.internal
            .clone()
            .start_dongle_pairing(proto::StartDonglePairingRequest {
                dongle_id,
                timeout_ms,
            })
            .await?;
        Ok(())
    }

    /// Cancels pairing mode on dongle `dongle_id`.
    ///
    /// # Errors
    ///
    /// Returns an error if the hub RPC fails.
    ///
    /// Since: Odyssey Desktop 0.5.0 (earliest tagged release).
    pub async fn cancel_dongle_pairing(&self, dongle_id: String) -> Result<(), ClientError> {
        self.internal
            .clone()
            .cancel_dongle_pairing(proto::CancelDonglePairingRequest { dongle_id })
            .await?;
        Ok(())
    }

    /// Removes every bond stored on dongle `dongle_id`.
    ///
    /// # Errors
    ///
    /// Returns an error if the hub RPC fails.
    ///
    /// Since: Odyssey Desktop 0.5.0 (earliest tagged release).
    pub async fn clear_dongle_bonds(&self, dongle_id: String) -> Result<(), ClientError> {
        self.internal
            .clone()
            .clear_dongle_bonds(proto::ClearDongleBondsRequest { dongle_id })
            .await?;
        Ok(())
    }
}

impl DeviceClient {
    /// Streams one USB camera in native image coordinates.
    ///
    /// Acquisition and backpressure can lower the requested FPS. Image-only firmware
    /// supplies no object samples and pauses optical tracking. Only one consumer can
    /// own a physical unit at a time. Dropping this stream ends capture.
    /// Polling the stream renews the device's capture lease. A consumer that stops
    /// polling for [`IMAGE_LEASE_TIMEOUT_MS`](odyssey_protocol::image::IMAGE_LEASE_TIMEOUT_MS)
    /// loses the session. Modern devices then restore tracking on their own, while legacy
    /// devices must be rebooted or reconnected.
    /// Frames never appear in the general event stream.
    ///
    /// # Errors
    ///
    /// Returns an error if the hub RPC fails to start the image stream.
    ///
    /// # Panics
    ///
    /// Panics only if the newly created renewal channel cannot accept its first request.
    ///
    /// Since: Odyssey Desktop 0.7.0.
    pub async fn stream_images(
        &self,
        config: odyssey_protocol::image::ImageStreamConfig,
    ) -> Result<
        impl futures::Stream<Item = Result<odyssey_protocol::image::ImageFrame, RpcError>>
        + Unpin
        + Send
        + use<>,
        ClientError,
    > {
        let (mut renewals, requests) = futures::channel::mpsc::channel(1);
        renewals
            .try_send(proto::StreamImagesRequest {
                device: Some(self.device.clone()),
                camera: proto::camera_to_wire(config.camera),
                fps: config.fps.into(),
            })
            .expect("a new channel has room for its first message");
        let stream = self
            .internal
            .clone()
            .stream_images(requests)
            .await?
            .into_inner();
        let mut interval = tokio::time::interval(std::time::Duration::from_millis(
            odyssey_protocol::image::IMAGE_LEASE_RENEW_INTERVAL_MS,
        ));
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        Ok(LeasedImages {
            frames: stream.map(|item| {
                item.map_err(RpcError::from)
                    .and_then(|frame| frame.try_into().map_err(invalid_reply))
            }),
            renewals,
            interval,
        })
    }

    /// Requests a reset over the current USB control endpoint.
    ///
    /// An acknowledgement does not confirm that the device recovered. Wait for a new
    /// connection and tracking reports.
    ///
    /// # Errors
    ///
    /// Returns an error if the hub RPC fails.
    ///
    /// Since: Odyssey Desktop 0.7.0.
    pub async fn reboot_device(&self) -> Result<(), ClientError> {
        self.internal
            .clone()
            .reboot_device(self.device.clone())
            .await?;
        Ok(())
    }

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

    /// Sends one acknowledged OTA frame through the device's selected packet link
    /// and returns its raw status reply, for `odyssey_protocol::ota::Status::decode`.
    ///
    /// ATS Lite radio OTA runs `odyssey_hub_server::firmware::ota::send` over this call.
    ///
    /// # Errors
    ///
    /// Returns an error if the device transport or OTA RPC fails.
    ///
    /// Since: Unreleased.
    pub async fn exchange_ota(
        &self,
        frame: Vec<u8>,
    ) -> Result<[u8; odyssey_protocol::ota::STATUS_LEN], ClientError> {
        let reply = self
            .internal
            .clone()
            .exchange_ota(proto::ExchangeOtaRequest {
                device: Some(self.device.clone()),
                data: frame,
            })
            .await?
            .into_inner();
        Ok(reply
            .data
            .try_into()
            .map_err(|_wrong_length| invalid_reply("OTA status has invalid length"))?)
    }

    /// Writes one nRF DFU data object of a USB tracker's image. `crc` covers the image from
    /// its first byte through this object. `total` is the image size sent in `Begin`.
    ///
    /// # Errors
    ///
    /// Returns an error if the object is out of bounds, the tracker lacks nRF DFU, a receipt
    /// does not match, or the hub RPC fails.
    ///
    /// Since: Unreleased.
    pub async fn write_ota_object(
        &self,
        total: u32,
        offset: u32,
        bytes: Vec<u8>,
        crc: u32,
    ) -> Result<(), ClientError> {
        self.internal
            .clone()
            .write_ota_object(proto::WriteOtaObjectRequest {
                device: Some(self.device.clone()),
                total,
                offset,
                bytes,
                crc,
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

    /// Reads one configuration value from the device.
    ///
    /// # Errors
    ///
    /// Returns an error if the hub RPC fails or the config value in the reply does not fit in
    /// a `u8`.
    ///
    /// Since: Odyssey Desktop 0.7.0.
    pub async fn read_config(&self, kind: u8) -> Result<u8, ClientError> {
        let reply = self
            .internal
            .clone()
            .read_config(proto::ReadConfigRequest {
                device: Some(self.device.clone()),
                kind: u32::from(kind),
            })
            .await?
            .into_inner();
        Ok(u8::try_from(reply.value)
            .map_err(|_conversion_error| invalid_reply("config reply exceeds u8"))?)
    }

    /// Writes one configuration value to the device.
    ///
    /// # Errors
    ///
    /// Returns an error if the hub RPC fails.
    ///
    /// Since: Odyssey Desktop 0.7.0.
    pub async fn write_config(&self, kind: u8, value: u8) -> Result<(), ClientError> {
        self.internal
            .clone()
            .write_config(proto::WriteConfigRequest {
                device: Some(self.device.clone()),
                kind: u32::from(kind),
                value: u32::from(value),
            })
            .await?;
        Ok(())
    }

    /// Puts the device in pairing mode for `timeout_ms` milliseconds.
    ///
    /// # Errors
    ///
    /// Returns an error if the hub RPC fails.
    ///
    /// Since: Odyssey Desktop 0.7.0.
    pub async fn start_pairing(&self, timeout_ms: u32) -> Result<(), ClientError> {
        self.internal
            .clone()
            .start_pairing(proto::StartPairingRequest {
                device: Some(self.device.clone()),
                timeout_ms,
            })
            .await?;
        Ok(())
    }

    /// Cancels pairing mode on the device.
    ///
    /// # Errors
    ///
    /// Returns an error if the hub RPC fails.
    ///
    /// Since: Odyssey Desktop 0.7.0.
    pub async fn cancel_pairing(&self) -> Result<(), ClientError> {
        self.internal
            .clone()
            .cancel_pairing(proto::CancelPairingRequest {
                device: Some(self.device.clone()),
            })
            .await?;
        Ok(())
    }

    /// Removes every bond stored on the device.
    ///
    /// # Errors
    ///
    /// Returns an error if the hub RPC fails.
    ///
    /// Since: Odyssey Desktop 0.7.0.
    pub async fn clear_bond(&self) -> Result<(), ClientError> {
        self.internal
            .clone()
            .clear_bond(proto::ClearBondRequest {
                device: Some(self.device.clone()),
            })
            .await?;
        Ok(())
    }

    /// Lists the unit's stored BLE bonds.
    ///
    /// Requires a USB control link and a unit that supports bond management.
    ///
    /// # Errors
    ///
    /// Returns an error if the hub RPC fails, including when the unit does not support bond
    /// management.
    ///
    /// Since: Unreleased.
    pub async fn list_bonds(&self) -> Result<Vec<Bond>, ClientError> {
        let reply = self
            .internal
            .clone()
            .list_bonds(proto::ListBondsRequest {
                device: Some(self.device.clone()),
            })
            .await?
            .into_inner();
        Ok(reply
            .bonds
            .into_iter()
            .map(|bond| {
                Ok(Bond {
                    bd_addr: bond.bd_addr.try_into().map_err(|_wrong_length| {
                        invalid_reply("bond address has invalid length")
                    })?,
                    connected: bond.connected,
                    this_computer: bond.this_computer,
                })
            })
            .collect::<Result<_, RpcError>>()?)
    }

    /// Removes the bond with identity address `bd_addr`, as listed by
    /// [`Self::list_bonds`].
    ///
    /// Has the same requirements as that method.
    ///
    /// # Errors
    ///
    /// Returns an error if the hub RPC fails, the unit has no such bond, or the
    /// unit does not support bond management.
    ///
    /// Since: Unreleased.
    pub async fn remove_bond(&self, bd_addr: [u8; 6]) -> Result<(), ClientError> {
        self.internal
            .clone()
            .remove_bond(proto::RemoveBondRequest {
                device: Some(self.device.clone()),
                bd_addr: bd_addr.to_vec(),
            })
            .await?;
        Ok(())
    }

    /// Pairs the unit with dongle `dongle_id`. Both have to be plugged into the computer running
    /// the hub.
    ///
    /// It takes no pairing mode, and is done when this returns. The dongle forgets the unit it
    /// had, and connects to this one as soon as it is in range. The dongle list then says that it
    /// is connected. A unit with no free bond slot comes back as the result.
    ///
    /// # Errors
    ///
    /// Returns an error if the hub RPC fails or the unit isn't connected over USB.
    ///
    /// Since: Unreleased.
    pub async fn pair_with_dongle(&self, dongle_id: String) -> Result<DonglePairing, ClientError> {
        let reply = self
            .internal
            .clone()
            .pair_with_dongle(proto::PairWithDongleRequest {
                device: Some(self.device.clone()),
                dongle_id,
            })
            .await?
            .into_inner();
        Ok(DonglePairing::try_from(reply.result)
            .map_err(|_unknown| invalid_reply("unknown dongle pairing result"))?)
    }

    /// Puts the unit in pairing mode and pairs this computer's Bluetooth adapter with
    /// it.
    ///
    /// Returns when pairing has finished, so a refusal, such as from a unit with no
    /// free bond slot, comes back as the result rather than as an error.
    ///
    /// # Errors
    ///
    /// Returns an error if the hub RPC fails or the adapter could not pair.
    ///
    /// Since: Unreleased.
    pub async fn pair_system_bluetooth(
        &self,
        timeout_ms: u32,
    ) -> Result<SystemPairingResult, ClientError> {
        let reply = self
            .internal
            .clone()
            .pair_system_bluetooth(proto::PairSystemBluetoothRequest {
                device: Some(self.device.clone()),
                timeout_ms,
            })
            .await?
            .into_inner();
        Ok(SystemPairingResult::try_from(reply.result)
            .map_err(|_unknown| invalid_reply("unknown system pairing result"))?)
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

    /// Whether the tracker's experimental auto exposure is on.
    ///
    /// # Errors
    ///
    /// Returns an error on firmware without auto exposure or when the tracker can't be read.
    ///
    /// Since: Unreleased.
    pub async fn auto_exposure(&self) -> Result<bool, RpcError> {
        Ok(self
            .internal
            .clone()
            .get_auto_exposure(self.device.clone())
            .await?
            .into_inner()
            .enabled)
    }

    /// Streams the screens this tracker uses, which of them its camera has seen, and where it takes
    /// its exposure from. Sends the state at once, and again when it changes for this tracker.
    ///
    /// Open one for each tracker that you show. It names the tracker's group by its id, and
    /// [`Client::subscribe_screen_group_list`] describes the groups once for all of them.
    ///
    /// # Errors
    ///
    /// Returns an RPC error if the subscription cannot open or is interrupted.
    ///
    /// Since: Unreleased.
    pub async fn subscribe_tracker_screens(
        &self,
    ) -> Result<
        impl futures::Stream<Item = Result<TrackerScreens, RpcError>> + Unpin + use<>,
        RpcError,
    > {
        let stream = self
            .internal
            .clone()
            .subscribe_tracker_screens(self.device.clone())
            .await?
            .into_inner();
        Ok(stream.map(|item| {
            item.map_err(RpcError::from)
                .and_then(|reply| reply.try_into().map_err(invalid_reply))
        }))
    }

    /// Checks this tracker's screens again from the start, and retries its group's exposure if
    /// that failed.
    ///
    /// # Errors
    ///
    /// Returns an RPC error if the tracker can't take its group's exposure.
    ///
    /// Since: Unreleased.
    pub async fn check_screens(&self) -> Result<(), RpcError> {
        self.internal
            .clone()
            .check_screens(self.device.clone())
            .await?;
        Ok(())
    }

    /// Gives this tracker an exposure and gain of its own, whatever its group uses.
    ///
    /// # Errors
    ///
    /// Returns an RPC error if the values are out of range, or the tracker refuses them.
    ///
    /// Since: Unreleased.
    pub async fn set_tracker_exposure(&self, preset: ScreenExposurePreset) -> Result<(), RpcError> {
        self.internal
            .clone()
            .set_tracker_exposure(proto::SetTrackerExposureRequest {
                device: Some(self.device.clone()),
                preset: Some(preset.into()),
            })
            .await?;
        Ok(())
    }

    /// Chooses where this tracker takes its exposure and gain from: the active screen group,
    /// auto exposure, or the tracker's own settings. The hub saves the choice for the tracker.
    ///
    /// # Errors
    ///
    /// Returns an RPC error if the tracker refuses, such as during a calibration.
    ///
    /// Since: Unreleased.
    pub async fn set_exposure_mode(&self, mode: ExposureMode) -> Result<(), RpcError> {
        self.internal
            .clone()
            .set_exposure_mode(proto::SetExposureModeRequest {
                device: Some(self.device.clone()),
                mode: proto::ExposureMode::from(mode).into(),
            })
            .await?;
        Ok(())
    }

    /// Returns the live sight origin in meters, or `None` while the hub assumes the default.
    ///
    /// # Errors
    ///
    /// Returns an error if the hub RPC fails.
    ///
    /// Since: Unreleased.
    pub async fn sight_offset(&self) -> Result<Option<[f32; 2]>, RpcError> {
        let reply = self
            .internal
            .clone()
            .get_sight_offset(self.device.clone())
            .await?
            .into_inner();
        Ok(reply.origin_m.map(|p| [p.x, p.y]))
    }

    /// Aims at `target` without replacing the tracker's fitted sight origin.
    ///
    /// Every client also gets a `ZeroResult` event.
    ///
    /// # Errors
    ///
    /// Returns an error if the hub RPC fails.
    ///
    /// Since: Unreleased.
    pub async fn rezero(
        &self,
        target: proto::Vector2,
        tracking_event: Option<common::events::TrackingEvent>,
    ) -> Result<ZeroOutcome, ClientError> {
        let reply = self
            .internal
            .clone()
            .rezero(proto::ZeroRequest {
                device: Some(self.device.clone()),
                translation: None,
                target: Some(target),
                tracking_event: tracking_event.map(Into::into),
            })
            .await?;
        Ok(reply.into_inner().into())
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
        let reply = self
            .rpc
            .clone()
            .zero(proto::ZeroRequest {
                device: Some(self.device.clone()),
                translation: Some(translation),
                target: Some(target),
                tracking_event: tracking_event.map(Into::into),
            })
            .await?;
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

    /// Puts back the zero that the last [`reset_zero`](Self::reset_zero) or
    /// [`clear_zero`](Self::clear_zero) replaced.
    ///
    /// Every client also gets a `ZeroResult` event.
    ///
    /// # Errors
    ///
    /// Returns an error if the hub RPC fails.
    ///
    /// Since: Unreleased.
    pub async fn undo_zero_change(&self) -> Result<ZeroOutcome, ClientError> {
        let mut internal = self.internal.clone();
        let reply = internal.undo_zero_change(self.device.clone()).await?;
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

    /// Renames the device. The device stores the name and advertises it over Bluetooth.
    ///
    /// # Errors
    ///
    /// Returns an error if the hub RPC fails.
    ///
    /// Since: Odyssey Desktop 0.7.0.
    pub async fn set_device_name(&self, name: String) -> Result<(), ClientError> {
        self.internal
            .clone()
            .set_device_name(proto::SetDeviceNameRequest {
                device: Some(self.device.clone()),
                name,
            })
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
