use std::ffi::{CString, c_char, c_void};
use std::sync::Arc;

use futures_util::stream::{Stream, StreamExt as _};
use odyssey_hub_client::client::{
    Client as NativeClient, ClientError as NativeError, FailureReason, RpcError,
};
use odyssey_hub_common::events::TrackingEvent as CommonTrackingEvent;
use odyssey_hub_common::zero::ZeroOutcome as CommonOutcome;
use odyssey_hub_server_interface::{Vector2, Vector3};
use parking_lot::Mutex;
use tokio_util::sync::CancellationToken;

use crate::Handle;
use crate::accessory::{Accessory, AccessoryAssignment, accessories};
use crate::device::Device;
use crate::event::{Event, ScreenInfo, TrackingEvent};
use crate::funny::{Vector2f32, Vector3f32};
use crate::text::{Texts, c_string};

/// Data of the caller that its callbacks get back.
///
/// Since: FFI SDK 0.1.0 (earliest tagged release).
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct UserObj {
    /// The first argument of every callback.
    pub ptr: *mut c_void,
    /// Called once with `ptr` after the last callback, so that the app can free it. The SDK also
    /// calls it when `rt_free` ends the operation before its last callback. Can be null.
    ///
    /// Since: Unreleased.
    pub release: Option<extern "C" fn(*mut c_void)>,
}

/// The caller's data while an operation has it.
struct UserData(UserObj);

// SAFETY: C callbacks may run on runtime worker threads. The API requires userdata to be
// thread-safe and to stay valid until it is released.
unsafe impl Send for UserData {}
// SAFETY: As above.
unsafe impl Sync for UserData {}

impl UserData {
    fn ptr(&self) -> *mut c_void {
        self.0.ptr
    }
}

impl Drop for UserData {
    fn drop(&mut self) {
        if let Some(release) = self.0.release {
            release(self.0.ptr);
        }
    }
}

/// An opaque, thread-safe client handle.
///
/// Calls borrow the handle only until they return. Asynchronous work owns its connection
/// snapshot.
///
/// Since: FFI SDK 0.1.0 (earliest tagged release).
#[derive(Default)]
pub struct Client {
    state: Arc<State>,
}

impl std::fmt::Debug for Client {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Client").finish_non_exhaustive()
    }
}

#[derive(Default)]
struct State {
    client: Mutex<Option<NativeClient>>,
    closed: CancellationToken,
}

impl State {
    /// Runs `call` on the connection, for as long as the client isn't closed.
    async fn run<T, E, Call>(&self, call: impl FnOnce(NativeClient) -> Call) -> Result<T, Failure>
    where
        Call: Future<Output = Result<T, E>>,
        Failure: From<E>,
    {
        let client = self.client.lock().clone();
        let client = client.ok_or_else(Failure::not_connected)?;
        tokio::select! {
            biased;
            () = self.closed.cancelled() => Err(Failure::not_connected()),
            result = call(client) => Ok(result?),
        }
    }
}

/// A subscription that is still running. End it with `subscription_free`.
///
/// Since: Unreleased.
pub struct Subscription {
    end: CancellationToken,
}

impl std::fmt::Debug for Subscription {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Subscription").finish_non_exhaustive()
    }
}

/// What went wrong, for the cases that an app can tell apart.
///
/// Since: FFI SDK 0.1.0 (earliest tagged release).
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClientError {
    /// The client has not connected, or it is closed.
    NotConnected,
    /// A subscription ended without an error, for example because the app ended it.
    StreamEnd,
    /// Odyssey Desktop isn't running, or closed before it answered.
    ConnectFailure,
    /// A request or stream failed for a reason without a value of its own here.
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
    /// An argument of the call is invalid.
    ///
    /// Since: Unreleased.
    InvalidArgument,
}

/// Why an operation failed. Callbacks get null in its place when it worked.
///
/// It is valid until the callback returns.
///
/// Since: Unreleased.
#[repr(C)]
#[derive(Debug)]
pub struct Error {
    pub kind: ClientError,
    /// The gRPC status code, or 0 if Odyssey Desktop didn't answer with one.
    pub code: i32,
    /// What happened, for a log. NUL-terminated UTF-8, never null.
    pub message: *const c_char,
}

/// Owns what an [`Error`] points to.
#[derive(Debug)]
pub(crate) struct Failure {
    kind: ClientError,
    code: i32,
    message: CString,
}

impl Failure {
    fn new(kind: ClientError, message: impl Into<String>) -> Self {
        Self {
            kind,
            code: 0,
            message: c_string(message.into()),
        }
    }

    fn not_connected() -> Self {
        Self::new(ClientError::NotConnected, "the client is not connected")
    }

    fn stream_end() -> Self {
        Self::new(ClientError::StreamEnd, "the stream ended")
    }

    pub(crate) fn invalid_argument(message: &str) -> Self {
        Self::new(ClientError::InvalidArgument, message)
    }

    fn lend<R>(&self, to: impl FnOnce(&Error) -> R) -> R {
        to(&Error {
            kind: self.kind,
            code: self.code,
            message: self.message.as_ptr(),
        })
    }
}

fn kind(reason: Option<FailureReason>) -> ClientError {
    match reason {
        Some(FailureReason::HubNotRunning) => ClientError::ConnectFailure,
        Some(FailureReason::HubTooOld) => ClientError::DesktopTooOld,
        Some(FailureReason::DeviceGone) => ClientError::DeviceGone,
        Some(FailureReason::DeviceNotConnected) => ClientError::DeviceNotConnected,
        Some(FailureReason::SharedExposure) => ClientError::SharedExposure,
        None => ClientError::RpcFailure,
    }
}

impl From<RpcError> for Failure {
    fn from(error: RpcError) -> Self {
        let failure = Self::new(kind(error.reason()), error.to_string());
        Self {
            code: error.into_status().code() as i32,
            ..failure
        }
    }
}

