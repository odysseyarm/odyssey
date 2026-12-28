use std::ffi::c_void;
use std::sync::Arc;

use futures_util::stream::StreamExt as _;
use odyssey_hub_client::client::{Client as NativeClient, FailureReason};
use parking_lot::Mutex;
use tokio_util::sync::CancellationToken;

use crate::Handle;

/// Caller data passed back unchanged to a callback.
///
/// Since: FFI SDK 0.1.0 (earliest tagged release).
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct UserObj {
    pub ptr: *const c_void,
}

/// An opaque, thread-safe client handle.
///
/// Calls borrow the handle only until they return. Asynchronous work owns its connection
/// snapshot.
///
/// Since: FFI SDK 0.1.0 (earliest tagged release).
#[derive(Default)]
pub struct Client {
    inner: Arc<Mutex<State>>,
}

impl std::fmt::Debug for Client {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Client").finish_non_exhaustive()
    }
}

#[derive(Default)]
struct State {
    client: Option<NativeClient>,
    /// Shared by every subscription started since the last stop. `client_stop_stream`
    /// cancels it, and the next subscription replaces it (`subscription_snapshot`).
    end_token: CancellationToken,
}

impl Client {
    fn snapshot(&self) -> Option<NativeClient> {
        self.inner.lock().client.clone()
    }

    /// Returns the connection and the token that a new subscription ends on.
    ///
    /// A cancelled token is replaced first, so a subscription started after a stop
    /// is not cancelled on arrival, and a later stop still reaches it. Token and
    /// reset happen under one lock, so a concurrent stop cancels either the old
    /// token before the reset or the new one after it.
    fn subscription_snapshot(&self) -> (Option<NativeClient>, CancellationToken) {
        let mut inner = self.inner.lock();
        if inner.end_token.is_cancelled() {
            inner.end_token = CancellationToken::default();
        }
        (inner.client.clone(), inner.end_token.clone())
    }
}

// SAFETY: C callbacks may run on runtime worker threads. The API requires userdata to stay valid
// and thread-safe until completion.
unsafe impl Send for UserObj {}

/// Since: FFI SDK 0.1.0 (earliest tagged release).
#[repr(C)]
#[derive(Debug, PartialEq, Eq)]
pub enum ClientError {
    /// The call succeeded.
    None,
    /// The client has not connected.
    NotConnected,
    /// A stream closed without an error.
    StreamEnd,
    /// Odyssey Desktop isn't running, or closed before it answered.
    ConnectFailure,
    /// A request or stream failed for another reason.
    ///
    /// Since: FFI SDK 0.1.1.
    RpcFailure,
    /// This Odyssey Desktop is too old for the call. Ask the user to update it.
    ///
    /// Since: Unreleased.
    DesktopTooOld,
    /// The device isn't in the device list, or left it before the call was done.
    ///
    /// Since: Unreleased.
    DeviceGone,
    /// The device is in the list, but has no connection right now that the call can use.
    ///
    /// Since: Unreleased.
    DeviceNotConnected,
    /// The device uses the exposure that its screens share, which the call would change. Give the
    /// device an exposure of its own in Odyssey Desktop first.
    ///
    /// Since: Unreleased.
    SharedExposure,
}

impl From<Option<FailureReason>> for ClientError {
    fn from(reason: Option<FailureReason>) -> Self {
        match reason {
            Some(FailureReason::HubNotRunning) => Self::ConnectFailure,
            Some(FailureReason::HubTooOld) => Self::DesktopTooOld,
            Some(FailureReason::DeviceGone) => Self::DeviceGone,
            Some(FailureReason::DeviceNotConnected) => Self::DeviceNotConnected,
            Some(FailureReason::SharedExposure) => Self::SharedExposure,
            None => Self::RpcFailure,
        }
    }
}

impl From<odyssey_hub_client::client::ClientError> for ClientError {
    fn from(error: odyssey_hub_client::client::ClientError) -> Self {
        error.reason().into()
    }
}

impl From<odyssey_hub_client::client::RpcError> for ClientError {
    fn from(error: odyssey_hub_client::client::RpcError) -> Self {
        error.reason().into()
    }
}

/// How a change to a device's zero ended.
///
/// Since: Unreleased.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ZeroOutcome {
    Done,
    /// Nobody knows where the device is, because its camera doesn't see the markers of a
    /// calibrated screen. Its zero is as before.
    NoAim,
    /// Odyssey Desktop took the request and didn't say how it ended. Versions up to 0.7.5 only
    /// send a `ZeroResult` device event. Also passed with an error.
    Unknown,
}

