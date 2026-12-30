use std::sync::Arc;

use futures::StreamExt as _;
use odyssey_hub_client::client::RpcError;
use tokio::sync::{Mutex, RwLock};
use tokio_util::sync::CancellationToken;

use crate::ffi_common::{Device, Event, ScreenInfo, ZeroOutcome};

/// Why a call failed, for the cases that an app can act on.
///
/// Since: Unreleased.
#[derive(uniffi::Enum, Clone, Copy, Debug, PartialEq, Eq)]
pub enum FailureReason {
    /// Odyssey Desktop isn't running, or closed before it answered. Connect again with a new
    /// client.
    DesktopNotRunning,
    /// This Odyssey Desktop is too old for the call. Ask the user to update it.
    DesktopTooOld,
    /// The device isn't in the device list, or left it before the call was done.
    DeviceGone,
    /// The device is in the list, but has no connection right now that the call can use.
    DeviceNotConnected,
    /// The device uses the exposure that its screens share, which the call would change. Give the
    /// device an exposure of its own in Odyssey Desktop first.
    SharedExposure,
}

impl From<odyssey_hub_client::client::FailureReason> for FailureReason {
    fn from(reason: odyssey_hub_client::client::FailureReason) -> Self {
        use odyssey_hub_client::client::FailureReason as Hub;

        match reason {
            Hub::HubNotRunning => Self::DesktopNotRunning,
            Hub::HubTooOld => Self::DesktopTooOld,
            Hub::DeviceGone => Self::DeviceGone,
            Hub::DeviceNotConnected => Self::DeviceNotConnected,
            Hub::SharedExposure => Self::SharedExposure,
        }
    }
}

/// A gRPC failure, with the original typed status kept as its error source.
///
/// Since: UniFFI SDK 0.3.0.
#[derive(uniffi::Object, Debug, thiserror::Error)]
#[error("{}", .source.message())]
pub struct RpcFailure {
    #[source]
    source: tonic::Status,
    reason: Option<FailureReason>,
}

#[uniffi::export]
impl RpcFailure {
    /// Returns the status message.
    ///
    /// Since: UniFFI SDK 0.3.0.
    pub fn message(&self) -> String {
        self.source.message().to_string()
    }

    /// Returns the gRPC status code.
    ///
    /// Since: UniFFI SDK 0.3.0.
    pub fn code(&self) -> u32 {
        self.source.code() as u32
    }

    /// Returns why the call failed, or nothing if all an app can do is show the message.
    ///
    /// Odyssey Desktop 0.7.5 and older only give `DesktopNotRunning` and `DesktopTooOld`.
    ///
    /// Since: Unreleased.
    pub fn reason(&self) -> Option<FailureReason> {
        self.reason
    }
}

/// A local socket or transport failure, with the typed native error kept.
///
/// Since: UniFFI SDK 0.3.0.
#[derive(uniffi::Object, Debug, thiserror::Error)]
#[error("{source}")]
pub struct ConnectionFailure {
    #[source]
    source: odyssey_hub_client::client::ClientError,
}

#[uniffi::export]
impl ConnectionFailure {
    /// Returns the error message.
    ///
    /// Since: UniFFI SDK 0.3.0.
    pub fn message(&self) -> String {
        self.to_string()
    }
}

/// The error type for client calls and streams.
///
/// Since: UniFFI SDK 0.2.1 (earliest tagged release).
#[derive(uniffi::Enum, Debug, thiserror::Error)]
pub enum ClientError {
    /// The client has not connected, or it is closed.
    #[error("not connected")]
    NotConnected,
    /// The stream closed. It is not a server error.
    #[error("stream ended")]
    StreamEnd,
    /// A request or stream failed with a gRPC status.
    ///
    /// Since: UniFFI SDK 0.3.0.
    #[error("{source}")]
    RpcFailure {
        #[source]
        source: Arc<RpcFailure>,
    },
    /// A local socket or transport failure.
    ///
    /// Since: UniFFI SDK 0.3.0.
    #[error("{source}")]
    ConnectionFailure {
        #[source]
        source: Arc<ConnectionFailure>,
    },
    /// A record passed in is invalid.
    ///
    /// Since: UniFFI SDK 0.3.0.
    #[error("{message}")]
    InvalidArgument { message: String },
}

impl From<odyssey_hub_client::client::ClientError> for ClientError {
    fn from(error: odyssey_hub_client::client::ClientError) -> Self {
        match error {
            odyssey_hub_client::client::ClientError::Rpc(error) => error.into(),
            source => Self::ConnectionFailure {
                source: Arc::new(ConnectionFailure { source }),
            },
        }
    }
}