impl From<NativeError> for Failure {
    fn from(error: NativeError) -> Self {
        match error {
            NativeError::Rpc(error) => error.into(),
            // Only `client_connect` gets these.
            NativeError::Transport(_) | NativeError::Io(_) => {
                Self::new(ClientError::ConnectFailure, error.to_string())
            }
        }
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
    /// The zero stays in use, but only until Odyssey Desktop closes. Only `client_save_zero`
    /// ends like this.
    NotSaved,
    /// Odyssey Desktop took the request and didn't say how it ended. Versions up to 0.7.5 only
    /// send a `ZeroResult` or `SaveZeroResult` device event. Also passed with an error.
    Unknown,
}

impl From<&CommonOutcome> for ZeroOutcome {
    fn from(outcome: &CommonOutcome) -> Self {
        match outcome {
            CommonOutcome::Done => Self::Done,
            CommonOutcome::NoAim => Self::NoAim,
            CommonOutcome::NotSaved(_) => Self::NotSaved,
            // The SDK has no call that puts a zero back.
            CommonOutcome::NothingToPutBack | CommonOutcome::Unknown => Self::Unknown,
        }
    }
}

type Done = extern "C" fn(*mut c_void, *const Error);
type Got<T> = extern "C" fn(*mut c_void, *const Error, T);
type GotList<T> = extern "C" fn(*mut c_void, *const Error, *const T, usize);

/// Starts `call` and passes its result to `callback`: either an error, or a value.
///
/// # Safety
///
/// `handle` and `client` must be live handles.
unsafe fn request<T, E, Call>(
    handle: *const Handle,
    client: *const Client,
    userdata: UserObj,
    call: impl FnOnce(NativeClient) -> Call + Send + 'static,
    callback: impl FnOnce(*mut c_void, *const Error, Option<T>) + Send + 'static,
) where
    T: Send + 'static,
    E: 'static,
    Call: Future<Output = Result<T, E>> + Send,
    Failure: From<E>,
{
    let userdata = UserData(userdata);
    // SAFETY: The caller passes a live client.
    let state = Arc::clone(&unsafe { &*client }.state);
    // SAFETY: The caller passes a live runtime.
    unsafe { &*handle }.tokio_rt.spawn(async move {
        match state.run(call).await {
            Ok(value) => callback(userdata.ptr(), std::ptr::null(), Some(value)),
            Err(failure) => failure.lend(|error| callback(userdata.ptr(), error, None)),
        }
    });
}

/// Starts the subscription that `call` opens. `callback` gets every item, and an error at the end.
///
/// # Safety
///
/// `handle` and `client` must be live handles.
unsafe fn subscribe<T, E, Items, Call>(
    handle: *const Handle,
    client: *const Client,
    userdata: UserObj,
    call: impl FnOnce(NativeClient) -> Call + Send + 'static,
    callback: impl Fn(*mut c_void, *const Error, Option<T>) + Send + Sync + 'static,
) -> *mut Subscription
where
    T: Send + 'static,
    E: 'static,
    Items: Stream<Item = Result<T, RpcError>> + Send,
    Call: Future<Output = Result<Items, E>> + Send,
    Failure: From<E>,
{
    // SAFETY: The caller passes a live client.
    let state = Arc::clone(&unsafe { &*client }.state);
    let closed = state.closed.clone();
    let open = async move { state.run(call).await };
    // SAFETY: The caller passes a live runtime.
    start_subscription(unsafe { &*handle }, closed, userdata, open, callback)
}

fn start_subscription<T, Items>(
    handle: &Handle,
    closed: CancellationToken,
    userdata: UserObj,
    open: impl Future<Output = Result<Items, Failure>> + Send + 'static,
    callback: impl Fn(*mut c_void, *const Error, Option<T>) + Send + Sync + 'static,
) -> *mut Subscription
where
    T: Send + 'static,
    Items: Stream<Item = Result<T, RpcError>> + Send,
{
    let userdata = UserData(userdata);
    let end = CancellationToken::new();
    let ended = end.clone();
    handle.tokio_rt.spawn(async move {
        let receive = async {
            let mut items = std::pin::pin!(open.await?);
            while let Some(item) = items.next().await {
                callback(userdata.ptr(), std::ptr::null(), Some(item?));
            }
            Err(Failure::stream_end())
        };
        let result: Result<std::convert::Infallible, Failure> = tokio::select! {
            biased;
            () = ended.cancelled() => Err(Failure::stream_end()),
            () = closed.cancelled() => Err(Failure::stream_end()),
            result = receive => result,
        };
        let Err(failure) = result;
        failure.lend(|error| callback(userdata.ptr(), error, None));
    });
    Box::into_raw(Box::new(Subscription { end }))
}

fn pass_done(callback: Done) -> impl FnOnce(*mut c_void, *const Error, Option<()>) {
    move |userdata, error, _| callback(userdata, error)
}

/// Passes 0 with an error.
fn pass_number<T: Default>(callback: Got<T>) -> impl Fn(*mut c_void, *const Error, Option<T>) {
    move |userdata, error, value| callback(userdata, error, value.unwrap_or_default())
}

/// Lends the list to `callback`. An empty one is null, and so is the one that comes with an error.
fn pass_list<T, U: From<T>>(
    callback: GotList<U>,
) -> impl Fn(*mut c_void, *const Error, Option<Vec<T>>) {
    move |userdata, error, list| {
        let list: Vec<U> = list
            .unwrap_or_default()
            .into_iter()
            .map(Into::into)
            .collect();
        let first = if list.is_empty() {
            std::ptr::null()
        } else {
            list.as_ptr()
        };
        callback(userdata, error, first, list.len());
    }
}

fn pass_outcome(
    callback: Got<ZeroOutcome>,
) -> impl FnOnce(*mut c_void, *const Error, Option<CommonOutcome>) {
    move |userdata, error, outcome| {
        let outcome = outcome.as_ref().unwrap_or(&CommonOutcome::Unknown);
        callback(userdata, error, outcome.into());
    }
}

fn pass_accessories(
    callback: GotList<Accessory>,
) -> impl Fn(*mut c_void, *const Error, Option<odyssey_hub_common::accessory::AccessoryMap>) {
    move |userdata, error, map| {
        let mut texts = Texts::default();
        let list = accessories(map.unwrap_or_default(), &mut texts);
        pass_list(callback)(userdata, error, Some(list));
    }
}

/// Creates a client that is not connected yet.
///
/// Since: FFI SDK 0.1.0 (earliest tagged release).
#[unsafe(no_mangle)]
pub extern "C" fn client_new() -> *mut Client {
    Box::into_raw(Box::new(Client::default()))
}

/// Frees a client created by `client_new`. Its requests and subscriptions go on. To end them, call
/// `client_close` first.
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
        drop(unsafe { Box::from_raw(client) });
    }
}