impl From<odyssey_hub_common::zero::ZeroOutcome> for ZeroOutcome {
    fn from(outcome: odyssey_hub_common::zero::ZeroOutcome) -> Self {
        use odyssey_hub_common::zero::ZeroOutcome as Hub;

        match outcome {
            Hub::Done => Self::Done,
            Hub::NoAim => Self::NoAim,
            // The SDK has no call that saves a zero or puts one back.
            Hub::NotSaved(_) | Hub::NothingToPutBack | Hub::Unknown => Self::Unknown,
        }
    }
}

/// Creates a client that is not connected yet.
///
/// Since: FFI SDK 0.1.0 (earliest tagged release).
#[unsafe(no_mangle)]
pub extern "C" fn client_new() -> *mut Client {
    Box::into_raw(Box::new(Client::default()))
}

/// Frees a client created by `client_new`.
///
/// # Safety
///
/// `client` must be null or an owned handle from `client_new`, not in use by another call.
///
/// Since: FFI SDK 0.1.0 (earliest tagged release).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn client_free(client: *mut Client) {
    if !client.is_null() {
        // SAFETY: The API requires `client` to be an owned handle not in use.
        unsafe {
            drop(Box::from_raw(client));
        }
    }
}

/// Connects the client to the hub on this computer and passes the result to `callback`.
///
/// # Safety
///
/// * `handle` must be a live runtime from `rt_init`.
/// * `client` must be a live client from `client_new`.
/// * `userdata` must be thread-safe and stay valid until the operation's final callback.
///
/// See the crate's ownership contract for the full rules.
///
/// Since: FFI SDK 0.1.0 (earliest tagged release).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn client_connect(
    handle: *const Handle,
    client: *mut Client,
    userdata: UserObj,
    callback: extern "C" fn(UserObj, ClientError),
) {
    // SAFETY: The API requires `handle` to be a live runtime handle.
    let handle = unsafe { &*handle };
    let _guard = handle.tokio_rt.enter();

    // SAFETY: The API requires `client` to be a live handle not freed concurrently.
    let state = Arc::clone(&unsafe { &*client }.inner);

    tokio::spawn(async move {
        match NativeClient::connect().await {
            Ok(client) => {
                // Keep the cancellation token stored in the handle: stop/start
                // may have changed it while the connection was being opened.
                state.lock().client = Some(client);
                callback(userdata, ClientError::None);
            }
            Err(_) => callback(userdata, ClientError::ConnectFailure),
        }
    });
}

/// Gets the devices connected to the hub and passes them to `callback`.
///
/// The device array is borrowed only for the duration of the callback.
/// To keep any devices, copy them before the callback returns. Do not free the array. An empty
/// list is passed as null.
///
/// # Safety
///
/// * `handle` must be a live runtime from `rt_init`.
/// * `client` must be a live client from `client_new`.
/// * `userdata` must be thread-safe and stay valid until the operation's final callback.
///
/// See the crate's ownership contract for the full rules.
///
/// Since: FFI SDK 0.1.0 (earliest tagged release).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn client_get_device_list(
    handle: *const Handle,
    client: *mut Client,
    userdata: UserObj,
    callback: extern "C" fn(UserObj, ClientError, *mut crate::device::Device, usize),
) {
    // SAFETY: The API requires `handle` to be a live runtime handle.
    let handle = unsafe { &*handle };
    let _guard = handle.tokio_rt.enter();
    // SAFETY: The API requires `client` to be a live handle not freed concurrently.
    let client = unsafe { &*client }.snapshot();

    tokio::spawn(async move {
        let Some(client) = client else {
            return callback(userdata, ClientError::NotConnected, std::ptr::null_mut(), 0);
        };
        let result = client.get_device_list().await;
        match result {
            Ok(devices) => {
                let mut devices: Vec<crate::device::Device> =
                    devices.into_iter().map(Into::into).collect();
                let len = devices.len();
                let ptr = if devices.is_empty() {
                    std::ptr::null_mut()
                } else {
                    devices.as_mut_ptr()
                };
                callback(userdata, ClientError::None, ptr, len);
            }
            Err(error) => callback(userdata, error.into(), std::ptr::null_mut(), 0),
        }
    });
}