impl From<RpcError> for ClientError {
    fn from(error: RpcError) -> Self {
        Self::RpcFailure {
            source: Arc::new(RpcFailure {
                reason: error.reason().map(Into::into),
                source: error.into_status(),
            }),
        }
    }
}

/// A client for the Odyssey hub. Call `connect` before any other method.
///
/// Since: UniFFI SDK 0.2.1 (earliest tagged release).
#[derive(uniffi::Object, Default)]
pub struct Client {
    inner: Arc<RwLock<Option<odyssey_hub_client::client::Client>>>,
    closed: CancellationToken,
}

impl Client {
    async fn client(&self) -> Result<odyssey_hub_client::client::Client, ClientError> {
        if self.closed.is_cancelled() {
            return Err(ClientError::NotConnected);
        }
        self.inner
            .read()
            .await
            .clone()
            .ok_or(ClientError::NotConnected)
    }

    // Device validation precedes the connection check, matching the argument-first order of the
    // RPC path.
    async fn device(
        &self,
        device: Device,
    ) -> Result<odyssey_hub_client::client::DeviceClient, ClientError> {
        let device = device.try_into()?;
        Ok(self.client().await?.device(device))
    }

    async fn until_closed<T, E: Into<ClientError>>(
        &self,
        call: impl Future<Output = Result<T, E>>,
    ) -> Result<T, ClientError> {
        tokio::select! {
            biased;
            () = self.closed.cancelled() => Err(ClientError::NotConnected),
            result = call => result.map_err(Into::into),
        }
    }
}

async fn next_until_closed<T>(
    closed: &CancellationToken,
    inner: &Mutex<futures::stream::BoxStream<'static, T>>,
) -> Option<T> {
    tokio::select! {
        biased;
        () = closed.cancelled() => None,
        item = async { inner.lock().await.next().await } => item,
    }
}

/// A hub subscription shared between the foreign handle and its pending `next()` calls.
///
/// Since: UniFFI SDK 0.3.0.
pub type SharedStream<T> = Arc<Mutex<futures::stream::BoxStream<'static, Result<T, RpcError>>>>;

/// A stream of hub events from `subscribe_events`.
///
/// Since: UniFFI SDK 0.2.1 (earliest tagged release).
#[derive(uniffi::Object)]
pub struct EventStream {
    pub inner: SharedStream<odyssey_hub_common::events::Event>,
    closed: CancellationToken,
}

/// A stream of device lists from `subscribe_device_list`.
///
/// Since: UniFFI SDK 0.2.1 (earliest tagged release).
#[derive(uniffi::Object)]
pub struct DeviceListStream {
    pub inner: SharedStream<Vec<odyssey_hub_common::device::Device>>,
    closed: CancellationToken,
}

/// A stream of shot delays, in milliseconds, from `subscribe_shot_delay`.
///
/// Since: UniFFI SDK 0.2.1 (earliest tagged release).
#[derive(uniffi::Object)]
pub struct ShotDelayStream {
    pub inner: SharedStream<u16>,
    closed: CancellationToken,
}

/// A stream of accessory maps from `subscribe_accessory_map`.
///
/// Since: UniFFI SDK 0.2.1 (earliest tagged release).
#[derive(uniffi::Object)]
pub struct AccessoryMapStream {
    pub inner: SharedStream<odyssey_hub_common::accessory::AccessoryMap>,
    closed: CancellationToken,
}

/// A stream of calibrated screens from `subscribe_screen_list`.
///
/// Since: Unreleased.
#[derive(uniffi::Object)]
pub struct ScreenListStream {
    pub inner: SharedStream<Vec<odyssey_hub_common::ScreenInfo>>,
    closed: CancellationToken,
}

impl std::fmt::Debug for Client {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Client").finish_non_exhaustive()
    }
}

impl std::fmt::Debug for EventStream {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EventStream").finish_non_exhaustive()
    }
}

impl std::fmt::Debug for DeviceListStream {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DeviceListStream").finish_non_exhaustive()
    }
}

impl std::fmt::Debug for ShotDelayStream {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ShotDelayStream").finish_non_exhaustive()
    }
}

impl std::fmt::Debug for AccessoryMapStream {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AccessoryMapStream").finish_non_exhaustive()
    }
}

impl std::fmt::Debug for ScreenListStream {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ScreenListStream").finish_non_exhaustive()
    }
}

