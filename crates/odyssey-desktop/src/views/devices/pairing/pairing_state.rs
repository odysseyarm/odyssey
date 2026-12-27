//! What a pairing row shows: the last thing that happened, and whether a
//! pairing is running. Also what a row pairs, which decides the hub calls.

use odyssey_hub_client::client::{Client, ClientError};
use odyssey_hub_common::device::Device;
use odyssey_hub_common::events::{DeviceEvent, DeviceEventKind, Event};

use crate::views::device_label::format_address;

/// How long the hub keeps a pairing open waiting for the other side.
pub(super) const PAIRING_TIMEOUT_MS: u32 = 120_000;

/// The UI-facing reason a call could not be made without a hub connection.
pub(super) const NOT_CONNECTED: &str = "Odyssey isn't ready yet. Wait a moment and try again.";

#[derive(Default)]
pub(super) struct PairingState {
    pub(super) status: String,
    pub(super) pairing: bool,
    pub(super) command_pending: bool,
    /// The user stopped the pairing, so it ends without a tracker. The report of that can come
    /// before or after the answer to the cancel.
    cancelled: bool,
}

/// The status line for a finished pairing: `Ok` with the tracker, or `Err` with why there is none.
pub(super) fn result_status(
    success: bool,
    paired_address: [u8; 6],
    paired_name: &str,
    error: &str,
) -> Result<String, String> {
    if !success {
        return Err(format!(
            "Couldn't pair. Make sure the tracker is within range of the dongle, then select Pair again. ({error})"
        ));
    }
    let label = if paired_name.is_empty() {
        format_address(paired_address)
    } else {
        format!("{paired_name} ({})", format_address(paired_address))
    };
    Ok(format!("Paired with {label}"))
}

impl PairingState {
    pub(super) fn started(&mut self) {
        self.pairing = true;
        self.cancelled = false;
        self.status =
            "Pairing… Keep the tracker within range of the dongle. This can take up to 2 minutes."
                .into();
    }

    pub(super) fn start_failed(&mut self, error: impl std::fmt::Display) {
        self.error(format_args!(
            "Couldn't start pairing. Make sure the tracker is turned on and the dongle is plugged in, then select Pair again. ({error})"
        ));
        self.pairing = false;
    }

    pub(super) fn cancelling(&mut self) {
        self.cancelled = true;
        self.status = "Cancelling pairing…".into();
    }

    pub(super) fn cancel_failed(&mut self, error: impl std::fmt::Display) {
        self.cancelled = false;
        self.error(format_args!(
            "Couldn't cancel pairing. To try again, select Cancel pairing. ({error})"
        ));
    }

    pub(super) fn cancelled(&mut self) {
        self.status = "Pairing cancelled".into();
        self.pairing = false;
    }

    /// Stops showing a pairing as running, e.g. before its bonds are cleared.
    pub(super) fn stopped(&mut self) {
        self.pairing = false;
    }

    pub(super) fn error(&mut self, error: impl std::fmt::Display) {
        self.status = error.to_string();
    }

    pub(super) fn bonds_cleared(&mut self, message: &str) {
        self.status = message.into();
    }

    pub(super) fn finished(&mut self, result: Result<String, String>) {
        self.pairing = false;
        match result {
            Err(_) if self.cancelled => self.cancelled(),
            Ok(status) | Err(status) => self.status = status,
        }
    }
}

/// What a row pairs: a dongle by id, or a device that pairs with a controller.
#[derive(Clone)]
pub(in crate::views::devices) enum PairTarget {
    Dongle(String),
    Device(Device),
}

