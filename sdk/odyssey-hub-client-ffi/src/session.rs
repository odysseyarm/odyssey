use std::collections::HashMap;

use odyssey_hub_client::session as native;

use crate::device::Device;
use crate::event::{ScreenInfo, TrackingEvent};
use crate::fits_header;

/// Odyssey Desktop on this computer, as a session sees it.
///
/// Since: Unreleased.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Desktop {
    /// It isn't running. The session connects once it is.
    NotRunning,
    /// It is older than a call that the session needs. Ask the user to update it.
    TooOld,
    Connected,
}

/// Something that happened once.
///
/// Since: Unreleased.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub enum SessionEvent {
    /// The trigger of a device broke.
    Shot(Shot),
    /// This or another app zeroed the device, or reset its zero. If it didn't work, the zero is as
    /// before.
    Zeroed(ZeroChange),
    /// This or another app saved the zero of the device.
    ZeroSaved(ZeroChange),
    /// The battery level of a device.
    Battery(Battery),
}

/// Since: Unreleased.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct Shot {
    pub device: [u8; 6],
    /// Whether the device was aimed at a calibrated screen.
    pub has_aim: bool,
    /// Where the device was aimed when the trigger broke, not when the shot was reported. All zero
    /// without an aim.
    pub aim: TrackingEvent,
}

/// Since: Unreleased.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct ZeroChange {
    pub device: [u8; 6],
    pub worked: bool,
}

/// Since: Unreleased.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct Battery {
    pub device: [u8; 6],
    pub percent: u8,
    pub charging: bool,
}

impl From<native::SessionEvent> for SessionEvent {
    fn from(event: native::SessionEvent) -> Self {
        use native::SessionEvent as Native;

        match event {
            Native::Shot { device, aim } => Self::Shot(Shot {
                device,
                has_aim: aim.is_some(),
                aim: aim.map_or_default(TrackingEvent::from),
            }),
            Native::Zeroed { device, worked } => Self::Zeroed(ZeroChange { device, worked }),
            Native::ZeroSaved { device, worked } => Self::ZeroSaved(ZeroChange { device, worked }),
            Native::Battery {
                device,
                percent,
                charging,
            } => Self::Battery(Battery {
                device,
                percent,
                charging,
            }),
        }
    }
}

/// A connection to Odyssey Desktop for an app with a loop, such as a game.
///
/// It connects in the background, and again whenever Odyssey Desktop restarts. Call
/// `session_update` once per frame. Everything that the other functions return stays the same until
/// the next update. Use a session from one thread at a time.
///
/// A `device` argument points to the 6 bytes of the UUID of a device from the list.
///
/// Since: Unreleased.
#[derive(Debug)]
pub struct Session {
    native: native::Session,
    devices: Vec<Device>,
    screens: Vec<ScreenInfo>,
    new_aims: HashMap<[u8; 6], Vec<TrackingEvent>>,
}

/// Starts to connect in the background. Pass `OHC_VERSION`. Odyssey Desktop doesn't have to run
/// yet.
///
/// Returns null if the operating system can't start a thread, or if the header that the app was
/// built with doesn't fit this library. In that case it also prints both versions to standard
/// error.
///
/// Since: Unreleased.
#[unsafe(no_mangle)]
pub extern "C" fn session_new(header_version: u32) -> *mut Session {
    let session = fits_header(header_version).then(native::Session::new);
    let Some(Ok(native)) = session else {
        return std::ptr::null_mut();
    };
    Box::into_raw(Box::new(Session {
        native,
        devices: Vec::new(),
        screens: Vec::new(),
        new_aims: HashMap::new(),
    }))
}

/// Ends the connection and frees the session.
///
/// # Safety
///
/// `session` must be null or an owned handle from `session_new`, not in use by another call.
///
/// Since: Unreleased.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn session_free(session: *mut Session) {
    if !session.is_null() {
        // SAFETY: The API requires an owned handle not in use.
        drop(unsafe { Box::from_raw(session) });
    }
}