#[uniffi::export(async_runtime = "tokio")]
impl EventStream {
    /// Returns the next event, waiting until one arrives.
    ///
    /// Since: UniFFI SDK 0.2.1 (earliest tagged release).
    ///
    /// # Errors
    ///
    /// Returns `StreamEnd` when the stream closes, or a typed RPC or connection failure.
    #[uniffi::method]
    pub async fn next(&self) -> Result<Event, ClientError> {
        match next_until_closed(&self.closed, &self.inner).await {
            Some(Ok(event)) => Ok(event.into()),
            Some(Err(error)) => Err(error.into()),
            None => Err(ClientError::StreamEnd),
        }
    }
}

#[uniffi::export(async_runtime = "tokio")]
impl DeviceListStream {
    /// Returns the next device list, waiting until one arrives.
    ///
    /// Since: UniFFI SDK 0.2.1 (earliest tagged release).
    ///
    /// # Errors
    ///
    /// Returns `StreamEnd` when the stream closes, or a typed RPC or connection failure.
    #[uniffi::method]
    pub async fn next(&self) -> Result<Vec<Device>, ClientError> {
        match next_until_closed(&self.closed, &self.inner).await {
            Some(msg) => match msg {
                Ok(device_list) => Ok(device_list.into_iter().map(Into::into).collect()),
                Err(error) => Err(error.into()),
            },
            _ => Err(ClientError::StreamEnd),
        }
    }
}

#[uniffi::export(async_runtime = "tokio")]
impl ScreenListStream {
    /// Returns the next list of calibrated screens, waiting until one arrives.
    ///
    /// Since: Unreleased.
    ///
    /// # Errors
    ///
    /// Returns `StreamEnd` when the stream closes, or a typed RPC or connection failure.
    #[uniffi::method]
    pub async fn next(&self) -> Result<Vec<ScreenInfo>, ClientError> {
        match next_until_closed(&self.closed, &self.inner).await {
            Some(Ok(screens)) => Ok(screens.into_iter().map(Into::into).collect()),
            Some(Err(error)) => Err(error.into()),
            None => Err(ClientError::StreamEnd),
        }
    }
}

#[uniffi::export(async_runtime = "tokio")]
impl ShotDelayStream {
    /// Returns the next shot delay, in milliseconds, waiting until one arrives.
    ///
    /// Since: UniFFI SDK 0.2.1 (earliest tagged release).
    ///
    /// # Errors
    ///
    /// Returns `StreamEnd` when the stream closes, or a typed RPC or connection failure.
    #[uniffi::method]
    pub async fn next(&self) -> Result<u16, ClientError> {
        match next_until_closed(&self.closed, &self.inner).await {
            Some(msg) => match msg {
                Ok(delay) => Ok(delay),
                Err(error) => Err(error.into()),
            },
            _ => Err(ClientError::StreamEnd),
        }
    }
}

#[uniffi::export(async_runtime = "tokio")]
impl AccessoryMapStream {
    /// Returns the next accessory map, waiting until one arrives.
    ///
    /// Since: UniFFI SDK 0.2.1 (earliest tagged release).
    ///
    /// # Errors
    ///
    /// Returns `StreamEnd` when the stream closes, or a typed RPC or connection failure.
    #[uniffi::method]
    pub async fn next(&self) -> Result<Vec<crate::ffi_common::AccessoryMapEntry>, ClientError> {
        match next_until_closed(&self.closed, &self.inner).await {
            Some(msg) => match msg {
                Ok(map) => {
                    let entries: Vec<crate::ffi_common::AccessoryMapEntry> = map
                        .into_iter()
                        .map(|(k6, (info, connected))| {
                            let mut buf = [0u8; 8];
                            buf[..6].copy_from_slice(&k6);
                            let key = u64::from_le_bytes(buf);
                            crate::ffi_common::AccessoryMapEntry {
                                key,
                                status: crate::ffi_common::AccessoryStatus {
                                    info: info.into(),
                                    connected,
                                },
                            }
                        })
                        .collect();
                    Ok(entries)
                }
                Err(error) => Err(error.into()),
            },
            _ => Err(ClientError::StreamEnd),
        }
    }
}

#[uniffi::export(async_runtime = "tokio")]
impl Client {
    /// Creates a client that is not connected yet.
    ///
    /// Since: UniFFI SDK 0.2.1 (earliest tagged release).
    #[uniffi::constructor]
    pub fn new() -> Self {
        Self::default()
    }

    /// Closes the client, ending every stream and failing every pending and later call.
    ///
    /// Streams end with `StreamEnd`, and calls fail with `NotConnected`. This cannot be undone,
    /// and calling it again has no effect.
    ///
    /// Call it before the host unloads the code that awaits these calls, for example during a
    /// Unity domain reload or interpreter shutdown. Otherwise, a call that is still pending
    /// afterward calls back into unloaded code.
    ///
    /// Since: UniFFI SDK 0.3.0.
    #[uniffi::method]
    pub fn close(&self) {
        self.closed.cancel();
    }