/// Closes the client for good. Its requests that are still running fail with `NotConnected`, and
/// its subscriptions end with `StreamEnd`.
///
/// The callbacks for that come soon after this returns. A closed client still has to be freed.
///
/// # Safety
///
/// `client` must be a live client from `client_new`.
///
/// Since: Unreleased.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn client_close(client: *const Client) {
    // SAFETY: The API requires `client` to be a live handle not freed concurrently.
    unsafe { &*client }.state.closed.cancel();
}

/// Ends a subscription and frees its handle, also if the subscription already ended by itself.
///
/// The last callback, with `StreamEnd`, comes soon after this returns. After it, the SDK releases
/// the userdata. A callback can end its own subscription.
///
/// # Safety
///
/// `subscription` must be null or an owned handle from a subscribe call.
///
/// Since: Unreleased.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn subscription_free(subscription: *mut Subscription) {
    if !subscription.is_null() {
        // SAFETY: The API requires `subscription` to be an owned handle.
        let subscription = unsafe { Box::from_raw(subscription) };
        subscription.end.cancel();
    }
}

/// Connects the client to Odyssey Desktop on this computer.
///
/// # Safety
///
/// * `handle` must be a live runtime from `rt_init`.
/// * `client` must be a live client from `client_new`.
/// * `userdata` must be thread-safe and stay valid until it is released.
///
/// See the crate's ownership contract for the full rules.
///
/// Since: FFI SDK 0.1.0 (earliest tagged release).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn client_connect(
    handle: *const Handle,
    client: *const Client,
    userdata: UserObj,
    callback: extern "C" fn(userdata: *mut c_void, error: *const Error),
) {
    let userdata = UserData(userdata);
    // SAFETY: The API requires `client` to be a live handle not freed concurrently.
    let state = Arc::clone(&unsafe { &*client }.state);
    // SAFETY: The API requires `handle` to be a live runtime handle.
    unsafe { &*handle }.tokio_rt.spawn(async move {
        let connected = tokio::select! {
            biased;
            () = state.closed.cancelled() => Err(Failure::not_connected()),
            connected = NativeClient::connect() => connected.map_err(Failure::from),
        };
        match connected {
            Ok(client) => {
                *state.client.lock() = Some(client);
                callback(userdata.ptr(), std::ptr::null());
            }
            Err(failure) => failure.lend(|error| callback(userdata.ptr(), error)),
        }
    });
}

/// Gets the connected devices.
///
/// The array is lent until the callback returns. To keep devices, copy them. An empty list is null.
///
/// # Safety
///
/// * `handle` must be a live runtime from `rt_init`.
/// * `client` must be a live client from `client_new`.
/// * `userdata` must be thread-safe and stay valid until it is released.
///
/// See the crate's ownership contract for the full rules.
///
/// Since: FFI SDK 0.1.0 (earliest tagged release).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn client_get_device_list(
    handle: *const Handle,
    client: *const Client,
    userdata: UserObj,
    callback: extern "C" fn(
        userdata: *mut c_void,
        error: *const Error,
        devices: *const Device,
        len: usize,
    ),
) {
    // SAFETY: This function has the same requirements.
    unsafe {
        request(
            handle,
            client,
            userdata,
            async move |client| client.get_device_list().await,
            pass_list(callback),
        );
    }
}

/// Passes the connected devices to `callback`, once at the start and again after every change.
///
/// The array is lent until the callback returns. To keep devices, copy them. An empty list is null.
///
/// # Safety
///
/// * `handle` must be a live runtime from `rt_init`.
/// * `client` must be a live client from `client_new`.
/// * `userdata` must be thread-safe and stay valid until it is released.
///
/// See the crate's ownership contract for the full rules.
///
/// Since: FFI SDK 0.1.0 (earliest tagged release).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn client_subscribe_device_list(
    handle: *const Handle,
    client: *const Client,
    userdata: UserObj,
    callback: extern "C" fn(
        userdata: *mut c_void,
        error: *const Error,
        devices: *const Device,
        len: usize,
    ),
) -> *mut Subscription {
    // SAFETY: This function has the same requirements.
    unsafe {
        subscribe(
            handle,
            client,
            userdata,
            async move |client| client.subscribe_device_list().await,
            pass_list(callback),
        )
    }
}

/// Passes the events of every device to `callback`, and an error when the subscription ends.
///
/// An event, and every text in it, is lent until the callback returns. It is null with an error.
///
/// # Safety
///
/// * `handle` must be a live runtime from `rt_init`.
/// * `client` must be a live client from `client_new`.
/// * `userdata` must be thread-safe and stay valid until it is released.
///
/// See the crate's ownership contract for the full rules.
///
/// Since: Unreleased.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn client_subscribe_events(
    handle: *const Handle,
    client: *const Client,
    userdata: UserObj,
    callback: extern "C" fn(userdata: *mut c_void, error: *const Error, event: *const Event),
) -> *mut Subscription {
    // SAFETY: This function has the same requirements.
    unsafe {
        subscribe(
            handle,
            client,
            userdata,
            async move |client| client.subscribe_events().await,
            move |userdata, error, event| {
                let mut texts = Texts::default();
                let event = event.map(|event| Event::new(event, &mut texts));
                callback(
                    userdata,
                    error,
                    event.as_ref().map_or(std::ptr::null(), std::ptr::from_ref),
                );
            },
        )
    }
}

