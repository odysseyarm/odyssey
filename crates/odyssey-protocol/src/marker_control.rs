//! GATT services and characteristics of the marker control board.
//!
//! UUID constants hold their bytes in canonical (big-endian) order. Reverse them for BLE
//! advertising data. Accessory registration is separate from BLE bonding.
//!
//! Since: Odyssey Desktop 0.7.4.

/// UUID of the marker control service.
///
/// Since: Odyssey Desktop 0.7.4.
pub const SERVICE_UUID: [u8; 16] = 0x9b7a0001_4f4e_4f44_5953_53455941524du128.to_be_bytes();
/// UUID of the Demand characteristic. See [`parse_demand`].
///
/// Since: Odyssey Desktop 0.7.4.
pub const DEMAND_UUID: [u8; 16] = 0x9b7a0002_4f4e_4f44_5953_53455941524du128.to_be_bytes();
/// UUID of the Mode characteristic. See [`Mode`].
///
/// Since: Odyssey Desktop 0.7.4.
pub const MODE_UUID: [u8; 16] = 0x9b7a0003_4f4e_4f44_5953_53455941524du128.to_be_bytes();
/// UUID of the OTA characteristic, which carries [`crate::ota`] frames.
///
/// Since: Unreleased.
pub const OTA_UUID: [u8; 16] = 0x9b7a0004_4f4e_4f44_5953_53455941524du128.to_be_bytes();
/// Maximum number of OTA data writes that can await confirmation, bounded by the dongle's
/// notification queue.
pub const OTA_WINDOW: usize = 4;
/// Largest OTA write at the default 23-byte ATT MTU, excluding the 3-byte header. A link with a
/// larger negotiated MTU carries frames up to [`max_ota_frame`].
pub const MAX_OTA_WRITE: usize = 20;

/// Returns the largest OTA frame, in bytes, that one write carries at `att_mtu`. The result is
/// at most [`crate::v1::MAX_OTA_FRAME`] and at least [`MAX_OTA_WRITE`].
///
/// Since: Unreleased.
#[must_use]
pub const fn max_ota_frame(att_mtu: u16) -> u16 {
    let payload = att_mtu.saturating_sub(3) as usize;
    let frame = if payload > crate::v1::MAX_OTA_FRAME {
        crate::v1::MAX_OTA_FRAME
    } else if payload < MAX_OTA_WRITE {
        MAX_OTA_WRITE
    } else {
        payload
    };
    frame as u16
}

const _: () = {
    assert!(max_ota_frame(0) == MAX_OTA_WRITE as u16);
    assert!(max_ota_frame(23) == MAX_OTA_WRITE as u16);
    assert!(max_ota_frame(100) == 97);
    assert!(max_ota_frame(247) == crate::v1::MAX_OTA_FRAME as u16);
};

/// UUID of the read/write characteristic for the negotiated `v1` `Hello` exchange.
///
/// The host writes a framed `HostMsg::Request` with request id 1 and `Request::Hello`. The board
/// returns a framed `UnitMsg::Response` with the same id and `Response::Hello`.
/// The demand, mode, and OTA characteristics stay unframed.
///
/// Since: Unreleased.
pub const HELLO_UUID: [u8; 16] = 0x9b7a0005_4f4e_4f44_5953_53455941524du128.to_be_bytes();
/// How long a demand stays active after the last renewal, in milliseconds.
///
/// Since: Odyssey Desktop 0.7.4.
pub const LEASE_MILLIS: u64 = 6000;
/// How often the host renews a demand, in milliseconds.
///
/// Since: Odyssey Desktop 0.7.4.
pub const RENEW_MILLIS: u64 = 2000;
/// Length of the board's pairing window, in seconds.
///
/// Since: Odyssey Desktop 0.7.4.
pub const ENROLLMENT_SECONDS: u8 = 180;

/// Returns the seconds left in the board's pairing window, read from its `ServiceData128`, or
/// `None` if the data is not a pairing state this crate supports.
///
/// The value is advisory.
///
/// Since: Odyssey Desktop 0.7.4.
pub fn parse_pairing_state(data: &[u8]) -> Option<u8> {
    match data {
        [crate::MARKER_PAIRING_STATE_REVISION, seconds] if *seconds <= ENROLLMENT_SECONDS => {
            Some(*seconds)
        }
        _ => None,
    }
}