    /// Connects to the hub on this computer.
    ///
    /// Since: UniFFI SDK 0.2.1 (earliest tagged release).
    ///
    /// # Errors
    ///
    /// Returns `NotConnected` if the client is closed, or a typed connection failure.
    #[uniffi::method]
    pub async fn connect(&self) -> Result<(), ClientError> {
        self.until_closed(async {
            let client = odyssey_hub_client::client::Client::connect().await?;
            let mut inner = self.inner.write().await;
            if self.closed.is_cancelled() {
                return Err(ClientError::NotConnected);
            }
            *inner = Some(client);
            Ok(())
        })
        .await
    }

    /// Returns the devices connected to the hub.
    ///
    /// Since: UniFFI SDK 0.2.1 (earliest tagged release).
    ///
    /// # Errors
    ///
    /// Returns `NotConnected` if the client is not connected or is closed, or a typed RPC or
    /// connection failure.
    #[uniffi::method]
    pub async fn get_device_list(&self) -> Result<Vec<Device>, ClientError> {
        self.until_closed(self.client().await?.get_device_list())
            .await
            .map(|dl| dl.into_iter().map(Into::into).collect())
    }

    /// Subscribes to the device list, which arrives once at the start and again after every
    /// change.
    ///
    /// Since: UniFFI SDK 0.2.1 (earliest tagged release).
    ///
    /// # Errors
    ///
    /// Returns `NotConnected` if the client is not connected or is closed, or a typed RPC or
    /// connection failure.
    #[uniffi::method]
    pub async fn subscribe_device_list(&self) -> Result<DeviceListStream, ClientError> {
        let client = self.client().await?;

        match self.until_closed(client.subscribe_device_list()).await {
            Ok(stream) => Ok(DeviceListStream {
                inner: Arc::new(Mutex::new(Box::pin(stream))),
                closed: self.closed.clone(),
            }),
            Err(error) => Err(error),
        }
    }

    /// Returns every configured accessory with its settings and whether it is connected.
    ///
    /// Since: UniFFI SDK 0.2.1 (earliest tagged release).
    ///
    /// # Errors
    ///
    /// Returns `NotConnected` if the client is not connected or is closed, or a typed RPC or
    /// connection failure.
    #[uniffi::method]
    pub async fn get_accessory_map(
        &self,
    ) -> Result<Vec<crate::ffi_common::AccessoryMapEntry>, ClientError> {
        self.until_closed(self.client().await?.get_accessory_map())
            .await
            .map(|map| {
                map.into_iter()
                    .map(|(k6, (info, connected))| {
                        let mut buf = [0u8; 8];
                        buf[..6].copy_from_slice(&k6);
                        let key = u64::from_le_bytes(buf);
                        crate::ffi_common::AccessoryMapEntry {
                            key,
                            status: crate::ffi_common::AccessoryStatus {
                                info: info.into(),
                                connected,
                            },
                        }
                    })
                    .collect()
            })
    }

    /// Subscribes to the accessory map, which arrives once at the start and again after every
    /// change.
    ///
    /// # Errors
    ///
    /// Returns `NotConnected` if the client is not connected or is closed, or a typed RPC or
    /// connection failure.
    ///
    /// Since: UniFFI SDK 0.2.1 (earliest tagged release).
    #[uniffi::method]
    pub async fn subscribe_accessory_map(&self) -> Result<AccessoryMapStream, ClientError> {
        let client = self.client().await?;

        match self.until_closed(client.subscribe_accessory_map()).await {
            Ok(stream) => Ok(AccessoryMapStream {
                inner: Arc::new(Mutex::new(Box::pin(stream))),
                closed: self.closed.clone(),
            }),
            Err(error) => Err(error),
        }
    }

    /// Subscribes to hub events and requests marker illumination for all screens.
    ///
    /// # Errors
    ///
    /// Returns `NotConnected` if the client is not connected or is closed, or a typed RPC or
    /// connection failure.
    ///
    /// Since: UniFFI SDK 0.2.1 (earliest tagged release).
    #[uniffi::method]
    pub async fn subscribe_events(&self) -> Result<EventStream, ClientError> {
        let client = self.client().await?;

        match self.until_closed(client.subscribe_events()).await {
            Ok(stream) => Ok(EventStream {
                inner: Arc::new(Mutex::new(Box::pin(stream))),
                closed: self.closed.clone(),
            }),
            Err(error) => Err(error),
        }
    }

