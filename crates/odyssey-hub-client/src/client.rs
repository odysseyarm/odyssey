use futures::StreamExt as _;
use interprocess::local_socket::tokio::prelude::LocalSocketStream;
#[cfg(not(windows))]
use interprocess::local_socket::traits::tokio::Stream as _;
use interprocess::local_socket::{
    GenericFilePath, GenericNamespaced, Name, NameType as _, ToFsName as _, ToNsName as _,
};
use odyssey_hub_common as common;
use odyssey_hub_server_interface as proto;
/// Re-exported by this client since: Unreleased.
pub use odyssey_hub_server_interface::SystemPairingResult;
use odyssey_hub_server_interface::internal_client::InternalClient;
use odyssey_hub_server_interface::service_client::ServiceClient;
use odyssey_hub_server_interface::{SOCKET_NAME, SOCKET_PATH};
use tonic::transport::{Channel, Endpoint, Uri};
use tower::service_fn;

pub use crate::dongle::{DongleInfo, DongleState};
pub use crate::error::{ClientError, RpcError};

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

/// Lets a calibration tune a tracker's exposure while it lives. See
/// [`DeviceClient::hold_calibration_exposure`].
///
/// Since: Unreleased.
#[derive(Debug)]
pub struct ExposureHold(
    #[expect(dead_code, reason = "dropping the stream ends the hold")]
    tonic::Streaming<proto::ExposureState>,
);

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
            .connect_with_connector(service_fn(move |_: Uri| dial(name.clone())))
            .await?;

        Ok(Self {
            rpc: ServiceClient::new(channel.clone()),
            internal: InternalClient::new(channel),
        })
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
    /// change. Unlike [`DeviceClient::subscribe_screen_groups`], it needs no tracker.
    ///
    /// # Errors
    ///
    /// Returns an error if the subscription request fails.
    ///
    /// Since: Unreleased.
    pub async fn subscribe_screen_group_list(
        &self,
    ) -> Result<
        impl futures::Stream<Item = Result<proto::ScreenGroupListReply, RpcError>> + Unpin + use<>,
        RpcError,
    > {
        let stream = self
            .internal
            .clone()
            .subscribe_screen_group_list(proto::EmptyRequest {})
            .await?
            .into_inner();
        Ok(stream.map(|reply| reply.map_err(Into::into)))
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
        group: u32,
    ) -> Result<proto::ScreenGroupChangeReply, RpcError> {
        let reply = self
            .internal
            .clone()
            .move_all_trackers(proto::MoveAllTrackersRequest { group })
            .await?;
        Ok(reply.into_inner())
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
        group: u32,
        preset: proto::TrackingExposurePreset,
    ) -> Result<(), RpcError> {
        self.internal
            .clone()
            .set_group_exposure(proto::SetGroupExposureRequest {
                group,
                preset: Some(preset),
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
        group: u32,
    ) -> Result<proto::ScreenGroupChangeReply, RpcError> {
        let reply = self
            .internal
            .clone()
            .move_trackers(proto::MoveTrackersRequest {
                trackers: trackers.iter().map(|uuid| uuid.to_vec()).collect(),
                group,
            })
            .await?;
        Ok(reply.into_inner())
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
        screens: &[u8],
    ) -> Result<proto::ScreenGroupChangeReply, RpcError> {
        let reply = self
            .internal
            .clone()
            .choose_screens(proto::ChooseScreensRequest {
                trackers: trackers.iter().map(|uuid| uuid.to_vec()).collect(),
                screen_ids: screens.iter().copied().map(u32::from).collect(),
            })
            .await?;
        Ok(reply.into_inner())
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
        id: u32,
    ) -> Result<proto::ScreenGroupChangeReply, RpcError> {
        let reply = self
            .internal
            .clone()
            .remove_screen_group(proto::RemoveScreenGroupRequest { id })
            .await?;
        Ok(reply.into_inner())
    }

    /// Undoes a change to the screen groups. `change` comes from the reply to it.
    ///
    /// # Errors
    ///
    /// Returns an error if it isn't the last change, a screen or tracker moved since, the hub can't
    /// save the groups, or a connected tracker didn't follow.
    ///
    /// Since: Unreleased.
    pub async fn undo_screen_group_change(&self, change: u64) -> Result<(), RpcError> {
        self.internal
            .clone()
            .undo_screen_group_change(proto::UndoScreenGroupChangeRequest { change })
            .await?;
        Ok(())
    }

    /// Enrolls the accessory securely on the selected radio, then saves it without replacing
    /// other accessories.
    ///
    /// # Errors
    ///
    /// Returns an error if the hub RPC fails.
    ///
    /// Since: Odyssey Desktop 0.7.4.
    pub async fn enroll_accessory(
        &self,
        address: [u8; 6],
        info: common::accessory::AccessoryInfo,
    ) -> Result<(), ClientError> {
        let mut bytes = [0; 8];
        bytes[..6].copy_from_slice(&address);
        self.internal
            .clone()
            .enroll_accessory(proto::EnrollAccessoryRequest {
                address: u64::from_le_bytes(bytes),
                info: Some(info.into()),
            })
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
        let mut bytes = [0; 8];
        bytes[..6].copy_from_slice(&address);
        self.internal
            .clone()
            .reset_marker_mode(proto::ResetMarkerModeRequest {
                address: u64::from_le_bytes(bytes),
            })
            .await?;
        Ok(())
    }
    /// Updates a configured marker board over its selected Bluetooth radio.
    ///
    /// # Errors
    ///
    /// Returns an error if the update fails or the board cannot be verified after it reconnects.
    pub async fn update_marker_ota(
        &self,
        address: [u8; 6],
        desktop_version: &str,
    ) -> Result<String, ClientError> {
        let mut bytes = [0; 8];
        bytes[..6].copy_from_slice(&address);
        let reply = self
            .internal
            .clone()
            .update_marker_ota(proto::MarkerOtaRequest {
                address: u64::from_le_bytes(bytes),
                desktop_version: desktop_version.into(),
            })
            .await?
            .into_inner();
        Ok(reply.version)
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
        screen_id: u8,
    ) -> Result<
        impl futures::Stream<Item = Result<common::events::Event, RpcError>> + Unpin + use<>,
        ClientError,
    > {
        if screen_id > odyssey_common::MAX_SCREEN_ID {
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
    pub async fn hold_markers(&self, screen_id: u8) -> Result<MarkerHold, ClientError> {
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
        screen_id: Option<u8>,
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
    pub async fn get_screen_info_by_id(&self, id: u8) -> Result<common::ScreenInfo, ClientError> {
        let reply = self
            .rpc
            .clone()
            .get_screen_info_by_id(proto::ScreenInfoByIdRequest { id: id.into() })
            .await?
            .into_inner();
        Ok(reply.try_into().map_err(invalid_reply)?)
    }

    /// Replaces the saved accessory settings with `map` and applies them.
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
                camera: match config.camera {
                    odyssey_protocol::Port::Nf => 0,
                    odyssey_protocol::Port::Wf => 1,
                },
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

    /// Asks a device to stream over USB (`usb_mode`) or Bluetooth.
    ///
    /// The device stores the choice and reboots. Returns the mode the device confirmed. A device
    /// with `auto_transport` ignores the request and replies with whether it currently streams
    /// over USB.
    ///
    /// # Errors
    ///
    /// Returns an error if the hub RPC fails.
    ///
    /// Since: Odyssey Desktop 0.7.0.
    pub async fn set_transport_mode(&self, usb_mode: bool) -> Result<bool, ClientError> {
        let reply = self
            .internal
            .clone()
            .set_transport_mode(proto::SetTransportModeRequest {
                device: Some(self.device.clone()),
                usb_mode,
            })
            .await?
            .into_inner();
        Ok(reply.usb_mode)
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
    /// The hub reports the outcome as a `ZeroResult` event.
    ///
    /// # Errors
    ///
    /// Returns an error if the hub RPC fails.
    ///
    /// Since: Odyssey Desktop 0.7.0.
    pub async fn reset_zero(&self) -> Result<(), ClientError> {
        self.rpc.clone().reset_zero(self.device.clone()).await?;
        Ok(())
    }

    /// Streams unordered near-field rays before screen calibration. A missing view yields `None`.
    ///
    /// # Errors
    ///
    /// Returns an error if the subscription fails or a frame is malformed.
    ///
    /// Since: Unreleased.
    pub async fn subscribe_aims(
        &self,
    ) -> Result<
        impl futures::Stream<Item = Result<Option<[[f64; 2]; 6]>, RpcError>> + Unpin + use<>,
        RpcError,
    > {
        let stream = self
            .internal
            .clone()
            .subscribe_aims(self.device.clone())
            .await?
            .into_inner();
        Ok(stream.map(|frame| {
            let rays = frame?.rays;
            if rays.is_empty() {
                return Ok(None);
            }
            let rays: [proto::Vector2; 6] = rays
                .try_into()
                .map_err(|_rays| invalid_reply("expected six marker rays"))?;
            Ok(Some(rays.map(|p| [f64::from(p.x), f64::from(p.y)])))
        }))
    }

    /// Streams every spot the tracker sees, as fractions of its image width and height from the
    /// top left, at most ten times a second.
    ///
    /// # Errors
    ///
    /// Returns an error if the subscription cannot open or is interrupted.
    ///
    /// Since: Unreleased.
    pub async fn subscribe_marker_view(
        &self,
    ) -> Result<
        impl futures::Stream<Item = Result<Vec<[f32; 2]>, RpcError>> + Unpin + use<>,
        RpcError,
    > {
        let stream = self
            .internal
            .clone()
            .subscribe_marker_view(self.device.clone())
            .await?
            .into_inner();
        Ok(stream.map(|view| Ok(view?.spots.iter().map(|p| [p.x, p.y]).collect())))
    }

    /// Lets a calibration tune this tracker's exposure through
    /// [`Self::set_calibration_exposure`] until the returned hold is dropped, which restores the
    /// setting the tracker had. Also returns that setting as microseconds and a gain register
    /// value.
    ///
    /// # Errors
    ///
    /// Returns an error if the tracker can't be read or is busy.
    ///
    /// Since: Unreleased.
    pub async fn hold_calibration_exposure(&self) -> Result<(ExposureHold, u16, u8), RpcError> {
        let mut stream = self
            .internal
            .clone()
            .hold_calibration_exposure(self.device.clone())
            .await?
            .into_inner();
        let start = stream
            .message()
            .await?
            .ok_or_else(|| invalid_reply("the exposure hold sent no setting"))?;
        let exposure_us = u16::try_from(start.exposure_us)
            .map_err(|_error| invalid_reply("exposure out of range"))?;
        let gain = u8::try_from(start.gain).map_err(|_error| invalid_reply("gain out of range"))?;
        Ok((ExposureHold(stream), exposure_us, gain))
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

    /// Turns the tracker's experimental auto exposure on or off. Turning it on releases an
    /// active screen group.
    ///
    /// # Errors
    ///
    /// Returns an error if the tracker refuses or can't be reached.
    ///
    /// Since: Unreleased.
    pub async fn set_auto_exposure(&self, enabled: bool) -> Result<(), RpcError> {
        self.internal
            .clone()
            .set_auto_exposure(proto::SetAutoExposureRequest {
                device: Some(self.device.clone()),
                enabled,
            })
            .await?;
        Ok(())
    }

    /// Writes exposure and gain while a hold from [`Self::hold_calibration_exposure`] is open.
    ///
    /// # Errors
    ///
    /// Returns an error if there is no hold or the tracker refuses the setting.
    ///
    /// Since: Unreleased.
    pub async fn set_calibration_exposure(
        &self,
        exposure_us: u16,
        gain: u8,
    ) -> Result<(), RpcError> {
        self.internal
            .clone()
            .set_calibration_exposure(proto::SetCalibrationExposureRequest {
                device: Some(self.device.clone()),
                exposure_us: exposure_us.into(),
                gain: gain.into(),
            })
            .await?;
        Ok(())
    }

    /// Streams screen groups and optical checks for this tracker.
    ///
    /// # Errors
    ///
    /// Returns an RPC error if the subscription cannot open or is interrupted.
    ///
    /// Since: Unreleased.
    pub async fn subscribe_screen_groups(
        &self,
    ) -> Result<
        impl futures::Stream<Item = Result<proto::ScreenGroupsReply, RpcError>> + Unpin + use<>,
        RpcError,
    > {
        let stream = self
            .internal
            .clone()
            .subscribe_screen_groups(self.device.clone())
            .await?
            .into_inner();
        Ok(stream.map(|reply| reply.map_err(Into::into)))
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
    pub async fn set_tracker_exposure(
        &self,
        preset: proto::TrackingExposurePreset,
    ) -> Result<(), RpcError> {
        self.internal
            .clone()
            .set_tracker_exposure(proto::SetTrackerExposureRequest {
                device: Some(self.device.clone()),
                preset: Some(preset),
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
    pub async fn set_exposure_mode(&self, mode: proto::ExposureMode) -> Result<(), RpcError> {
        self.internal
            .clone()
            .set_exposure_mode(proto::SetExposureModeRequest {
                device: Some(self.device.clone()),
                mode: mode.into(),
            })
            .await?;
        Ok(())
    }

    /// Saves a flat, upright screen, and this tracker's zero too when `zero` is given.
    ///
    /// # Errors
    ///
    /// Returns an error if the hub rejects the geometry or cannot save it.
    ///
    /// Since: Unreleased.
    pub async fn save_aim_calibration(
        &self,
        screen_id: u8,
        screen: &odyssey_common::ScreenCalibration<f32>,
        zero: Option<&nalgebra::Isometry3<f32>>,
    ) -> Result<(), RpcError> {
        let h = &screen.homography;
        #[expect(
            deprecated,
            reason = "the hub ignores sight_only; the field stays so its number is not reused"
        )]
        let request = proto::AimCalibrationRequest {
            device: Some(self.device.clone()),
            screen_id: screen_id.into(),
            size_m: Some(proto::Vector2 {
                x: h.m11.recip(),
                y: h.m22.recip(),
            }),
            markers_m: screen
                .object_points
                .iter()
                .map(|p| p.coords.xy().into())
                .collect(),
            sight_origin_m: zero.map(|zero| zero.translation.vector.xy().into()),
            sight_direction: zero.map(|zero| (zero.rotation * nalgebra::Vector3::z()).into()),
            marker_power: match screen.marker_power {
                odyssey_common::MarkerPower::Low => proto::MarkerPower::Low,
                odyssey_common::MarkerPower::High => proto::MarkerPower::High,
            }
            .into(),
            sight_only: false,
        };
        self.internal.clone().save_aim_calibration(request).await?;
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
    /// # Errors
    ///
    /// Returns an error if the hub cannot queue the request. Listen for `ZeroResult` for the
    /// outcome.
    ///
    /// Since: Unreleased.
    pub async fn rezero(
        &self,
        target: proto::Vector2,
        tracking_event: Option<common::events::TrackingEvent>,
    ) -> Result<(), ClientError> {
        self.internal
            .clone()
            .rezero(proto::ZeroRequest {
                device: Some(self.device.clone()),
                translation: None,
                target: Some(target),
                tracking_event: tracking_event.map(Into::into),
            })
            .await?;
        Ok(())
    }

    /// Zeroes the device so that its aimpoint lands on `target`.
    ///
    /// `translation` is where the sight line starts relative to the tracker, in meters. With
    /// `tracking_event`, the hub uses that event's pose. With `None`, it uses the device's current
    /// tracking. The hub reports the outcome as a `ZeroResult` event.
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
    ) -> Result<(), ClientError> {
        self.rpc
            .clone()
            .zero(proto::ZeroRequest {
                device: Some(self.device.clone()),
                translation: Some(translation),
                target: Some(target),
                tracking_event: tracking_event.map(Into::into),
            })
            .await?;
        Ok(())
    }

    /// Saves the device's current zero so that it survives restarts.
    ///
    /// The hub reports the outcome as a `SaveZeroResult` event.
    ///
    /// # Errors
    ///
    /// Returns an error if the hub RPC fails.
    ///
    /// Since: Odyssey Desktop 0.7.0.
    pub async fn save_zero(&self) -> Result<(), ClientError> {
        self.rpc.clone().save_zero(self.device.clone()).await?;
        Ok(())
    }

    /// Removes the device's current zero. The saved zero stays until the next
    /// [`save_zero`](Self::save_zero).
    ///
    /// The hub reports the outcome as a `ZeroResult` event.
    ///
    /// # Errors
    ///
    /// Returns an error if the hub RPC fails.
    ///
    /// Since: Odyssey Desktop 0.7.0.
    pub async fn clear_zero(&self) -> Result<(), ClientError> {
        self.rpc.clone().clear_zero(self.device.clone()).await?;
        Ok(())
    }

    /// Puts back the zero that the last [`reset_zero`](Self::reset_zero) or
    /// [`clear_zero`](Self::clear_zero) replaced.
    ///
    /// The hub reports the outcome as a `ZeroResult` event, which is `false` when there is nothing
    /// to put back.
    ///
    /// # Errors
    ///
    /// Returns an error if the hub RPC fails.
    ///
    /// Since: Unreleased.
    pub async fn undo_zero_change(&self) -> Result<(), ClientError> {
        self.internal
            .clone()
            .undo_zero_change(self.device.clone())
            .await?;
        Ok(())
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
    use tonic::codec::{Codec as _, ProstCodec};

    use super::*;

    #[tokio::test]
    async fn a_marker_hold_ends_with_its_stream() {
        let mut hold = MarkerHold(tonic::Streaming::new_request(
            ProstCodec::<proto::EmptyReply, proto::EmptyReply>::default().decoder(),
            tonic::body::empty_body(),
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