/// Gets the accessories that the user has added in Odyssey Desktop.
///
/// The array is lent until the callback returns. To keep accessories, copy them. An empty list is null. The same goes for the texts in it.
///
/// # Safety
///
/// * `handle` must be a live runtime from `rt_init`.
/// * `client` must be a live client from `client_new`.
/// * `userdata` must be thread-safe and stay valid until it is released.
///
/// See the crate's ownership contract for the full rules.
///
/// Since: Unreleased.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn client_get_accessory_map(
    handle: *const Handle,
    client: *const Client,
    userdata: UserObj,
    callback: extern "C" fn(
        userdata: *mut c_void,
        error: *const Error,
        accessories: *const Accessory,
        len: usize,
    ),
) {
    // SAFETY: This function has the same requirements.
    unsafe {
        request(
            handle,
            client,
            userdata,
            async move |client| client.get_accessory_map().await,
            pass_accessories(callback),
        );
    }
}

/// Passes the accessories that the user has added to `callback`, once at the start and again after
/// every change.
///
/// The array is lent until the callback returns. To keep accessories, copy them. An empty list is null. The same goes for the texts in it.
///
/// # Safety
///
/// * `handle` must be a live runtime from `rt_init`.
/// * `client` must be a live client from `client_new`.
/// * `userdata` must be thread-safe and stay valid until it is released.
///
/// See the crate's ownership contract for the full rules.
///
/// Since: Unreleased.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn client_subscribe_accessory_map(
    handle: *const Handle,
    client: *const Client,
    userdata: UserObj,
    callback: extern "C" fn(
        userdata: *mut c_void,
        error: *const Error,
        accessories: *const Accessory,
        len: usize,
    ),
) -> *mut Subscription {
    // SAFETY: This function has the same requirements.
    unsafe {
        subscribe(
            handle,
            client,
            userdata,
            async move |client| client.subscribe_accessory_map().await,
            pass_accessories(callback),
        )
    }
}

/// Has the accessory with `address` belong to a device, a screen or nothing.
///
/// Fails with gRPC code 5 (`NOT_FOUND`) if the user hasn't added it, and with code 3
/// (`INVALID_ARGUMENT`) if its type doesn't go with `assignment`.
///
/// # Safety
///
/// * `handle` must be a live runtime from `rt_init`.
/// * `client` must be a live client from `client_new`.
/// * `userdata` must be thread-safe and stay valid until it is released.
/// * `address` must point to 6 bytes. The SDK copies them before this returns.
///
/// See the crate's ownership contract for the full rules.
///
/// Since: Unreleased.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn client_assign_accessory(
    handle: *const Handle,
    client: *const Client,
    userdata: UserObj,
    address: *const u8,
    assignment: AccessoryAssignment,
    callback: extern "C" fn(userdata: *mut c_void, error: *const Error),
) {
    // SAFETY: The API requires 6 bytes.
    let address = unsafe { address_from(address) };
    // SAFETY: This function has the same requirements.
    unsafe {
        request(
            handle,
            client,
            userdata,
            async move |client| client.assign_accessory(address, assignment.into()).await,
            pass_done(callback),
        );
    }
}

/// Forgets the accessory with `address`. To use it again, the user has to add it again.
///
/// Fails with gRPC code 5 (`NOT_FOUND`) if the user hasn't added it.
///
/// # Safety
///
/// * `handle` must be a live runtime from `rt_init`.
/// * `client` must be a live client from `client_new`.
/// * `userdata` must be thread-safe and stay valid until it is released.
/// * `address` must point to 6 bytes. The SDK copies them before this returns.
///
/// See the crate's ownership contract for the full rules.
///
/// Since: Unreleased.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn client_forget_accessory(
    handle: *const Handle,
    client: *const Client,
    userdata: UserObj,
    address: *const u8,
    callback: extern "C" fn(userdata: *mut c_void, error: *const Error),
) {
    // SAFETY: The API requires 6 bytes.
    let address = unsafe { address_from(address) };
    // SAFETY: This function has the same requirements.
    unsafe {
        request(
            handle,
            client,
            userdata,
            async move |client| client.forget_accessory(address).await,
            pass_done(callback),
        );
    }
}

/// # Safety
///
/// `address` must point to 6 bytes.
pub(crate) const unsafe fn address_from(address: *const u8) -> [u8; 6] {
    // SAFETY: The caller passes 6 bytes, and bytes have no alignment.
    unsafe { *address.cast() }
}

/// Gets the corners of screen `screen_id`, in meters.
///
/// The screen is lent until the callback returns. It is null with an error.
///
/// # Safety
///
/// * `handle` must be a live runtime from `rt_init`.
/// * `client` must be a live client from `client_new`.
/// * `userdata` must be thread-safe and stay valid until it is released.
///
/// See the crate's ownership contract for the full rules.
///
/// Since: FFI SDK 0.1.0 (earliest tagged release).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn client_get_screen_info_by_id(
    handle: *const Handle,
    client: *const Client,
    userdata: UserObj,
    screen_id: u8,
    callback: extern "C" fn(userdata: *mut c_void, error: *const Error, screen: *const ScreenInfo),
) {
    // SAFETY: This function has the same requirements.
    unsafe {
        request(
            handle,
            client,
            userdata,
            async move |client| client.get_screen_info_by_id(screen_id.into()).await,
            move |userdata, error, screen| {
                let screen = screen.map(ScreenInfo::from);
                callback(
                    userdata,
                    error,
                    screen.as_ref().map_or(std::ptr::null(), std::ptr::from_ref),
                );
            },
        );
    }
}