    /// Subscribes to the shot delay of `device`, which arrives once at the start and again after
    /// every change.
    ///
    /// # Errors
    ///
    /// Returns `InvalidArgument` if the device data is invalid, `NotConnected` if the client is
    /// closed, or a typed RPC or connection failure.
    ///
    /// Since: UniFFI SDK 0.2.1 (earliest tagged release).
    #[uniffi::method]
    pub async fn subscribe_shot_delay(
        &self,
        device: Device,
    ) -> Result<ShotDelayStream, ClientError> {
        let device = self.device(device).await?;
        match self.until_closed(device.subscribe_shot_delay()).await {
            Ok(stream) => Ok(ShotDelayStream {
                inner: Arc::new(Mutex::new(Box::pin(stream))),
                closed: self.closed.clone(),
            }),
            Err(error) => Err(error),
        }
    }
    /// Sends `data` to `device` under vendor tag `tag`.
    ///
    /// # Errors
    ///
    /// Returns `InvalidArgument` if the device data is invalid, `NotConnected` if the client is
    /// closed, or a typed RPC or connection failure.
    ///
    /// Since: UniFFI SDK 0.2.1 (earliest tagged release).
    #[uniffi::method]
    pub async fn write_vendor(
        &self,
        device: Device,
        tag: u8,
        data: Vec<u8>,
    ) -> Result<(), ClientError> {
        self.until_closed(self.device(device).await?.write_vendor(tag, data))
            .await
    }

    /// Restores the saved zero of `device`, or removes its zero if none is saved.
    ///
    /// Returns how it ended. Every connected app also gets a `ZeroResult` device event.
    ///
    /// # Errors
    ///
    /// Returns `InvalidArgument` if the device data is invalid, `NotConnected` if the client is
    /// closed, or a typed RPC or connection failure.
    ///
    /// Since: UniFFI SDK 0.2.1 (earliest tagged release).
    #[uniffi::method]
    pub async fn reset_zero(&self, device: Device) -> Result<ZeroOutcome, ClientError> {
        self.until_closed(self.device(device).await?.reset_zero())
            .await
            .map(Into::into)
    }

    /// Zeroes `device` so that its aimpoint lands on `target`.
    ///
    /// `translation` is where the sight line starts relative to the tracker, in meters. Returns
    /// how it ended. Every connected app also gets a `ZeroResult` device event.
    ///
    /// # Errors
    ///
    /// Returns `InvalidArgument` if the device data is invalid, `NotConnected` if the client is
    /// closed, or a typed RPC or connection failure.
    ///
    /// Since: UniFFI SDK 0.2.1 (earliest tagged release).
    #[uniffi::method]
    pub async fn zero(
        &self,
        device: Device,
        translation: crate::funny::Vector3f32,
        target: crate::funny::Vector2f32,
    ) -> Result<ZeroOutcome, ClientError> {
        let translation = odyssey_hub_server_interface::Vector3 {
            x: translation.x,
            y: translation.y,
            z: translation.z,
        };
        let target = odyssey_hub_server_interface::Vector2 {
            x: target.x,
            y: target.y,
        };

        self.until_closed(self.device(device).await?.zero(translation, target, None))
            .await
            .map(Into::into)
    }

    /// Zeroes `device` so that its aimpoint lands on `target`, keeping its sight offset.
    ///
    /// The hub changes only the angle of the zero. With `tracking_event`, it uses that event's
    /// pose, such as the one your app checked the aim with. Without it, it uses the device's
    /// current tracking. Returns how it ended. Every connected app also gets a `ZeroResult`
    /// device event.
    ///
    /// This call uses a hub service that has no compatibility promise, so a release of Odyssey
    /// Desktop can remove it. Odyssey Desktop 0.7.5 and earlier don't have it. Without it, the
    /// call fails with `DesktopTooOld` as the reason. Call `zero` in that case, which replaces the
    /// sight offset.
    ///
    /// # Errors
    ///
    /// Returns `InvalidArgument` if the device data or the screen of `tracking_event` is invalid,
    /// `NotConnected` if the client is closed, or a typed RPC or connection failure.
    ///
    /// Since: UniFFI SDK 0.4.2.
    #[uniffi::method]
    pub async fn rezero(
        &self,
        device: Device,
        target: crate::funny::Vector2f32,
        tracking_event: Option<crate::ffi_common::TrackingEvent>,
    ) -> Result<ZeroOutcome, ClientError> {
        let target = odyssey_hub_server_interface::Vector2 {
            x: target.x,
            y: target.y,
        };
        let tracking_event = tracking_event.map(TryInto::try_into).transpose()?;
        self.until_closed(self.device(device).await?.rezero(target, tracking_event))
            .await
            .map(Into::into)
    }