/// Starts an event subscription.
///
/// `callback` runs once for each event, then once more with an error when the stream ends.
/// A subscription started after a stop uses a new cancellation token. The handle's token is
/// reset before the snapshot is taken, so later stops still reach this subscription.
///
/// # Safety
///
/// * `handle` must be a live runtime from `rt_init`.
/// * `client` must be a live client from `client_new`.
/// * `userdata` must be thread-safe and stay valid until the operation's final callback.
///
/// See the crate's ownership contract for the full rules.
///
/// Since: FFI SDK 0.1.0 (earliest tagged release).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn client_start_stream(
    handle: *const Handle,
    client: *mut Client,
    userdata: UserObj,
    callback: extern "C" fn(UserObj, ClientError, std::mem::MaybeUninit<crate::event::Event>),
) {
    // SAFETY: The API requires `handle` to be a live runtime handle.
    let handle = unsafe { &*handle };
    let _guard = handle.tokio_rt.enter();

    // SAFETY: The API requires `client` to be a live handle not freed concurrently.
    let (client, end_token) = unsafe { &*client }.subscription_snapshot();

    tokio::spawn(async move {
        let Some(client) = client else {
            return callback(
                userdata,
                ClientError::NotConnected,
                std::mem::MaybeUninit::uninit(),
            );
        };
        match client.subscribe_events().await {
            Ok(stream) => {
                // Cancellation ends the stream, reported as `StreamEnd`.
                let mut stream = std::pin::pin!(stream.take_until(end_token.cancelled_owned()));
                loop {
                    match stream.next().await {
                        Some(Ok(event)) => {
                            let Ok(event) = crate::event::Event::try_from(event) else {
                                continue;
                            };
                            callback(
                                userdata,
                                ClientError::None,
                                std::mem::MaybeUninit::new(event),
                            );
                        }
                        None => {
                            callback(
                                userdata,
                                ClientError::StreamEnd,
                                std::mem::MaybeUninit::uninit(),
                            );
                            break;
                        }
                        Some(Err(error)) => {
                            callback(userdata, error.into(), std::mem::MaybeUninit::uninit());
                            break;
                        }
                    }
                }
            }
            Err(error) => {
                callback(userdata, error.into(), std::mem::MaybeUninit::uninit());
            }
        }
    });
}

/// Requests cancellation of every active subscription.
///
/// Terminal callbacks run asynchronously, so consumers must wait for them before freeing
/// callback userdata.
///
/// # Safety
///
/// `client` must be a live handle. `_handle` is unused and may be null.
///
/// Since: FFI SDK 0.1.0 (earliest tagged release).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn client_stop_stream(_handle: *const Handle, client: *mut Client) {
    // SAFETY: The API requires `client` to be a live handle not freed concurrently.
    let client = unsafe { &*client };
    client.inner.lock().end_token.cancel();
}

/// Reads one sensor register on `device` and passes its value to `callback`.
///
/// # Safety
///
/// * `handle` must be a live runtime from `rt_init`.
/// * `client` must be a live client from `client_new`.
/// * `userdata` must be thread-safe and stay valid until the operation's final callback.
///
/// See the crate's ownership contract for the full rules.
///
/// Since: FFI SDK 0.1.0 (earliest tagged release).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn client_read_register(
    handle: *const Handle,
    client: *mut Client,
    userdata: UserObj,
    device: crate::device::Device,
    port: u8,
    bank: u8,
    address: u8,
    callback: extern "C" fn(UserObj, ClientError, u8),
) {
    // SAFETY: The API requires `handle` to be a live runtime handle.
    let handle = unsafe { &*handle };
    let _guard = handle.tokio_rt.enter();
    // SAFETY: The API requires `client` to be a live handle not freed concurrently.
    let client = unsafe { &*client }.snapshot();

    tokio::spawn(async move {
        let Some(client) = client else {
            return callback(userdata, ClientError::NotConnected, 0);
        };
        match client
            .device(device.into())
            .read_register(port, bank, address)
            .await
        {
            Ok(data) => callback(userdata, ClientError::None, data),
            Err(error) => callback(userdata, error.into(), 0),
        }
    });
}

/// Writes one sensor register on `device`.
///
/// # Safety
///
/// * `handle` must be a live runtime from `rt_init`.
/// * `client` must be a live client from `client_new`.
/// * `userdata` must be thread-safe and stay valid until the operation's final callback.
///
/// See the crate's ownership contract for the full rules.
///
/// Since: FFI SDK 0.1.0 (earliest tagged release).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn client_write_register(
    handle: *const Handle,
    client: *mut Client,
    userdata: UserObj,
    device: crate::device::Device,
    port: u8,
    bank: u8,
    address: u8,
    data: u8,
    callback: extern "C" fn(UserObj, ClientError),
) {
    // SAFETY: The API requires `handle` to be a live runtime handle.
    let handle = unsafe { &*handle };
    let _guard = handle.tokio_rt.enter();
    // SAFETY: The API requires `client` to be a live handle not freed concurrently.
    let client = unsafe { &*client }.snapshot();

    tokio::spawn(async move {
        let Some(client) = client else {
            return callback(userdata, ClientError::NotConnected);
        };
        let result = client
            .device(device.into())
            .write_register(port, bank, address, data)
            .await;
        let error = match result {
            Ok(()) => ClientError::None,
            Err(error) => ClientError::from(error),
        };
        callback(userdata, error);
    });
}