/// Gets the calibrated screens, by ID, with their corners in meters.
///
/// The array is lent until the callback returns. To keep screens, copy them. An empty list is null.
///
/// Odyssey Desktop 0.7.5 and earlier don't have this call, so it fails with `DesktopTooOld`.
///
/// # Safety
///
/// * `handle` must be a live runtime from `rt_init`.
/// * `client` must be a live client from `client_new`.
/// * `userdata` must be thread-safe and stay valid until it is released.
///
/// See the crate's ownership contract for the full rules.
///
/// Since: Unreleased.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn client_get_screen_list(
    handle: *const Handle,
    client: *const Client,
    userdata: UserObj,
    callback: extern "C" fn(
        userdata: *mut c_void,
        error: *const Error,
        screens: *const ScreenInfo,
        len: usize,
    ),
) {
    // SAFETY: This function has the same requirements.
    unsafe {
        request(
            handle,
            client,
            userdata,
            async move |client| client.get_screen_list().await,
            pass_list(callback),
        );
    }
}

/// Passes the calibrated screens to `callback`, once at the start and again after every calibration.
///
/// A calibration can leave the corners as they were.
///
/// The array is lent until the callback returns. To keep screens, copy them. An empty list is null.
///
/// Odyssey Desktop 0.7.5 and earlier don't have this call, so it fails with `DesktopTooOld`.
///
/// # Safety
///
/// * `handle` must be a live runtime from `rt_init`.
/// * `client` must be a live client from `client_new`.
/// * `userdata` must be thread-safe and stay valid until it is released.
///
/// See the crate's ownership contract for the full rules.
///
/// Since: Unreleased.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn client_subscribe_screen_list(
    handle: *const Handle,
    client: *const Client,
    userdata: UserObj,
    callback: extern "C" fn(
        userdata: *mut c_void,
        error: *const Error,
        screens: *const ScreenInfo,
        len: usize,
    ),
) -> *mut Subscription {
    // SAFETY: This function has the same requirements.
    unsafe {
        subscribe(
            handle,
            client,
            userdata,
            async move |client| client.subscribe_screen_list().await,
            pass_list(callback),
        )
    }
}

/// Zeroes `device` so that its aimpoint lands on `target`.
///
/// `translation` is where the sight line starts relative to the tracker, in meters.
///
/// Every connected app also gets a `ZeroResult` device event.
///
/// # Safety
///
/// * `handle` must be a live runtime from `rt_init`.
/// * `client` must be a live client from `client_new`.
/// * `userdata` must be thread-safe and stay valid until it is released.
///
/// See the crate's ownership contract for the full rules.
///
/// Since: FFI SDK 0.1.0 (earliest tagged release).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn client_zero(
    handle: *const Handle,
    client: *const Client,
    userdata: UserObj,
    device: Device,
    translation: Vector3f32,
    target: Vector2f32,
    callback: extern "C" fn(userdata: *mut c_void, error: *const Error, outcome: ZeroOutcome),
) {
    let translation = Vector3 {
        x: translation.x,
        y: translation.y,
        z: translation.z,
    };
    let target = Vector2 {
        x: target.x,
        y: target.y,
    };
    // SAFETY: This function has the same requirements.
    unsafe {
        request(
            handle,
            client,
            userdata,
            async move |client| {
                client
                    .device(device.into())
                    .zero(translation, target, None)
                    .await
            },
            pass_outcome(callback),
        );
    }
}

/// Zeroes `device` so that its aimpoint lands on `target`, and keeps its sight offset.
///
/// `tracking_event` is the event that the app checked the aim with. If it is null, the hub uses
/// where the device is now.
///
/// Every connected app also gets a `ZeroResult` device event.
///
/// This call uses a part of Odyssey Desktop that has no compatibility promise, so a release can remove
/// it. Versions up to 0.7.5 don't have it. Without it, the call fails with `DesktopTooOld`. Call
/// `client_zero` in that case, which replaces the sight offset.
///
/// # Safety
///
/// * `handle` must be a live runtime from `rt_init`.
/// * `client` must be a live client from `client_new`.
/// * `userdata` must be thread-safe and stay valid until it is released.
/// * `tracking_event` must be null or point to an event.
///
/// See the crate's ownership contract for the full rules.
///
/// Since: Unreleased.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn client_rezero(
    handle: *const Handle,
    client: *const Client,
    userdata: UserObj,
    device: Device,
    target: Vector2f32,
    tracking_event: *const TrackingEvent,
    callback: extern "C" fn(userdata: *mut c_void, error: *const Error, outcome: ZeroOutcome),
) {
    let target = Vector2 {
        x: target.x,
        y: target.y,
    };
    // SAFETY: The API requires null or a valid event.
    let tracking_event = unsafe { tracking_event.as_ref() }.copied();
    // SAFETY: This function has the same requirements.
    unsafe {
        request(
            handle,
            client,
            userdata,
            async move |client| {
                let tracking_event = tracking_event
                    .map(CommonTrackingEvent::try_from)
                    .transpose()
                    .map_err(|_too_high| Failure::invalid_argument("the screen ID is too high"))?;
                let device = client.device(device.into());
                device
                    .rezero(target, tracking_event)
                    .await
                    .map_err(Failure::from)
            },
            pass_outcome(callback),
        );
    }
}

/// Goes back to the saved zero of `device`, or removes its zero if none is saved.
///
/// Every connected app also gets a `ZeroResult` device event.
///
/// # Safety
///
/// * `handle` must be a live runtime from `rt_init`.
/// * `client` must be a live client from `client_new`.
/// * `userdata` must be thread-safe and stay valid until it is released.
///
/// See the crate's ownership contract for the full rules.
///
/// Since: FFI SDK 0.1.0 (earliest tagged release).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn client_reset_zero(
    handle: *const Handle,
    client: *const Client,
    userdata: UserObj,
    device: Device,
    callback: extern "C" fn(userdata: *mut c_void, error: *const Error, outcome: ZeroOutcome),
) {
    // SAFETY: This function has the same requirements.
    unsafe {
        request(
            handle,
            client,
            userdata,
            async move |client| client.device(device.into()).reset_zero().await,
            pass_outcome(callback),
        );
    }
}