/// Output mode of the board, as written to the Mode characteristic.
///
/// Since: Odyssey Desktop 0.7.4.
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
#[cfg_attr(feature = "pyo3", pyo3::pyclass(get_all, from_py_object))]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[derive(odyssey_protocol_macros::PostcardSchema, Clone, Copy, Debug, Default, Eq, PartialEq)]
#[repr(u8)]
pub enum Mode {
    /// The output is on while a host holds the demand lease.
    ///
    /// Wire: unversioned BLE Mode characteristic.
    #[default]
    Auto = 0,
    /// The output stays off.
    ///
    /// Wire: unversioned BLE Mode characteristic.
    Off = 1,
    /// The output stays on.
    ///
    /// Wire: unversioned BLE Mode characteristic.
    On = 2,
}

/// Reason a write to the Demand or Mode characteristic was rejected.
///
/// Since: Odyssey Desktop 0.7.4.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum WriteError {
    /// The write is not exactly one byte.
    Length,
    /// The byte is not a recognized value.
    Value,
}

impl Mode {
    /// Parses a write to the Mode characteristic.
    ///
    /// # Errors
    ///
    /// Returns [`WriteError::Length`] if `data` is not exactly one byte, or
    /// [`WriteError::Value`] if the byte is not a recognized mode.
    ///
    /// Since: Odyssey Desktop 0.7.4.
    pub fn parse(data: &[u8]) -> Result<Self, WriteError> {
        match data {
            [0] => Ok(Self::Auto),
            [1] => Ok(Self::Off),
            [2] => Ok(Self::On),
            [_] => Err(WriteError::Value),
            _ => Err(WriteError::Length),
        }
    }
}

/// Parses a write to the Demand characteristic, which accepts acknowledged writes only.
///
/// `[1]` renews the demand lease and `[0]` clears it.
///
/// # Errors
///
/// Returns [`WriteError::Length`] if `data` is not exactly one byte, or [`WriteError::Value`] if
/// the byte is not 0 or 1.
///
/// Since: Odyssey Desktop 0.7.4.
pub fn parse_demand(data: &[u8]) -> Result<bool, WriteError> {
    match data {
        [0] => Ok(false),
        [1] => Ok(true),
        [_] => Err(WriteError::Value),
        _ => Err(WriteError::Length),
    }
}

/// The board's output: its [`Mode`], and the lease that a demand holds in [`Mode::Auto`].
///
/// Times are milliseconds on any clock that only moves forward.
///
/// Since: Unreleased.
#[derive(Debug, Default)]
pub struct OutputState {
    mode: Mode,
    deadline: Option<u64>,
}

impl OutputState {
    /// Returns the state of a board that just started: [`Mode::Auto`] without a demand.
    ///
    /// Since: Unreleased.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            mode: Mode::Auto,
            deadline: None,
        }
    }

    /// Returns the mode.
    ///
    /// Since: Unreleased.
    #[must_use]
    pub const fn mode(&self) -> Mode {
        self.mode
    }

    /// Returns the end of the demand's lease, or `None` without a demand.
    ///
    /// Since: Unreleased.
    #[must_use]
    pub const fn deadline(&self) -> Option<u64> {
        self.deadline
    }

    /// Drops a demand whose lease has run out.
    ///
    /// Since: Unreleased.
    pub fn expire(&mut self, now: u64) {
        if self.deadline.is_some_and(|deadline| now >= deadline) {
            self.deadline = None;
        }
    }

    /// Returns whether the markers are on.
    ///
    /// Since: Unreleased.
    #[must_use]
    pub fn on(&self) -> bool {
        self.mode == Mode::On || (self.mode == Mode::Auto && self.deadline.is_some())
    }

    /// Renews or clears the demand. Outside [`Mode::Auto`], a demand has no effect, also not after
    /// a later change to `Auto`.
    ///
    /// Since: Unreleased.
    pub fn set_demand(&mut self, active: bool, now: u64) {
        self.deadline =
            (active && self.mode == Mode::Auto).then(|| now.saturating_add(LEASE_MILLIS));
    }

    /// Applies a write to the Demand characteristic. See [`parse_demand`].
    ///
    /// # Errors
    ///
    /// Returns [`WriteError`] when `data` is not a valid demand, and changes nothing.
    ///
    /// Since: Unreleased.
    pub fn write_demand(&mut self, data: &[u8], now: u64) -> Result<(), WriteError> {
        self.set_demand(parse_demand(data)?, now);
        Ok(())
    }

    /// Changes the mode, which drops the demand. Setting the current mode again keeps it.
    ///
    /// Since: Unreleased.
    pub fn set_mode(&mut self, mode: Mode) {
        if self.mode != mode {
            self.deadline = None;
            self.mode = mode;
        }
    }

    /// Applies a write to the Mode characteristic. See [`Mode::parse`].
    ///
    /// # Errors
    ///
    /// Returns [`WriteError`] when `data` is not a valid mode, and changes nothing.
    ///
    /// Since: Unreleased.
    pub fn write_mode(&mut self, data: &[u8]) -> Result<(), WriteError> {
        self.set_mode(Mode::parse(data)?);
        Ok(())
    }

    /// Cycles the mode Auto → On → Off → Auto, as a short button click does.
    ///
    /// Since: Unreleased.
    pub fn click(&mut self) {
        self.set_mode(match self.mode {
            Mode::Auto => Mode::On,
            Mode::On => Mode::Off,
            Mode::Off => Mode::Auto,
        });
    }

    /// Drops the demand, as when its host disconnects or the pairing window opens.
    ///
    /// Since: Unreleased.
    pub fn clear_demand(&mut self) {
        self.deadline = None;
    }
}