/// Saves the current settings of `device` to its flash memory.
///
/// # Safety
///
/// * `handle` must be a live runtime from `rt_init`.
/// * `client` must be a live client from `client_new`.
/// * `userdata` must be thread-safe and stay valid until the operation's final callback.
///
/// See the crate's ownership contract for the full rules.
///
/// Since: FFI SDK 0.1.0 (earliest tagged release).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn client_flash_settings(
    handle: *const Handle,
    client: *mut Client,
    userdata: UserObj,
    device: crate::device::Device,
    callback: extern "C" fn(UserObj, ClientError),
) {
    // SAFETY: The API requires `handle` to be a live runtime handle.
    let handle = unsafe { &*handle };
    let _guard = handle.tokio_rt.enter();
    // SAFETY: The API requires `client` to be a live handle not freed concurrently.
    let client = unsafe { &*client }.snapshot();

    tokio::spawn(async move {
        let Some(client) = client else {
            return callback(userdata, ClientError::NotConnected);
        };
        let result = client.device(device.into()).flash_settings().await;
        let error = match result {
            Ok(()) => ClientError::None,
            Err(error) => ClientError::from(error),
        };
        callback(userdata, error);
    });
}

/// Restores the saved zero of `device`, or removes its zero if none is saved.
///
/// Passes how it ended to `callback`. Every connected app also gets a `ZeroResult` device event.
///
/// # Safety
///
/// * `handle` must be a live runtime from `rt_init`.
/// * `client` must be a live client from `client_new`.
/// * `userdata` must be thread-safe and stay valid until the operation's final callback.
///
/// See the crate's ownership contract for the full rules.
///
/// Since: FFI SDK 0.1.0 (earliest tagged release).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn client_reset_zero(
    handle: *const Handle,
    client: *mut Client,
    userdata: UserObj,
    device: crate::device::Device,
    callback: extern "C" fn(UserObj, ClientError, ZeroOutcome),
) {
    // SAFETY: The API requires `handle` to be a live runtime handle.
    let handle = unsafe { &*handle };
    let _guard = handle.tokio_rt.enter();
    // SAFETY: The API requires `client` to be a live handle not freed concurrently.
    let client = unsafe { &*client }.snapshot();

    tokio::spawn(async move {
        let Some(client) = client else {
            return callback(userdata, ClientError::NotConnected, ZeroOutcome::Unknown);
        };
        match client.device(device.into()).reset_zero().await {
            Ok(outcome) => callback(userdata, ClientError::None, outcome.into()),
            Err(error) => callback(userdata, error.into(), ZeroOutcome::Unknown),
        }
    });
}

/// Zeroes `device` so that its aimpoint lands on `target`.
///
/// `translation` is where the sight line starts relative to the tracker, in meters.
///
/// Passes how it ended to `callback`. Every connected app also gets a `ZeroResult` device event.
///
/// # Safety
///
/// * `handle` must be a live runtime from `rt_init`.
/// * `client` must be a live client from `client_new`.
/// * `userdata` must be thread-safe and stay valid until the operation's final callback.
///
/// See the crate's ownership contract for the full rules.
///
/// Since: FFI SDK 0.1.0 (earliest tagged release).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn client_zero(
    handle: *const Handle,
    client: *mut Client,
    userdata: UserObj,
    device: crate::device::Device,
    translation: crate::funny::Vector3f32,
    target: crate::funny::Vector2f32,
    callback: extern "C" fn(UserObj, ClientError, ZeroOutcome),
) {
    // SAFETY: The API requires `handle` to be a live runtime handle.
    let handle = unsafe { &*handle };
    let _guard = handle.tokio_rt.enter();
    // SAFETY: The API requires `client` to be a live handle not freed concurrently.
    let client = unsafe { &*client }.snapshot();

    let translation = odyssey_hub_server_interface::Vector3 {
        x: translation.x,
        y: translation.y,
        z: translation.z,
    };
    let target = odyssey_hub_server_interface::Vector2 {
        x: target.x,
        y: target.y,
    };

    tokio::spawn(async move {
        let Some(client) = client else {
            return callback(userdata, ClientError::NotConnected, ZeroOutcome::Unknown);
        };
        let result = client
            .device(device.into())
            .zero(translation, target, None)
            .await;
        match result {
            Ok(outcome) => callback(userdata, ClientError::None, outcome.into()),
            Err(error) => callback(userdata, error.into(), ZeroOutcome::Unknown),
        }
    });
}