/// Takes what is new since the last call. Call it once per frame. It never waits for Odyssey
/// Desktop.
///
/// # Safety
///
/// `session` must be a live handle from `session_new`, not in use by another call.
///
/// Since: Unreleased.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn session_update(session: *mut Session) {
    // SAFETY: The API requires a live handle not in use.
    let session = unsafe { &mut *session };
    let native = &mut session.native;
    native.update();
    session.devices = native.devices().iter().cloned().map(Into::into).collect();
    session.screens = native.screens().iter().copied().map(Into::into).collect();
    let aims = |device: &Device| {
        native
            .new_aims(device.uuid)
            .copied()
            .map(Into::into)
            .collect()
    };
    let devices = session.devices.iter();
    session.new_aims = devices.map(|device| (device.uuid, aims(device))).collect();
}

/// Whether the session is connected, and why not.
///
/// # Safety
///
/// `session` must be a live handle from `session_new`.
///
/// Since: Unreleased.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn session_desktop(session: *const Session) -> Desktop {
    // SAFETY: The API requires a live handle.
    match unsafe { &*session }.native.desktop() {
        native::Desktop::NotRunning => Desktop::NotRunning,
        native::Desktop::TooOld => Desktop::TooOld,
        native::Desktop::Connected => Desktop::Connected,
    }
}

/// The connected devices, and their number in `len`. None without a connection.
///
/// The array is valid until the next `session_update`.
///
/// # Safety
///
/// `session` must be a live handle from `session_new`, and `len` must be writable.
///
/// Since: Unreleased.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn session_devices(
    session: *const Session,
    len: *mut usize,
) -> *const Device {
    // SAFETY: The API requires a live handle.
    let session = unsafe { &*session };
    // SAFETY: The API requires a writable length.
    unsafe { lend(&session.devices, len) }
}

/// The calibrated screens, and their number in `len`. None without a connection.
///
/// The array is valid until the next `session_update`.
///
/// # Safety
///
/// `session` must be a live handle from `session_new`, and `len` must be writable.
///
/// Since: Unreleased.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn session_screens(
    session: *const Session,
    len: *mut usize,
) -> *const ScreenInfo {
    // SAFETY: The API requires a live handle.
    let session = unsafe { &*session };
    // SAFETY: The API requires a writable length.
    unsafe { lend(&session.screens, len) }
}

/// Copies where the device aims now to `aim`. Returns `false` if it isn't aimed at a calibrated
/// screen.
///
/// The aim can be up to half a second old, because a device can miss the markers for a moment.
///
/// # Safety
///
/// `session` must be a live handle from `session_new`, `device` must point to 6 bytes, and `aim`
/// must be writable.
///
/// Since: Unreleased.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn session_aim(
    session: *const Session,
    device: *const u8,
    aim: *mut TrackingEvent,
) -> bool {
    // SAFETY: The API requires a live handle.
    let session = unsafe { &*session };
    // SAFETY: The API requires 6 bytes.
    let device = unsafe { uuid(device) };
    let found = session.native.aim(device);
    if let Some(found) = found {
        // SAFETY: The API requires a writable event.
        unsafe { aim.write(found.into()) };
    }
    found.is_some()
}

/// Every aim of the device since the update before the last one, the oldest first, and their number
/// in `len`.
///
/// Most games only need `session_aim`. Use this to draw or measure the whole movement. The array is
/// valid until the next `session_update`.
///
/// # Safety
///
/// `session` must be a live handle from `session_new`, `device` must point to 6 bytes, and `len`
/// must be writable.
///
/// Since: Unreleased.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn session_new_aims(
    session: *const Session,
    device: *const u8,
    len: *mut usize,
) -> *const TrackingEvent {
    // SAFETY: The API requires a live handle.
    let session = unsafe { &*session };
    // SAFETY: The API requires 6 bytes.
    let device = unsafe { uuid(device) };
    let aims = session.new_aims.get(&device);
    // SAFETY: The API requires a writable length.
    unsafe { lend(aims.map_or_default(Vec::as_slice), len) }
}

/// How many aims the session has dropped since it started, because the app didn't call
/// `session_update` for more than a second. It drops nothing else.
///
/// # Safety
///
/// `session` must be a live handle from `session_new`.
///
/// Since: Unreleased.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn session_dropped_aims(session: *const Session) -> u64 {
    // SAFETY: The API requires a live handle.
    unsafe { &*session }.native.dropped_aims()
}