/// Saves the zero of `device` so that it survives restarts of Odyssey Desktop.
///
/// With `NotSaved`, `problem` says why, for people. It is null otherwise, and lent until the callback
/// returns.
///
/// Every connected app also gets a `SaveZeroResult` device event.
///
/// # Safety
///
/// * `handle` must be a live runtime from `rt_init`.
/// * `client` must be a live client from `client_new`.
/// * `userdata` must be thread-safe and stay valid until it is released.
///
/// See the crate's ownership contract for the full rules.
///
/// Since: Unreleased.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn client_save_zero(
    handle: *const Handle,
    client: *const Client,
    userdata: UserObj,
    device: Device,
    callback: extern "C" fn(
        userdata: *mut c_void,
        error: *const Error,
        outcome: ZeroOutcome,
        problem: *const c_char,
    ),
) {
    // SAFETY: This function has the same requirements.
    unsafe {
        request(
            handle,
            client,
            userdata,
            async move |client| client.device(device.into()).save_zero().await,
            move |userdata, error, outcome| {
                let outcome = outcome.unwrap_or(CommonOutcome::Unknown);
                let ended = ZeroOutcome::from(&outcome);
                let mut texts = Texts::default();
                let problem = match outcome {
                    CommonOutcome::NotSaved(problem) => texts.lend(problem),
                    _ => std::ptr::null(),
                };
                callback(userdata, error, ended, problem);
            },
        );
    }
}

/// Gets the shot delay of `device`, in milliseconds. `delay_ms` is 0 with an error.
///
/// # Safety
///
/// * `handle` must be a live runtime from `rt_init`.
/// * `client` must be a live client from `client_new`.
/// * `userdata` must be thread-safe and stay valid until it is released.
///
/// See the crate's ownership contract for the full rules.
///
/// Since: FFI SDK 0.1.0 (earliest tagged release).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn client_get_shot_delay(
    handle: *const Handle,
    client: *const Client,
    userdata: UserObj,
    device: Device,
    callback: extern "C" fn(userdata: *mut c_void, error: *const Error, delay_ms: u16),
) {
    // SAFETY: This function has the same requirements.
    unsafe {
        request(
            handle,
            client,
            userdata,
            async move |client| client.device(device.into()).get_shot_delay().await,
            pass_number(callback),
        );
    }
}

/// Passes the shot delay of `device`, in milliseconds, to `callback`, once at the start and again
/// after every change.
///
/// `delay_ms` is 0 with an error.
///
/// # Safety
///
/// * `handle` must be a live runtime from `rt_init`.
/// * `client` must be a live client from `client_new`.
/// * `userdata` must be thread-safe and stay valid until it is released.
///
/// See the crate's ownership contract for the full rules.
///
/// Since: FFI SDK 0.1.0 (earliest tagged release).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn client_subscribe_shot_delay(
    handle: *const Handle,
    client: *const Client,
    userdata: UserObj,
    device: Device,
    callback: extern "C" fn(userdata: *mut c_void, error: *const Error, delay_ms: u16),
) -> *mut Subscription {
    // SAFETY: This function has the same requirements.
    unsafe {
        subscribe(
            handle,
            client,
            userdata,
            async move |client| client.device(device.into()).subscribe_shot_delay().await,
            pass_number(callback),
        )
    }
}

/// Sets the shot delay of `device` to `delay_ms` milliseconds.
///
/// To keep it after a restart of Odyssey Desktop, call `client_save_shot_delay`.
///
/// # Safety
///
/// * `handle` must be a live runtime from `rt_init`.
/// * `client` must be a live client from `client_new`.
/// * `userdata` must be thread-safe and stay valid until it is released.
///
/// See the crate's ownership contract for the full rules.
///
/// Since: FFI SDK 0.1.0 (earliest tagged release).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn client_set_shot_delay(
    handle: *const Handle,
    client: *const Client,
    userdata: UserObj,
    device: Device,
    delay_ms: u16,
    callback: extern "C" fn(userdata: *mut c_void, error: *const Error),
) {
    // SAFETY: This function has the same requirements.
    unsafe {
        request(
            handle,
            client,
            userdata,
            async move |client| client.device(device.into()).set_shot_delay(delay_ms).await,
            pass_done(callback),
        );
    }
}

/// Sets the shot delay of `device` back to the default and passes it to `callback`, in milliseconds.
///
/// `delay_ms` is 0 with an error.
///
/// # Safety
///
/// * `handle` must be a live runtime from `rt_init`.
/// * `client` must be a live client from `client_new`.
/// * `userdata` must be thread-safe and stay valid until it is released.
///
/// See the crate's ownership contract for the full rules.
///
/// Since: FFI SDK 0.1.0 (earliest tagged release).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn client_reset_shot_delay(
    handle: *const Handle,
    client: *const Client,
    userdata: UserObj,
    device: Device,
    callback: extern "C" fn(userdata: *mut c_void, error: *const Error, delay_ms: u16),
) {
    // SAFETY: This function has the same requirements.
    unsafe {
        request(
            handle,
            client,
            userdata,
            async move |client| client.device(device.into()).reset_shot_delay().await,
            pass_number(callback),
        );
    }
}

/// Saves the shot delay of `device` so that it survives restarts of Odyssey Desktop.
///
/// # Safety
///
/// * `handle` must be a live runtime from `rt_init`.
/// * `client` must be a live client from `client_new`.
/// * `userdata` must be thread-safe and stay valid until it is released.
///
/// See the crate's ownership contract for the full rules.
///
/// Since: Unreleased.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn client_save_shot_delay(
    handle: *const Handle,
    client: *const Client,
    userdata: UserObj,
    device: Device,
    callback: extern "C" fn(userdata: *mut c_void, error: *const Error),
) {
    // SAFETY: This function has the same requirements.
    unsafe {
        request(
            handle,
            client,
            userdata,
            async move |client| client.device(device.into()).save_shot_delay().await,
            pass_done(callback),
        );
    }
}