/// The board's pairing window, open for [`ENROLLMENT_SECONDS`].
///
/// Times are milliseconds on any clock that only moves forward.
///
/// Since: Unreleased.
#[derive(Debug, Default)]
pub struct Enrollment {
    deadline: Option<u64>,
}

impl Enrollment {
    /// Returns a closed window.
    ///
    /// Since: Unreleased.
    #[must_use]
    pub const fn new() -> Self {
        Self { deadline: None }
    }

    /// Opens the window, or starts its time over.
    ///
    /// Since: Unreleased.
    pub fn open(&mut self, now: u64) {
        self.deadline = Some(now.saturating_add(u64::from(ENROLLMENT_SECONDS) * 1000));
    }

    /// Returns whether the window is open.
    ///
    /// Since: Unreleased.
    #[must_use]
    pub fn active(&self, now: u64) -> bool {
        self.deadline.is_some_and(|deadline| now < deadline)
    }

    /// Returns when the window ends or ended, or `None` if it was closed.
    ///
    /// Since: Unreleased.
    #[must_use]
    pub const fn deadline(&self) -> Option<u64> {
        self.deadline
    }

    /// Returns the seconds left, rounded up, which the board advertises. See
    /// [`parse_pairing_state`].
    ///
    /// Since: Unreleased.
    #[must_use]
    pub fn remaining_seconds(&self, now: u64) -> u8 {
        let remaining = self.deadline.unwrap_or(now).saturating_sub(now);
        remaining.div_ceil(1000).min(u64::from(ENROLLMENT_SECONDS)) as u8
    }

    /// Returns when [`Self::remaining_seconds`] changes next, or `None` if the window is not open.
    ///
    /// Since: Unreleased.
    #[must_use]
    pub fn next_change_at(&self, now: u64) -> Option<u64> {
        let left_after = u64::from(self.remaining_seconds(now)).checked_sub(1)?;
        Some(self.deadline? - left_after * 1000)
    }