/// Sets the shot delay of `device` back to the default and passes it, in milliseconds, to
/// `callback`.
///
/// # Safety
///
/// * `handle` must be a live runtime from `rt_init`.
/// * `client` must be a live client from `client_new`.
/// * `userdata` must be thread-safe and stay valid until the operation's final callback.
///
/// See the crate's ownership contract for the full rules.
///
/// Since: FFI SDK 0.1.0 (earliest tagged release).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn client_reset_shot_delay(
    handle: *const Handle,
    client: *mut Client,
    userdata: UserObj,
    device: crate::device::Device,
    callback: extern "C" fn(UserObj, ClientError, u16),
) {
    // SAFETY: The API requires `handle` to be a live runtime handle.
    let handle = unsafe { &*handle };
    let _guard = handle.tokio_rt.enter();
    // SAFETY: The API requires `client` to be a live handle not freed concurrently.
    let client = unsafe { &*client }.snapshot();

    tokio::spawn(async move {
        let Some(client) = client else {
            return callback(userdata, ClientError::NotConnected, 0);
        };
        let result = client.device(device.into()).reset_shot_delay().await;

        match result {
            Ok(delay) => callback(userdata, ClientError::None, delay),
            Err(error) => callback(userdata, error.into(), 0),
        }
    });
}

/// Passes the shot delay of `device`, in milliseconds, to `callback`.
///
/// # Safety
///
/// * `handle` must be a live runtime from `rt_init`.
/// * `client` must be a live client from `client_new`.
/// * `userdata` must be thread-safe and stay valid until the operation's final callback.
///
/// See the crate's ownership contract for the full rules.
///
/// Since: FFI SDK 0.1.0 (earliest tagged release).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn client_get_shot_delay(
    handle: *const Handle,
    client: *mut Client,
    userdata: UserObj,
    device: crate::device::Device,
    callback: extern "C" fn(UserObj, ClientError, u16),
) {
    // SAFETY: The API requires `handle` to be a live runtime handle.
    let handle = unsafe { &*handle };
    let _guard = handle.tokio_rt.enter();
    // SAFETY: The API requires `client` to be a live handle not freed concurrently.
    let client = unsafe { &*client }.snapshot();

    tokio::spawn(async move {
        let Some(client) = client else {
            return callback(userdata, ClientError::NotConnected, 0);
        };
        let result = client.device(device.into()).get_shot_delay().await;

        match result {
            Ok(delay) => callback(userdata, ClientError::None, delay),
            Err(error) => callback(userdata, error.into(), 0),
        }
    });
}

/// Sets the shot delay of `device` to `delay_ms` milliseconds.
///
/// # Safety
///
/// * `handle` must be a live runtime from `rt_init`.
/// * `client` must be a live client from `client_new`.
/// * `userdata` must be thread-safe and stay valid until the operation's final callback.
///
/// See the crate's ownership contract for the full rules.
///
/// Since: FFI SDK 0.1.0 (earliest tagged release).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn client_set_shot_delay(
    handle: *const Handle,
    client: *mut Client,
    userdata: UserObj,
    device: crate::device::Device,
    delay_ms: u16,
    callback: extern "C" fn(UserObj, ClientError),
) {
    // SAFETY: The API requires `handle` to be a live runtime handle.
    let handle = unsafe { &*handle };
    let _guard = handle.tokio_rt.enter();
    // SAFETY: The API requires `client` to be a live handle not freed concurrently.
    let client = unsafe { &*client }.snapshot();

    tokio::spawn(async move {
        let Some(client) = client else {
            return callback(userdata, ClientError::NotConnected);
        };
        let result = client.device(device.into()).set_shot_delay(delay_ms).await;

        let error = match result {
            Ok(()) => ClientError::None,
            Err(error) => ClientError::from(error),
        };

        callback(userdata, error);
    });
}