/// Reads one sensor register of `device`. `value` is 0 with an error.
///
/// # Safety
///
/// * `handle` must be a live runtime from `rt_init`.
/// * `client` must be a live client from `client_new`.
/// * `userdata` must be thread-safe and stay valid until it is released.
///
/// See the crate's ownership contract for the full rules.
///
/// Since: FFI SDK 0.1.0 (earliest tagged release).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn client_read_register(
    handle: *const Handle,
    client: *const Client,
    userdata: UserObj,
    device: Device,
    port: u8,
    bank: u8,
    address: u8,
    callback: extern "C" fn(userdata: *mut c_void, error: *const Error, value: u8),
) {
    // SAFETY: This function has the same requirements.
    unsafe {
        request(
            handle,
            client,
            userdata,
            async move |client| {
                client
                    .device(device.into())
                    .read_register(port, bank, address)
                    .await
            },
            pass_number(callback),
        );
    }
}

/// Writes one sensor register of `device`.
///
/// # Safety
///
/// * `handle` must be a live runtime from `rt_init`.
/// * `client` must be a live client from `client_new`.
/// * `userdata` must be thread-safe and stay valid until it is released.
///
/// See the crate's ownership contract for the full rules.
///
/// Since: FFI SDK 0.1.0 (earliest tagged release).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn client_write_register(
    handle: *const Handle,
    client: *const Client,
    userdata: UserObj,
    device: Device,
    port: u8,
    bank: u8,
    address: u8,
    data: u8,
    callback: extern "C" fn(userdata: *mut c_void, error: *const Error),
) {
    // SAFETY: This function has the same requirements.
    unsafe {
        request(
            handle,
            client,
            userdata,
            async move |client| {
                client
                    .device(device.into())
                    .write_register(port, bank, address, data)
                    .await
            },
            pass_done(callback),
        );
    }
}

/// Saves the current settings of `device` to its flash memory.
///
/// # Safety
///
/// * `handle` must be a live runtime from `rt_init`.
/// * `client` must be a live client from `client_new`.
/// * `userdata` must be thread-safe and stay valid until it is released.
///
/// See the crate's ownership contract for the full rules.
///
/// Since: FFI SDK 0.1.0 (earliest tagged release).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn client_flash_settings(
    handle: *const Handle,
    client: *const Client,
    userdata: UserObj,
    device: Device,
    callback: extern "C" fn(userdata: *mut c_void, error: *const Error),
) {
    // SAFETY: This function has the same requirements.
    unsafe {
        request(
            handle,
            client,
            userdata,
            async move |client| client.device(device.into()).flash_settings().await,
            pass_done(callback),
        );
    }
}

/// Sends `data` to `device` under vendor tag `tag`, from 0x81 to 0xFE.
///
/// The SDK copies `data` before this returns.
///
/// # Safety
///
/// * `handle` must be a live runtime from `rt_init`.
/// * `client` must be a live client from `client_new`.
/// * `userdata` must be thread-safe and stay valid until it is released.
/// * `data` must point to `len` bytes, or be null if `len` is 0.
///
/// See the crate's ownership contract for the full rules.
///
/// Since: Unreleased.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn client_write_vendor(
    handle: *const Handle,
    client: *const Client,
    userdata: UserObj,
    device: Device,
    tag: u8,
    data: *const u8,
    len: usize,
    callback: extern "C" fn(userdata: *mut c_void, error: *const Error),
) {
    let data = if len == 0 {
        Vec::new()
    } else {
        // SAFETY: The API requires `data` to point to `len` bytes.
        unsafe { std::slice::from_raw_parts(data, len) }.to_vec()
    };
    // SAFETY: This function has the same requirements.
    unsafe {
        request(
            handle,
            client,
            userdata,
            async move |client| client.device(device.into()).write_vendor(tag, data).await,
            pass_done(callback),
        );
    }
}

#[cfg(test)]
mod tests {
    use std::ffi::CStr;
    use std::sync::mpsc::{Receiver, Sender, channel};
    use std::time::Duration;

    use super::*;

    const DEADLINE: Duration = Duration::from_secs(5);

    /// What a callback of a test got, and that the userdata was released.
    #[derive(Debug, PartialEq)]
    enum Seen {
        Error(ClientError, i32, String),
        Value(u8),
        Released,
    }

    /// Userdata that reports to the returned receiver, and frees itself on release.
    fn userdata() -> (UserObj, Receiver<Seen>) {
        extern "C" fn release(sender: *mut c_void) {
            // SAFETY: The SDK passes back the box from below, and releases it once.
            let sender = unsafe { Box::from_raw(sender.cast::<Sender<Seen>>()) };
            let _ = sender.send(Seen::Released);
        }

        let (sender, seen) = channel::<Seen>();
        let userdata = UserObj {
            ptr: Box::into_raw(Box::new(sender)).cast(),
            release: Some(release),
        };
        (userdata, seen)
    }

    extern "C" fn report(userdata: *mut c_void, error: *const Error, value: u8) {
        // SAFETY: The tests use this callback only with `userdata()`, which isn't released yet.
        let sender = unsafe { &*userdata.cast::<Sender<Seen>>() };
        // SAFETY: An error is null or lent until this returns.
        let seen = unsafe { error.as_ref() }.map_or(Seen::Value(value), |error| {
            // SAFETY: The message is lent with the error.
            let message = unsafe { CStr::from_ptr(error.message) };
            Seen::Error(error.kind, error.code, message.to_str().unwrap().to_owned())
        });
        let _ = sender.send(seen);
    }

    fn runtime() -> Handle {
        let tokio_rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .expect("test runtime");
        Handle { tokio_rt }
    }

