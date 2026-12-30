use odyssey_hub_client::client::ClientError as NativeError;
use odyssey_hub_client::session as native;
use parking_lot::Mutex;

use crate::client::ClientError;
use crate::ffi_common::{Device, ScreenInfo, TrackingEvent, uuid};

/// Odyssey Desktop on this computer, as a `Session` sees it.
///
/// Since: UniFFI SDK 0.5.0.
#[derive(uniffi::Enum, Clone, Copy, Debug, PartialEq, Eq)]
pub enum Desktop {
    /// It isn't running. The session connects once it is.
    NotRunning,
    /// It is older than a call that the session needs. Ask the user to update it.
    TooOld,
    Connected,
}

/// Something that happened once.
///
/// Since: UniFFI SDK 0.5.0.
#[derive(uniffi::Enum, Clone, Debug)]
pub enum SessionEvent {
    /// The trigger of a device broke. `aim` is where the device was aimed at that moment, not when
    /// the shot was reported. It is absent if the device wasn't aimed at a calibrated screen.
    Shot {
        device: Vec<u8>,
        aim: Option<TrackingEvent>,
    },
    /// This or another app zeroed the device, or reset its zero. If it didn't work, the zero is as
    /// before.
    Zeroed { device: Vec<u8>, worked: bool },
    /// This or another app saved the zero of the device.
    ZeroSaved { device: Vec<u8>, worked: bool },
    /// The battery level of a device.
    Battery {
        device: Vec<u8>,
        percent: u8,
        charging: bool,
    },
}

impl From<native::SessionEvent> for SessionEvent {
    fn from(event: native::SessionEvent) -> Self {
        use native::SessionEvent as Native;

        match event {
            Native::Shot { device, aim } => Self::Shot {
                device: device.into(),
                aim: aim.map(Into::into),
            },
            Native::Zeroed { device, worked } => Self::Zeroed {
                device: device.into(),
                worked,
            },
            Native::ZeroSaved { device, worked } => Self::ZeroSaved {
                device: device.into(),
                worked,
            },
            Native::Battery {
                device,
                percent,
                charging,
            } => Self::Battery {
                device: device.into(),
                percent,
                charging,
            },
        }
    }
}

/// A connection to Odyssey Desktop for an app with a loop, such as a game.
///
/// It connects in the background, and again whenever Odyssey Desktop restarts. Call `update` once
/// per frame. Everything that the other methods return stays the same until the next update.
/// Disposing the session ends its connection.
///
/// A `device` argument is the UUID of a device from the list. Any other length than 6 bytes fails
/// with `InvalidArgument`.
///
/// Since: UniFFI SDK 0.5.0.
#[derive(uniffi::Object, Debug)]
pub struct Session(Mutex<native::Session>);

#[uniffi::export]
impl Session {
    /// Starts to connect in the background. Odyssey Desktop doesn't have to run yet.
    ///
    /// # Errors
    ///
    /// Returns `ConnectionFailure` if the operating system can't start a thread.
    ///
    /// Since: UniFFI SDK 0.5.0.
    #[uniffi::constructor]
    pub fn new() -> Result<Self, ClientError> {
        let session = native::Session::new().map_err(NativeError::from)?;
        Ok(Self(Mutex::new(session)))
    }

    /// Takes what is new since the last call. Call it once per frame. It never waits for Odyssey
    /// Desktop.
    ///
    /// Since: UniFFI SDK 0.5.0.
    pub fn update(&self) {
        self.0.lock().update();
    }

    /// Whether the session is connected, and why not.
    ///
    /// Since: UniFFI SDK 0.5.0.
    pub fn desktop(&self) -> Desktop {
        match self.0.lock().desktop() {
            native::Desktop::NotRunning => Desktop::NotRunning,
            native::Desktop::TooOld => Desktop::TooOld,
            native::Desktop::Connected => Desktop::Connected,
        }
    }