/// Passes the corners of screen `screen_id`, in meters, to `callback`.
///
/// # Safety
///
/// * `handle` must be a live runtime from `rt_init`.
/// * `client` must be a live client from `client_new`.
/// * `userdata` must be thread-safe and stay valid until the operation's final callback.
///
/// See the crate's ownership contract for the full rules.
///
/// Since: FFI SDK 0.1.0 (earliest tagged release).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn client_get_screen_info_by_id(
    handle: *const Handle,
    client: *mut Client,
    userdata: UserObj,
    screen_id: u8,
    callback: extern "C" fn(UserObj, ClientError, crate::event::ScreenInfo),
) {
    // SAFETY: The API requires `handle` to be a live runtime handle.
    let handle = unsafe { &*handle };
    let _guard = handle.tokio_rt.enter();
    // SAFETY: The API requires `client` to be a live handle not freed concurrently.
    let client = unsafe { &*client }.snapshot();

    tokio::spawn(async move {
        let dummy = crate::event::ScreenInfo {
            id: 0,
            bounds: [crate::funny::Vector2f32 { x: 0.0, y: 0.0 }; 4],
        };
        let Some(client) = client else {
            return callback(userdata, ClientError::NotConnected, dummy);
        };
        let result = client.get_screen_info_by_id(screen_id.into()).await;
        match result {
            Ok(info) => {
                callback(userdata, ClientError::None, info.into());
            }
            Err(error) => {
                callback(userdata, error.into(), dummy);
            }
        }
    });
}

/// Gets the calibrated screens, by ID, and passes their corners, in meters, to `callback`.
///
/// The array is borrowed only for the duration of the callback. To keep any screens, copy them
/// before the callback returns. Do not free the array. An empty list is passed as null.
///
/// Odyssey Desktop 0.7.5 and earlier don't have this call, so it fails with `DesktopTooOld`.
///
/// # Safety
///
/// * `handle` must be a live runtime from `rt_init`.
/// * `client` must be a live client from `client_new`.
/// * `userdata` must be thread-safe and stay valid until the operation's final callback.
///
/// See the crate's ownership contract for the full rules.
///
/// Since: Unreleased.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn client_get_screen_list(
    handle: *const Handle,
    client: *mut Client,
    userdata: UserObj,
    callback: extern "C" fn(UserObj, ClientError, *mut crate::event::ScreenInfo, usize),
) {
    // SAFETY: The API requires `handle` to be a live runtime handle.
    let handle = unsafe { &*handle };
    let _guard = handle.tokio_rt.enter();
    // SAFETY: The API requires `client` to be a live handle not freed concurrently.
    let client = unsafe { &*client }.snapshot();

    tokio::spawn(async move {
        let Some(client) = client else {
            return callback(userdata, ClientError::NotConnected, std::ptr::null_mut(), 0);
        };
        match client.get_screen_list().await {
            Ok(screens) => pass_screens(userdata, callback, screens),
            Err(error) => callback(userdata, error.into(), std::ptr::null_mut(), 0),
        }
    });
}

/// Streams the list of calibrated screens to `callback`, once at the start and again after every
/// calibration. A calibration can leave the corners as they were.
///
/// The array is borrowed only for the duration of its callback. To keep any screens, copy them
/// before the callback returns. Do not free the array. An empty list is passed as null.
///
/// Odyssey Desktop 0.7.5 and earlier don't have this call, so it fails with `DesktopTooOld`.
///
/// # Safety
///
/// * `handle` must be a live runtime from `rt_init`.
/// * `client` must be a live client from `client_new`.
/// * `userdata` must be thread-safe and stay valid until the operation's final callback.
///
/// See the crate's ownership contract for the full rules.
///
/// Since: Unreleased.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn client_subscribe_screen_list(
    handle: *const Handle,
    client: *mut Client,
    userdata: UserObj,
    callback: extern "C" fn(UserObj, ClientError, *mut crate::event::ScreenInfo, usize),
) {
    // SAFETY: The API requires `handle` to be a live runtime handle.
    let handle = unsafe { &*handle };
    let _guard = handle.tokio_rt.enter();
    // SAFETY: The API requires `client` to be a live handle not freed concurrently.
    let (client, end_token) = unsafe { &*client }.subscription_snapshot();

    tokio::spawn(async move {
        let Some(client) = client else {
            return callback(userdata, ClientError::NotConnected, std::ptr::null_mut(), 0);
        };
        let stream = match client.subscribe_screen_list().await {
            Ok(stream) => stream,
            Err(error) => return callback(userdata, error.into(), std::ptr::null_mut(), 0),
        };
        let mut stream = std::pin::pin!(stream.take_until(end_token.cancelled_owned()));
        let end = loop {
            match stream.next().await {
                Some(Ok(screens)) => pass_screens(userdata, callback, screens),
                Some(Err(error)) => break error.into(),
                None => break ClientError::StreamEnd,
            }
        };
        callback(userdata, end, std::ptr::null_mut(), 0);
    });
}