    /// Subscribes to `items` as if they came from the connection of `client`.
    fn subscribe_to(
        runtime: &Handle,
        client: &Client,
        items: impl Stream<Item = Result<u8, RpcError>> + Send + 'static,
    ) -> (*mut Subscription, Receiver<Seen>) {
        let (userdata, seen) = userdata();
        let closed = client.state.closed.clone();
        let open = async { Ok(items) };
        let subscription = start_subscription(runtime, closed, userdata, open, pass_number(report));
        (subscription, seen)
    }

    fn stream_end() -> Seen {
        Seen::Error(ClientError::StreamEnd, 0, "the stream ended".to_owned())
    }

    #[test]
    fn a_failed_request_says_why_and_releases_the_userdata() {
        let runtime = runtime();
        let client = client_new();
        let (userdata, seen) = userdata();
        let handle = &raw const runtime;
        // SAFETY: Both handles are live.
        unsafe { client_read_register(handle, client, userdata, device(), 0, 0, 0, report) };
        // SAFETY: The client is freed once.
        unsafe { client_free(client) };
        let error = Seen::Error(
            ClientError::NotConnected,
            0,
            "the client is not connected".to_owned(),
        );
        assert_eq!(seen.recv_timeout(DEADLINE), Ok(error));
        assert_eq!(seen.recv_timeout(DEADLINE), Ok(Seen::Released));
    }

    #[test]
    fn a_failure_keeps_its_code_and_its_text() {
        let failure = |status: tonic::Status| {
            let failure = Failure::from(NativeError::from(status));
            (failure.kind, failure.code)
        };
        let missing_call = failure(tonic::Status::unimplemented(""));
        assert_eq!(missing_call, (ClientError::DesktopTooOld, 12));
        let broken = failure(tonic::Status::from_error("the connection broke".into()));
        assert_eq!(broken.0, ClientError::ConnectFailure);
        let full = Failure::from(RpcError::from(tonic::Status::internal("the flash is full")));
        assert_eq!((full.kind, full.code), (ClientError::RpcFailure, 13));
        assert_eq!(full.message.as_c_str(), c"the flash is full");
    }

    #[test]
    fn a_subscription_ends_alone() {
        let runtime = runtime();
        let client = Client::default();
        let first = futures_util::stream::iter([Ok(1)]);
        let (ended, seen) = subscribe_to(&runtime, &client, first.chain(pending()));
        let (_other, other_seen) = subscribe_to(&runtime, &client, pending());
        assert_eq!(seen.recv_timeout(DEADLINE), Ok(Seen::Value(1)));
        // SAFETY: The subscription is freed once.
        unsafe { subscription_free(ended) };
        assert_eq!(seen.recv_timeout(DEADLINE), Ok(stream_end()));
        assert_eq!(seen.recv_timeout(DEADLINE), Ok(Seen::Released));
        assert!(other_seen.try_recv().is_err(), "the other one goes on");
        // SAFETY: The client is live.
        unsafe { client_close(&raw const client) };
        assert_eq!(other_seen.recv_timeout(DEADLINE), Ok(stream_end()));
        assert_eq!(other_seen.recv_timeout(DEADLINE), Ok(Seen::Released));
    }

    #[test]
    fn a_broken_stream_ends_with_its_error() {
        let runtime = runtime();
        let client = Client::default();
        let broken = Err(tonic::Status::permission_denied("not for you").into());
        let items = futures_util::stream::iter([Ok(1), broken, Ok(2)]);
        let (_, seen) = subscribe_to(&runtime, &client, items);
        assert_eq!(seen.recv_timeout(DEADLINE), Ok(Seen::Value(1)));
        let error = Seen::Error(ClientError::RpcFailure, 7, "not for you".to_owned());
        assert_eq!(seen.recv_timeout(DEADLINE), Ok(error));
        assert_eq!(seen.recv_timeout(DEADLINE), Ok(Seen::Released));
        assert!(seen.recv_timeout(DEADLINE).is_err(), "nothing comes after");
    }

    #[test]
    fn freeing_the_runtime_releases_the_userdata_of_what_it_ends() {
        let runtime = Box::into_raw(Box::new(runtime()));
        // SAFETY: The runtime is live until `rt_free`.
        let (_, seen) = subscribe_to(unsafe { &*runtime }, &Client::default(), pending());
        // SAFETY: The runtime is freed once, and nothing borrows it.
        unsafe { crate::rt_free(runtime) };
        assert_eq!(seen.try_recv(), Ok(Seen::Released));
        assert!(seen.try_recv().is_err(), "it is released once");
    }

    #[test]
    fn a_list_is_lent_with_its_length_and_an_empty_one_is_null() {
        extern "C" fn keep_ids(
            ids: *mut c_void,
            error: *const Error,
            screens: *const ScreenInfo,
            len: usize,
        ) {
            assert!(error.is_null());
            assert_eq!(screens.is_null(), len == 0);
            let screens = if len == 0 {
                &[]
            } else {
                // SAFETY: The array holds `len` screens until this returns.
                unsafe { std::slice::from_raw_parts(screens, len) }
            };
            // SAFETY: The test passes a pointer to its own list, which nothing else uses now.
            let ids = unsafe { &mut *ids.cast::<Vec<u8>>() };
            *ids = screens.iter().map(|screen| screen.id).collect();
        }

        let mut seen: Vec<u8> = Vec::new();
        for ids in [&[1, 4][..], &[]] {
            let screens = ids.iter().map(|id| odyssey_hub_common::ScreenInfo {
                id: (*id).into(),
                ..Default::default()
            });
            let userdata = (&raw mut seen).cast();
            pass_list(keep_ids)(userdata, std::ptr::null(), Some(screens.collect()));
            assert_eq!(seen, ids);
        }
    }

    fn pending() -> futures_util::stream::Pending<Result<u8, RpcError>> {
        futures_util::stream::pending()
    }

    fn device() -> Device {
        let listed = odyssey_hub_server_interface::Device {
            uuid: vec![1, 2, 3, 4, 5, 6],
            ..Default::default()
        };
        odyssey_hub_common::device::Device::try_from(listed)
            .expect("a device")
            .into()
    }
}