    /// Closes the window.
    ///
    /// Since: Unreleased.
    pub fn close(&mut self) {
        self.deadline = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pairing_state_requires_supported_version_exact_length_and_bounded_seconds() {
        for seconds in 0..=ENROLLMENT_SECONDS {
            assert_eq!(
                parse_pairing_state(&[crate::MARKER_PAIRING_STATE_REVISION, seconds]),
                Some(seconds)
            );
        }
        for data in [
            &[][..],
            &[crate::MARKER_PAIRING_STATE_REVISION][..],
            &[crate::MARKER_PAIRING_STATE_REVISION, 1, 0][..],
            &[0, 1][..],
            &[crate::MARKER_PAIRING_STATE_REVISION + 1, 1][..],
            &[crate::MARKER_PAIRING_STATE_REVISION, ENROLLMENT_SECONDS + 1][..],
            &[crate::MARKER_PAIRING_STATE_REVISION, u8::MAX][..],
        ] {
            assert_eq!(parse_pairing_state(data), None);
        }
    }

    #[test]
    fn automatic_lease_renew_clear_and_exact_expiry() {
        let mut state = OutputState::default();
        assert_eq!(state.mode(), Mode::Auto);
        assert!(!state.on());
        state.write_demand(&[1], 100).unwrap();
        assert!(state.on());
        state.expire(6099);
        assert!(state.on());
        state.write_demand(&[1], 6100).unwrap();
        assert_eq!(state.deadline(), Some(12100));
        state.expire(12100);
        assert!(!state.on());
        assert_eq!(state.deadline(), None);
        state.write_demand(&[1], 13000).unwrap();
        state.write_demand(&[0], 13001).unwrap();
        assert!(!state.on());
        assert_eq!(state.deadline(), None);
    }

    #[test]
    fn manual_modes_override_and_never_revive_stale_demand() {
        let mut state = OutputState::new();
        state.write_demand(&[1], 0).unwrap();
        state.click();
        assert_eq!(state.mode(), Mode::On);
        assert_eq!(state.deadline(), None);
        state.expire(9000);
        assert!(state.on());
        state.click();
        assert_eq!(state.mode(), Mode::Off);
        state.write_demand(&[1], 10000).unwrap();
        assert!(!state.on());
        state.click();
        assert_eq!(state.mode(), Mode::Auto);
        assert!(!state.on());
        state.write_demand(&[1], 11000).unwrap();
        state.write_mode(&[1]).unwrap();
        state.write_mode(&[0]).unwrap();
        assert!(!state.on());
        state.write_mode(&[2]).unwrap();
        state.clear_demand();
        assert!(state.on());
        state.write_mode(&[0]).unwrap();
        assert!(!state.on());
    }

    #[test]
    fn cleared_demand_stays_off_until_fresh_demand() {
        let mut state = OutputState::new();
        state.write_demand(&[1], 0).unwrap();
        state.clear_demand();
        assert!(!state.on());
        assert_eq!(state.deadline(), None);
        state.write_mode(&[0]).unwrap();
        assert!(!state.on());
        state.write_demand(&[1], 5).unwrap();
        assert!(state.on());
    }

    #[test]
    fn invalid_writes_leave_mode_and_lease_unchanged() {
        let mut state = OutputState::new();
        state.write_demand(&[1], 100).unwrap();
        for bytes in [&[][..], &[0, 1], &[2], &[255]] {
            assert!(state.write_demand(bytes, 200).is_err());
            assert_eq!(state.deadline(), Some(6100));
            assert!(state.on());
        }
        for bytes in [&[][..], &[0, 1], &[3], &[255]] {
            assert!(state.write_mode(bytes).is_err());
            assert_eq!(state.mode(), Mode::Auto);
            assert_eq!(state.deadline(), Some(6100));
        }
    }

    #[test]
    fn physical_window_reports_exact_countdown_boundaries() {
        let mut enrollment = Enrollment::default();
        assert_eq!(enrollment.remaining_seconds(0), 0);
        assert_eq!(enrollment.next_change_at(0), None);
        enrollment.open(100);
        for elapsed in 0..180 {
            let now = 100 + elapsed * 1000;
            assert_eq!(enrollment.remaining_seconds(now), (180 - elapsed) as u8);
            assert_eq!(
                enrollment.remaining_seconds(now + 999),
                (180 - elapsed) as u8
            );
            assert_eq!(enrollment.next_change_at(now), Some(now + 1000));
            assert!(enrollment.active(now + 999));
        }
        assert!(!enrollment.active(180_100));
        assert_eq!(enrollment.remaining_seconds(180_100), 0);
        assert_eq!(enrollment.next_change_at(180_100), None);
    }

    #[test]
    fn physical_window_reopens_closes_and_saturates() {
        let mut enrollment = Enrollment::new();
        enrollment.open(100);
        assert_eq!(enrollment.remaining_seconds(1100), 179);
        enrollment.open(1100);
        assert_eq!(enrollment.remaining_seconds(1100), 180);
        assert_eq!(enrollment.next_change_at(1100), Some(2100));
        enrollment.close();
        assert!(!enrollment.active(1100));
        assert_eq!(enrollment.remaining_seconds(1100), 0);
        assert_eq!(enrollment.next_change_at(1100), None);
        enrollment.open(2100);
        assert_eq!(enrollment.remaining_seconds(2100), 180);
        enrollment.open(u64::MAX - 1);
        assert_eq!(enrollment.remaining_seconds(u64::MAX - 1), 1);
        assert_eq!(enrollment.next_change_at(u64::MAX - 1), Some(u64::MAX));
        assert_eq!(enrollment.remaining_seconds(u64::MAX), 0);
    }
}