/// Lends `screens` to `callback`.
fn pass_screens(
    userdata: UserObj,
    callback: extern "C" fn(UserObj, ClientError, *mut crate::event::ScreenInfo, usize),
    screens: Vec<odyssey_hub_common::ScreenInfo>,
) {
    let mut screens: Vec<crate::event::ScreenInfo> = screens.into_iter().map(Into::into).collect();
    let first = if screens.is_empty() {
        std::ptr::null_mut()
    } else {
        screens.as_mut_ptr()
    };
    callback(userdata, ClientError::None, first, screens.len());
}

/// Streams the device list to `callback`, once at the start and again after every change.
///
/// Each device array is borrowed only for the duration of its callback.
/// To keep any devices, copy them before the callback returns. Do not free the array. An empty
/// list is passed as null.
///
/// # Safety
///
/// * `handle` must be a live runtime from `rt_init`.
/// * `client` must be a live client from `client_new`.
/// * `userdata` must be thread-safe and stay valid until the operation's final callback.
///
/// See the crate's ownership contract for the full rules.
///
/// Since: FFI SDK 0.1.0 (earliest tagged release).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn client_subscribe_device_list(
    handle: *const Handle,
    client: *mut Client,
    userdata: UserObj,
    callback: extern "C" fn(UserObj, ClientError, *mut crate::device::Device, usize),
) {
    // SAFETY: The API requires `handle` to be a live runtime handle.
    let handle = unsafe { &*handle };
    let _guard = handle.tokio_rt.enter();
    // SAFETY: The API requires `client` to be a live handle not freed concurrently.
    let (client, end_token) = unsafe { &*client }.subscription_snapshot();

    tokio::spawn(async move {
        let Some(client) = client else {
            return callback(userdata, ClientError::NotConnected, std::ptr::null_mut(), 0);
        };
        match client.subscribe_device_list().await {
            Ok(stream) => {
                let mut stream = std::pin::pin!(stream.take_until(end_token.cancelled_owned()));
                loop {
                    match stream.next().await {
                        Some(Ok(devices)) => {
                            let mut devices: Vec<crate::device::Device> =
                                devices.into_iter().map(Into::into).collect();
                            let len = devices.len();
                            let ptr = if devices.is_empty() {
                                std::ptr::null_mut()
                            } else {
                                devices.as_mut_ptr()
                            };
                            callback(userdata, ClientError::None, ptr, len);
                        }
                        None => {
                            callback(userdata, ClientError::StreamEnd, std::ptr::null_mut(), 0);
                            break;
                        }
                        Some(Err(error)) => {
                            callback(userdata, error.into(), std::ptr::null_mut(), 0);
                            break;
                        }
                    }
                }
            }
            Err(error) => {
                callback(userdata, error.into(), std::ptr::null_mut(), 0);
            }
        }
    });
}