/// Copies the oldest event that the app hasn't taken yet to `event`. Call it until it returns
/// `false`.
///
/// # Safety
///
/// `session` must be a live handle from `session_new`, not in use by another call, and `event` must
/// be writable.
///
/// Since: Unreleased.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn session_next_event(
    session: *mut Session,
    event: *mut SessionEvent,
) -> bool {
    // SAFETY: The API requires a live handle not in use.
    let next = unsafe { &mut *session }.native.next_event();
    if let Some(next) = next {
        // SAFETY: The API requires a writable event.
        unsafe { event.write(next.into()) };
    }
    next.is_some()
}

/// Zeroes the device so that the aim it has now lands on a point of its screen.
///
/// `x` and `y` are fractions of the screen from its top left corner, so the center is 0.5 and 0.5.
/// The device keeps the sight offset that the user measured. A later `Zeroed` event says whether it
/// worked. It doesn't work without an aim.
///
/// # Safety
///
/// `session` must be a live handle from `session_new`, and `device` must point to 6 bytes.
///
/// Since: Unreleased.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn session_zero(session: *const Session, device: *const u8, x: f32, y: f32) {
    // SAFETY: The API requires a live handle.
    let session = unsafe { &*session };
    // SAFETY: The API requires 6 bytes.
    let device = unsafe { uuid(device) };
    session.native.zero(device, x, y);
}

/// Goes back to the saved zero of the device, or removes its zero if none is saved.
///
/// A later `Zeroed` event says whether it worked.
///
/// # Safety
///
/// `session` must be a live handle from `session_new`, and `device` must point to 6 bytes.
///
/// Since: Unreleased.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn session_reset_zero(session: *const Session, device: *const u8) {
    // SAFETY: The API requires a live handle.
    let session = unsafe { &*session };
    // SAFETY: The API requires 6 bytes.
    let device = unsafe { uuid(device) };
    session.native.reset_zero(device);
}

/// Saves the zero of the device so that it survives restarts of Odyssey Desktop.
///
/// A later `ZeroSaved` event says whether it worked.
///
/// # Safety
///
/// `session` must be a live handle from `session_new`, and `device` must point to 6 bytes.
///
/// Since: Unreleased.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn session_save_zero(session: *const Session, device: *const u8) {
    // SAFETY: The API requires a live handle.
    let session = unsafe { &*session };
    // SAFETY: The API requires 6 bytes.
    let device = unsafe { uuid(device) };
    session.native.save_zero(device);
}

/// # Safety
///
/// `device` must point to 6 bytes.
const unsafe fn uuid(device: *const u8) -> [u8; 6] {
    // SAFETY: The caller passes 6 bytes, and bytes have no alignment.
    unsafe { *device.cast() }
}

/// # Safety
///
/// `len` must be writable.
const unsafe fn lend<T>(list: &[T], len: *mut usize) -> *const T {
    // SAFETY: The caller passes a writable length.
    unsafe { len.write(list.len()) };
    list.as_ptr()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_session_can_be_used_before_it_connects() {
        // Another version of the header gets no session.
        assert!(session_new(crate::VERSION ^ 0x100).is_null());
        let session = session_new(crate::VERSION);
        let mut len = 1;
        let mut aim = TrackingEvent::default();
        // SAFETY: The session is live, and the length is a local.
        unsafe { session_devices(session, &raw mut len) };
        assert_eq!(len, 0);
        // SAFETY: The session is live, and the rest are locals.
        assert!(!unsafe { session_aim(session, [1; 6].as_ptr(), &raw mut aim) });
        len = 1;
        // SAFETY: As above.
        unsafe { session_new_aims(session, [1; 6].as_ptr(), &raw mut len) };
        assert_eq!(len, 0);
        // SAFETY: The session is live and freed once.
        unsafe { session_free(session) };
    }

    #[test]
    fn a_shot_without_an_aim_says_so() {
        let device = [1; 6];
        let shot = native::SessionEvent::Shot { device, aim: None };
        let SessionEvent::Shot(shot) = shot.into() else {
            panic!("the event keeps its kind");
        };
        assert!(!shot.has_aim);
        assert_eq!(shot.device, device);
    }
}