    /// The connected devices. Empty without a connection.
    ///
    /// Since: UniFFI SDK 0.5.0.
    pub fn devices(&self) -> Vec<Device> {
        let session = self.0.lock();
        session.devices().iter().cloned().map(Into::into).collect()
    }

    /// The calibrated screens. Empty without a connection.
    ///
    /// Since: UniFFI SDK 0.5.0.
    pub fn screens(&self) -> Vec<ScreenInfo> {
        let session = self.0.lock();
        session.screens().iter().copied().map(Into::into).collect()
    }

    /// Where the device aims now, or nothing if it isn't aimed at a calibrated screen.
    ///
    /// The aim can be up to half a second old, because a device can miss the markers for a moment.
    ///
    /// # Errors
    ///
    /// Returns `InvalidArgument` if `device` isn't a UUID.
    ///
    /// Since: UniFFI SDK 0.5.0.
    pub fn aim(&self, device: Vec<u8>) -> Result<Option<TrackingEvent>, ClientError> {
        Ok(self.0.lock().aim(uuid(device)?).map(Into::into))
    }

    /// Every aim of the device since the update before the last one, the oldest first.
    ///
    /// Most games only need `aim`. Use this to draw or measure the whole movement.
    ///
    /// # Errors
    ///
    /// Returns `InvalidArgument` if `device` isn't a UUID.
    ///
    /// Since: UniFFI SDK 0.5.0.
    pub fn new_aims(&self, device: Vec<u8>) -> Result<Vec<TrackingEvent>, ClientError> {
        let session = self.0.lock();
        let aims = session.new_aims(uuid(device)?);
        Ok(aims.copied().map(Into::into).collect())
    }

    /// How many aims the session has dropped since it started, because the app didn't call
    /// `update` for more than a second. It drops nothing else.
    ///
    /// Since: UniFFI SDK 0.5.0.
    pub fn dropped_aims(&self) -> u64 {
        self.0.lock().dropped_aims()
    }

    /// Takes the oldest event that the app hasn't taken yet. Call it until it returns nothing.
    ///
    /// Since: UniFFI SDK 0.5.0.
    pub fn next_event(&self) -> Option<SessionEvent> {
        self.0.lock().next_event().map(Into::into)
    }

    /// Zeroes the device so that the aim it has now lands on a point of its screen.
    ///
    /// `x` and `y` are fractions of the screen from its top left corner, so the center is 0.5 and
    /// 0.5. The device keeps the sight offset that the user measured. A later `Zeroed` event says
    /// whether it worked. It doesn't work without an `aim`.
    ///
    /// # Errors
    ///
    /// Returns `InvalidArgument` if `device` isn't a UUID.
    ///
    /// Since: UniFFI SDK 0.5.0.
    pub fn zero(&self, device: Vec<u8>, x: f32, y: f32) -> Result<(), ClientError> {
        self.0.lock().zero(uuid(device)?, x, y);
        Ok(())
    }

    /// Goes back to the saved zero of the device, or removes its zero if none is saved.
    ///
    /// A later `Zeroed` event says whether it worked.
    ///
    /// # Errors
    ///
    /// Returns `InvalidArgument` if `device` isn't a UUID.
    ///
    /// Since: UniFFI SDK 0.5.0.
    pub fn reset_zero(&self, device: Vec<u8>) -> Result<(), ClientError> {
        self.0.lock().reset_zero(uuid(device)?);
        Ok(())
    }

    /// Saves the zero of the device so that it survives restarts of Odyssey Desktop.
    ///
    /// A later `ZeroSaved` event says whether it worked.
    ///
    /// # Errors
    ///
    /// Returns `InvalidArgument` if `device` isn't a UUID.
    ///
    /// Since: UniFFI SDK 0.5.0.
    pub fn save_zero(&self, device: Vec<u8>) -> Result<(), ClientError> {
        self.0.lock().save_zero(uuid(device)?);
        Ok(())
    }
}