/// Streams the shot delay of `device` to `callback`, once at the start and again after every
/// change.
///
/// # Safety
///
/// * `handle` must be a live runtime from `rt_init`.
/// * `client` must be a live client from `client_new`.
/// * `userdata` must be thread-safe and stay valid until the operation's final callback.
///
/// See the crate's ownership contract for the full rules.
///
/// Since: FFI SDK 0.1.0 (earliest tagged release).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn client_subscribe_shot_delay(
    handle: *const Handle,
    client: *mut Client,
    userdata: UserObj,
    device: crate::device::Device,
    callback: extern "C" fn(UserObj, ClientError, u16),
) {
    // SAFETY: The API requires `handle` to be a live runtime handle.
    let handle = unsafe { &*handle };
    let _guard = handle.tokio_rt.enter();

    // SAFETY: The API requires `client` to be a live handle not freed concurrently.
    let (client, end_token) = unsafe { &*client }.subscription_snapshot();

    tokio::spawn(async move {
        let Some(client) = client else {
            return callback(userdata, ClientError::NotConnected, 0);
        };
        match client.device(device.into()).subscribe_shot_delay().await {
            Ok(stream) => {
                let mut stream = std::pin::pin!(stream.take_until(end_token.cancelled_owned()));
                loop {
                    match stream.next().await {
                        Some(Ok(delay)) => {
                            callback(userdata, ClientError::None, delay);
                        }
                        None => {
                            callback(userdata, ClientError::StreamEnd, 0);
                            break;
                        }
                        Some(Err(error)) => {
                            callback(userdata, error.into(), 0);
                            break;
                        }
                    }
                }
            }
            Err(error) => {
                callback(userdata, error.into(), 0);
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use odyssey_hub_client::client;
    use odyssey_hub_common as common;

    use super::*;

    #[test]
    fn stop_cancels_before_return_without_polling_the_runtime() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("test runtime");
        let handle = Handle { tokio_rt: runtime };
        let mut client = Client::default();
        let subscription_token = client.inner.lock().end_token.clone();
        // SAFETY: Both pointers refer to live handles owned by this test.
        unsafe {
            client_stop_stream(std::ptr::addr_of!(handle), std::ptr::addr_of_mut!(client));
        };
        assert!(subscription_token.is_cancelled());
    }

    #[test]
    fn a_screen_list_is_lent_with_its_length_and_an_empty_one_is_null() {
        extern "C" fn keep_ids(
            userdata: UserObj,
            error: ClientError,
            screens: *mut crate::event::ScreenInfo,
            len: usize,
        ) {
            assert!(matches!(error, ClientError::None));
            assert_eq!(screens.is_null(), len == 0);
            let ids = if len == 0 {
                Vec::new()
            } else {
                // SAFETY: The array holds `len` screens for the duration of the callback.
                let screens = unsafe { std::slice::from_raw_parts(screens, len) };
                screens.iter().map(|screen| screen.id).collect()
            };
            // SAFETY: The test passes a pointer to its own list, which nothing else uses now.
            unsafe { *userdata.ptr.cast_mut().cast::<Vec<u8>>() = ids };
        }

        let mut seen: Vec<u8> = Vec::new();
        for ids in [&[1, 4][..], &[]] {
            let screens = ids.iter().map(|id| common::ScreenInfo {
                id: (*id).into(),
                ..Default::default()
            });
            let userdata = UserObj {
                ptr: std::ptr::addr_of_mut!(seen).cast(),
            };
            pass_screens(userdata, keep_ids, screens.collect());
            assert_eq!(seen, ids);
        }
    }

    #[test]
    fn a_failure_says_what_an_app_can_do() {
        let error = |status| ClientError::from(client::ClientError::from(status));
        let missing_call = error(tonic::Status::unimplemented(""));
        assert_eq!(missing_call, ClientError::DesktopTooOld);
        let broken = error(tonic::Status::from_error("the connection broke".into()));
        assert_eq!(broken, ClientError::ConnectFailure);
        let other = error(tonic::Status::internal("the flash is full"));
        assert_eq!(other, ClientError::RpcFailure);
    }

    #[test]
    fn subscription_tokens_reset_after_stop() {
        let client = Client::default();
        let (_, original) = client.subscription_snapshot();
        original.cancel();

        let (_, restarted) = client.subscription_snapshot();
        assert!(!restarted.is_cancelled());
        assert!(original.is_cancelled());
    }

    #[test]
    fn queued_register_read_owns_its_client_until_callback() {
        extern "C" fn complete(userdata: UserObj, error: ClientError, value: u8) {
            // SAFETY: The callback receives the test's boxed sender exactly once.
            let sender = unsafe {
                Box::from_raw(userdata.ptr as *mut tokio::sync::oneshot::Sender<(ClientError, u8)>)
            };
            let _ = sender.send((error, value));
        }

        let handle = Handle {
            tokio_rt: tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("test runtime"),
        };
        let client = client_new();
        let (sender, receiver) = tokio::sync::oneshot::channel::<(ClientError, u8)>();
        let userdata = UserObj {
            ptr: Box::into_raw(Box::new(sender)).cast(),
        };
        let device = crate::device::Device {
            uuid: [1, 2, 3, 4, 5, 6],
            transport: common::device::Transport::Usb,
            control: false,
            dfu: common::device::DfuMode::None,
            auto_transport: false,
            firmware_identity: common::firmware_version::FirmwareVersion::default(),
            firmware_version: [0; 3],
            events_transport: common::device::EventsTransport::Wired,
            events_connected: false,
            product_id: 0,
            name: [0; 33],
            netcore_known: false,
            netcore_version: common::firmware_version::FirmwareVersion::default(),
            bootloader_version: common::firmware_version::FirmwareVersion::default(),
            gate: common::device::DeviceGate::None,
        };

        // The current-thread runtime has not polled the queued request yet.
        // SAFETY: The test-created runtime and client are live. The callback owns sender storage.
        unsafe {
            client_read_register(
                std::ptr::addr_of!(handle),
                client,
                userdata,
                device,
                0,
                0,
                0,
                complete,
            );
        };
        // SAFETY: `client` came from `client_new`. The queued operation has snapshotted its state.
        unsafe { client_free(client) };
        let reply = handle.tokio_rt.block_on(async {
            tokio::time::timeout(std::time::Duration::from_secs(1), receiver)
                .await
                .expect("callback deadline")
                .expect("callback reply")
        });
        assert_eq!(reply, (ClientError::NotConnected, 0));
    }
}