    /// Saves the current zero of `device` so that it survives restarts.
    ///
    /// Returns how it ended. Every connected app also gets a `SaveZeroResult` device event.
    ///
    /// # Errors
    ///
    /// Returns `InvalidArgument` if the device data is invalid, `NotConnected` if the client is
    /// closed, or a typed RPC or connection failure.
    ///
    /// Since: UniFFI SDK 0.4.2.
    #[uniffi::method]
    pub async fn save_zero(&self, device: Device) -> Result<ZeroOutcome, ClientError> {
        self.until_closed(self.device(device).await?.save_zero())
            .await
            .map(Into::into)
    }

    /// Sets the shot delay of `device` back to the default and returns it, in milliseconds.
    ///
    /// # Errors
    ///
    /// Returns `InvalidArgument` if the device data is invalid, `NotConnected` if the client is
    /// closed, or a typed RPC or connection failure.
    ///
    /// Since: UniFFI SDK 0.2.1 (earliest tagged release).
    #[uniffi::method]
    pub async fn reset_shot_delay(&self, device: Device) -> Result<u16, ClientError> {
        self.until_closed(self.device(device).await?.reset_shot_delay())
            .await
    }

    /// Returns the shot delay of `device`, in milliseconds.
    ///
    /// # Errors
    ///
    /// Returns `InvalidArgument` if the device data is invalid, `NotConnected` if the client is
    /// closed, or a typed RPC or connection failure.
    ///
    /// Since: UniFFI SDK 0.2.1 (earliest tagged release).
    #[uniffi::method]
    pub async fn get_shot_delay(&self, device: Device) -> Result<u16, ClientError> {
        self.until_closed(self.device(device).await?.get_shot_delay())
            .await
    }

    /// Sets the shot delay of `device` to `delay_ms` milliseconds.
    ///
    /// To keep it after a restart, call `save_shot_delay`.
    ///
    /// # Errors
    ///
    /// Returns `InvalidArgument` if the device data is invalid, `NotConnected` if the client is
    /// closed, or a typed RPC or connection failure.
    ///
    /// Since: UniFFI SDK 0.2.1 (earliest tagged release).
    #[uniffi::method]
    pub async fn set_shot_delay(&self, device: Device, delay_ms: u16) -> Result<(), ClientError> {
        self.until_closed(self.device(device).await?.set_shot_delay(delay_ms))
            .await
    }

    /// Saves the current shot delay of `device` so that it survives restarts.
    ///
    /// # Errors
    ///
    /// Returns `InvalidArgument` if the device data is invalid, `NotConnected` if the client is
    /// closed, or a typed RPC or connection failure.
    ///
    /// Since: UniFFI SDK 0.2.1 (earliest tagged release).
    #[uniffi::method]
    pub async fn save_shot_delay(&self, device: Device) -> Result<(), ClientError> {
        self.until_closed(self.device(device).await?.save_shot_delay())
            .await
    }

    /// Returns the corners of screen `screen_id`, in meters, from its calibration.
    ///
    /// # Errors
    ///
    /// Returns `NotConnected` if the client is not connected or is closed, or a typed RPC or
    /// connection failure.
    ///
    /// Since: UniFFI SDK 0.2.1 (earliest tagged release).
    #[uniffi::method]
    pub async fn get_screen_info_by_id(&self, screen_id: u8) -> Result<ScreenInfo, ClientError> {
        self.until_closed(self.client().await?.get_screen_info_by_id(screen_id.into()))
            .await
            .map(Into::into)
    }

    /// Returns every calibrated screen, by ID, with its corners in meters.
    ///
    /// # Errors
    ///
    /// Returns `NotConnected` if the client is not connected or is closed, or a typed RPC or
    /// connection failure. Odyssey Desktop 0.7.5 and earlier don't have this call, so it fails with
    /// `DesktopTooOld` as the reason.
    ///
    /// Since: Unreleased.
    #[uniffi::method]
    pub async fn get_screen_list(&self) -> Result<Vec<ScreenInfo>, ClientError> {
        self.until_closed(self.client().await?.get_screen_list())
            .await
            .map(|screens| screens.into_iter().map(Into::into).collect())
    }