impl PairTarget {
    /// How log lines name the pairing.
    pub(super) fn pairing_noun(&self) -> &'static str {
        match self {
            Self::Dongle(_) => "dongle pairing",
            Self::Device(_) => "pairing",
        }
    }

    /// How log lines name the bonds that clearing forgets.
    pub(super) fn bonds_noun(&self) -> &'static str {
        match self {
            Self::Dongle(_) => "dongle bonds",
            Self::Device(_) => "bond",
        }
    }

    pub(super) fn clear_label(&self) -> &'static str {
        match self {
            Self::Dongle(_) => "Forget tracker",
            Self::Device(_) => "Forget all pairings",
        }
    }

    /// The question the clear button asks before it acts.
    pub(super) fn clear_prompt(&self) -> &'static str {
        match self {
            Self::Dongle(_) => {
                "Forget the tracker paired with this dongle? After this, you'll need to pair it again to use it with this dongle."
            }
            Self::Device(_) => {
                "Forget all computers and dongles paired with this tracker? After this, you'll need to pair the tracker again to use it with any of them."
            }
        }
    }

    pub(super) fn cleared_message(&self) -> &'static str {
        match self {
            Self::Dongle(_) => "Tracker forgotten",
            Self::Device(_) => "All pairings forgotten",
        }
    }

    pub(super) async fn start(&self, client: &Client) -> Result<(), ClientError> {
        match self {
            Self::Dongle(id) => {
                client
                    .start_dongle_pairing(id.clone(), PAIRING_TIMEOUT_MS)
                    .await
            }
            Self::Device(device) => {
                client
                    .device(device.clone())
                    .start_pairing(PAIRING_TIMEOUT_MS)
                    .await
            }
        }
    }

    pub(super) async fn cancel(&self, client: &Client) -> Result<(), ClientError> {
        match self {
            Self::Dongle(id) => client.cancel_dongle_pairing(id.clone()).await,
            Self::Device(device) => client.device(device.clone()).cancel_pairing().await,
        }
    }

    pub(super) async fn clear(&self, client: &Client) -> Result<(), ClientError> {
        match self {
            Self::Dongle(id) => client.clear_dongle_bonds(id.clone()).await,
            Self::Device(device) => client.device(device.clone()).clear_bond().await,
        }
    }

    /// The status line for `event` if it reports this target's pairing result.
    pub(super) fn result_of(&self, event: &Event) -> Option<Result<String, String>> {
        match (self, event) {
            (
                Self::Dongle(id),
                Event::DonglePairingResult {
                    dongle_id,
                    success,
                    paired_address,
                    paired_name,
                    error,
                },
            ) if dongle_id == id => {
                Some(result_status(*success, *paired_address, paired_name, error))
            }
            (
                Self::Device(target),
                Event::DeviceEvent(DeviceEvent(
                    device,
                    DeviceEventKind::PairingResult {
                        success,
                        paired_address,
                        paired_name,
                        error,
                    },
                )),
            ) if device.uuid == target.uuid => {
                Some(result_status(*success, *paired_address, paired_name, error))
            }
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failed_start_can_retry_and_finish_without_stale_running_state() {
        let mut state = PairingState::default();
        state.started();
        assert!(state.pairing);
        state.start_failed("Disconnected");
        assert!(!state.pairing);
        state.started();
        assert!(state.pairing);
        state.finished(result_status(true, [1; 6], "Tracker", ""));
        assert!(!state.pairing);
        assert_eq!(state.status, "Paired with Tracker (01:01:01:01:01:01)");
    }

    #[test]
    fn a_cancelled_pairing_did_not_fail_whatever_is_heard_first() {
        let ended = || result_status(false, [0; 6], "", "Pairing cancelled");
        for report_first in [true, false] {
            let mut state = PairingState::default();
            state.started();
            state.cancelling();
            if report_first {
                state.finished(ended());
                state.cancelled();
            } else {
                state.cancelled();
                state.finished(ended());
            }
            assert_eq!(state.status, "Pairing cancelled");
            assert!(!state.pairing);

            state.started();
            state.finished(result_status(false, [0; 6], "", "Pairing timed out"));
            assert!(
                state.status.starts_with("Couldn't pair"),
                "{}",
                state.status
            );
        }
    }
}