    /// Subscribes to the list of calibrated screens, which arrives once at the start and again
    /// after every calibration. A calibration can leave the corners as they were.
    ///
    /// # Errors
    ///
    /// Returns `NotConnected` if the client is not connected or is closed, or a typed RPC or
    /// connection failure. Odyssey Desktop 0.7.5 and earlier don't have this call, so it fails with
    /// `DesktopTooOld` as the reason.
    ///
    /// Since: Unreleased.
    #[uniffi::method]
    pub async fn subscribe_screen_list(&self) -> Result<ScreenListStream, ClientError> {
        let client = self.client().await?;
        let stream = self.until_closed(client.subscribe_screen_list()).await?;
        Ok(ScreenListStream {
            inner: Arc::new(Mutex::new(Box::pin(stream))),
            closed: self.closed.clone(),
        })
    }

    /// Reads one sensor register on `device`.
    ///
    /// # Errors
    ///
    /// Returns `InvalidArgument` if the device data is invalid, `NotConnected` if the client is
    /// closed, or a typed RPC or connection failure.
    ///
    /// Since: UniFFI SDK 0.2.1 (earliest tagged release).
    #[uniffi::method]
    pub async fn read_register(
        &self,
        device: Device,
        port: u8,
        bank: u8,
        address: u8,
    ) -> Result<u8, ClientError> {
        self.until_closed(
            self.device(device)
                .await?
                .read_register(port, bank, address),
        )
        .await
    }

    /// Writes one sensor register on `device`.
    ///
    /// # Errors
    ///
    /// Returns `InvalidArgument` if the device data is invalid, `NotConnected` if the client is
    /// closed, or a typed RPC or connection failure.
    ///
    /// Since: UniFFI SDK 0.2.1 (earliest tagged release).
    #[uniffi::method]
    pub async fn write_register(
        &self,
        device: Device,
        port: u8,
        bank: u8,
        address: u8,
        data: u8,
    ) -> Result<(), ClientError> {
        self.until_closed(
            self.device(device)
                .await?
                .write_register(port, bank, address, data),
        )
        .await
    }

    /// Saves the current settings of `device` to its flash memory.
    ///
    /// # Errors
    ///
    /// Returns `InvalidArgument` if the device data is invalid, `NotConnected` if the client is
    /// closed, or a typed RPC or connection failure.
    ///
    /// Since: UniFFI SDK 0.2.1 (earliest tagged release).
    #[uniffi::method]
    pub async fn flash_settings(&self, device: Device) -> Result<(), ClientError> {
        self.until_closed(self.device(device).await?.flash_settings())
            .await
    }

    /// Has the accessory with `key` in the accessory map belong to `assignment`, or to nothing.
    ///
    /// # Errors
    ///
    /// Returns `InvalidArgument` if `key` or `assignment` is invalid, `NotConnected` if the client
    /// is closed, or a typed RPC or connection failure. The gRPC status is 5 (`NOT_FOUND`) if the
    /// accessory isn't in the map, and 3 (`INVALID_ARGUMENT`) if its type doesn't go with
    /// `assignment`.
    ///
    /// Since: Unreleased.
    #[uniffi::method]
    pub async fn assign_accessory(
        &self,
        key: u64,
        assignment: Option<crate::ffi_common::AccessoryAssignment>,
    ) -> Result<(), ClientError> {
        let address = accessory_address(key)?;
        let assignment = assignment.map(TryInto::try_into).transpose()?;
        self.until_closed(self.client().await?.assign_accessory(address, assignment))
            .await
    }

    /// Forgets the accessory with `key` in the accessory map. To use it again, the user has to add
    /// it again.
    ///
    /// # Errors
    ///
    /// Returns `InvalidArgument` if `key` is invalid, `NotConnected` if the client is closed, or a
    /// typed RPC or connection failure. The gRPC status is 5 (`NOT_FOUND`) if the accessory isn't
    /// in the map.
    ///
    /// Since: Unreleased.
    #[uniffi::method]
    pub async fn forget_accessory(&self, key: u64) -> Result<(), ClientError> {
        let address = accessory_address(key)?;
        self.until_closed(self.client().await?.forget_accessory(address))
            .await
    }

    /// Deprecated: replaces the saved settings of every accessory with `entries`. A change that
    /// another app or the user made since you read the map is lost, and accessories that aren't in
    /// `entries` are forgotten. Call `assign_accessory` or `forget_accessory` instead.
    ///
    /// # Errors
    ///
    /// Returns `InvalidArgument` if the accessory data is invalid, `NotConnected` if the client is
    /// closed, or a typed RPC or connection failure.
    #[uniffi::method]
    pub async fn update_accessory_info_map(
        &self,
        entries: Vec<crate::ffi_common::AccessoryInfoMapEntry>,
    ) -> Result<(), ClientError> {
        let map: odyssey_hub_common::accessory::AccessoryInfoMap = entries
            .into_iter()
            .map(|entry| Ok((accessory_address(entry.key)?, entry.info.try_into()?)))
            .collect::<Result<_, ClientError>>()?;

        self.until_closed(self.client().await?.update_accessory_info_map(map))
            .await
    }
}

/// The address behind a key of the accessory map.
fn accessory_address(key: u64) -> Result<[u8; 6], ClientError> {
    match key.to_le_bytes() {
        [a, b, c, d, e, f, 0, 0] => Ok([a, b, c, d, e, f]),
        _ => Err(ClientError::InvalidArgument {
            message: "accessory key must fit in 48 bits".to_string(),
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ffi_common::{
        AccessoryAssignment, AccessoryInfo, AccessoryInfoMapEntry, AccessoryType,
    };

    #[test]
    fn stream_errors_preserve_status_and_differ_from_eof() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("test runtime");
        let stream = EventStream {
            inner: Arc::new(Mutex::new(Box::pin(futures::stream::iter([Err(
                RpcError::from(tonic::Status::permission_denied("device is locked")),
            )])))),
            closed: CancellationToken::new(),
        };

        runtime.block_on(async {
            match stream.next().await {
                Err(ClientError::RpcFailure { source }) => {
                    assert_eq!(source.code(), tonic::Code::PermissionDenied as u32);
                    assert_eq!(source.message(), "device is locked");
                    let status = std::error::Error::source(source.as_ref())
                        .expect("typed status source")
                        .downcast_ref::<tonic::Status>()
                        .expect("original gRPC status");
                    assert_eq!(status.code(), tonic::Code::PermissionDenied);
                }
                _ => panic!("expected an RPC failure, not EOF or NotConnected"),
            }
            assert!(matches!(stream.next().await, Err(ClientError::StreamEnd)));
        });
    }

    #[test]
    fn a_failure_says_what_an_app_can_do() {
        let missing_call = RpcError::from(tonic::Status::unimplemented(""));
        let ClientError::RpcFailure { source } = missing_call.into() else {
            panic!("the hub answered");
        };
        assert_eq!(source.reason(), Some(FailureReason::DesktopTooOld));
    }

    #[test]
    fn oversized_accessory_keys_are_rejected_before_rpc() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("test runtime");
        let result = runtime.block_on(Client::new().update_accessory_info_map(vec![
            AccessoryInfoMapEntry {
                key: 1 << 48,
                info: AccessoryInfo {
                    name: "accessory".to_string(),
                    ty: AccessoryType::DryFireMag,
                    assignment: None,
                    screen_id: None,
                    radio: None,
                },
            },
        ]));
        assert!(matches!(result, Err(ClientError::InvalidArgument { .. })));
        let result = runtime.block_on(Client::new().forget_accessory(1 << 48));
        assert!(matches!(result, Err(ClientError::InvalidArgument { .. })));
        let five_bytes = AccessoryAssignment::Device { uuid: vec![1; 5] };
        let result = runtime.block_on(Client::new().assign_accessory(1, Some(five_bytes)));
        assert!(matches!(result, Err(ClientError::InvalidArgument { .. })));
    }

    #[test]
    fn unconnected_client_reports_not_connected() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("test runtime");
        let client = Client::new();
        assert!(matches!(
            runtime.block_on(client.get_device_list()),
            Err(ClientError::NotConnected)
        ));
        assert!(matches!(
            runtime.block_on(client.subscribe_events()),
            Err(ClientError::NotConnected)
        ));
    }

    #[test]
    fn close_ends_pending_streams_and_later_calls() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("test runtime");
        let client = Client::new();
        let stream = Arc::new(EventStream {
            inner: Arc::new(Mutex::new(futures::stream::pending().boxed())),
            closed: client.closed.clone(),
        });

        runtime.block_on(async {
            let first = tokio::spawn({
                let stream = Arc::clone(&stream);
                async move { stream.next().await }
            });
            let queued = tokio::spawn({
                let stream = Arc::clone(&stream);
                async move { stream.next().await }
            });
            tokio::task::yield_now().await;
            client.close();
            client.close();
            for pending in [first, queued] {
                let result = tokio::time::timeout(std::time::Duration::from_secs(5), pending)
                    .await
                    .expect("next() ends after close")
                    .expect("next() task");
                assert!(matches!(result, Err(ClientError::StreamEnd)));
            }
            let connect = tokio::time::timeout(std::time::Duration::from_secs(5), client.connect())
                .await
                .expect("connect() ends after close");
            assert!(matches!(connect, Err(ClientError::NotConnected)));
            assert!(client.inner.read().await.is_none());
        });
    }
}
