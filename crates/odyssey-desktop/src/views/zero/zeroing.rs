//! Zero operations for the selected tracker: taking the sample from the moment of the shot,
//! sending the command, and waiting for the hub to report the result.

use futures::StreamExt as _;
use gpui::{Context, Entity, Task};
use odyssey_hub_client::client::Client;
use odyssey_hub_common::device::Device;
use odyssey_hub_common::events::{DeviceEvent, DeviceEventKind, Event, TrackingEvent};
use tokio::sync::broadcast::error::RecvError;
use tokio_util::sync::CancellationToken;

use super::device_state::{Failure, Operation};
use super::history::closest_sample;
use super::{ANSWER_TIMEOUT, ZERO_TARGET, ZeroView};
use crate::hub::Hub;

pub(super) async fn run_operation(
    client: Client,
    device: Device,
    operation: Operation,
    sample: Option<TrackingEvent>,
    origin: Option<[f32; 2]>,
    unsaved: bool,
    disconnected: CancellationToken,
) -> Result<(), Failure> {
    let mut dispatched = false;
    let result = tokio::time::timeout(ANSWER_TIMEOUT, async {
        let mut events = client.subscribe_events().await.map_err(|error| error.to_string())?;
        let tracker = client.device(device.clone());
        // RPC success only means queued. Subscribe first so a fast result cannot be lost.
        dispatched = true;
        match operation {
            Operation::Apply => match origin {
                Some([x, y]) => tracker.zero(nalgebra::Vector3::new(x, y, 0.0).into(), ZERO_TARGET.into(), sample).await,
                None => tracker.rezero(ZERO_TARGET.into(), sample).await,
            },
            Operation::Save => tracker.save_zero().await,
            Operation::Reset => tracker.reset_zero().await,
            Operation::Clear => tracker.clear_zero().await,
            Operation::Undo => tracker.undo_zero_change().await,
        }.map_err(|error| error.to_string())?;
        loop {
            tokio::select! {
                () = disconnected.cancelled() => return Err("The tracker disconnected before it answered, so the zero may be wrong. Reconnect it, then zero again.".to_owned()),
                event = events.next() => {
                    let event = event.ok_or("Odyssey lost its connection to the tracker, so the zero may be wrong. Zero again.".to_owned())?
                        .map_err(|error| error.to_string())?;
                    if let Event::DeviceEvent(DeviceEvent(source, kind)) = event
                        && source.uuid == device.uuid
                        && let Some(success) = acknowledged_result(operation, &kind)
                    {
                        return Ok(success);
                    }
                }
            }
        }
    }).await;
    match result {
        Ok(Ok(true)) => Ok(()),
        Ok(Ok(false)) => Err(Failure {
            message: refused(operation, unsaved).to_owned(),
            unknown: false,
        }),
        Ok(Err(message)) => Err(Failure {
            message,
            unknown: dispatched,
        }),
        Err(_) => Err(Failure {
            message: format!(
                "The tracker didn't answer within {} seconds, so the zero may be wrong. Make sure it's turned on and nearby, then zero again.",
                ANSWER_TIMEOUT.as_secs()
            ),
            unknown: dispatched,
        }),
    }
}

/// What to do when the hub says that `operation` didn't work. **Go back to saved zero** is only
/// there while the zero in use is `unsaved`.
fn refused(operation: Operation, unsaved: bool) -> &'static str {
    match operation {
        Operation::Apply => {
            "Couldn't zero. Make sure the tracker can see the screen's markers, then zero again."
        }
        Operation::Save => "Couldn't save the zero. Stay on this screen and select Try again.",
        Operation::Reset => {
            "Couldn't go back to the saved zero. Make sure the tracker is connected, then select Try again."
        }
        Operation::Undo if unsaved => {
            "Couldn't put the zero back. Zero again, or select Go back to saved zero."
        }
        Operation::Undo => "Couldn't put the zero back. Zero again.",
        Operation::Clear => {
            "Couldn't remove the zero. Make sure the tracker is connected, then select Try again."
        }
    }
}

fn acknowledged_result(operation: Operation, event: &DeviceEventKind) -> Option<bool> {
    match (operation, event) {
        (
            Operation::Apply | Operation::Reset | Operation::Clear | Operation::Undo,
            DeviceEventKind::ZeroResult(success),
        )
        | (Operation::Save, DeviceEventKind::SaveZeroResult(success)) => Some(*success),
        _ => None,
    }
}

impl ZeroView {
    pub(super) fn capture_selected(
        &mut self,
        impact_timestamp: Option<u32>,
        cx: &mut Context<Self>,
    ) {
        self.refresh_readiness(cx);
        let Some(uuid) = self.selected_device else {
            return;
        };
        let Some(controls) = self.controls.get(&uuid).cloned() else {
            return;
        };
        if !controls.read(cx).state.armed || !controls.read(cx).ready {
            return;
        }
        let sample = closest_sample(
            &self.history,
            uuid,
            controls.read(cx).state.shot_delay_ms(),
            impact_timestamp,
        );
        controls.update(cx, |controls, cx| {
            controls.start_operation(Operation::Apply, sample, cx);
        });
    }

    /// While Keep zeroing on each shot is checked, every shot zeroes the selected
    /// tracker and replaces its unsaved zero. Otherwise only an armed tracker zeroes.
    fn zero_on_shot(&mut self, device: &Device, impact_timestamp: u32, cx: &mut Context<Self>) {
        if self.selected_device != Some(device.uuid) {
            return;
        }
        if self.zero_on_each_shot
            && let Some(controls) = self.controls.get(&device.uuid).cloned()
        {
            controls.update(cx, |controls, cx| {
                controls.state.arm(controls.ready && !controls.pending);
                cx.notify();
            });
        }
        self.capture_selected(Some(impact_timestamp), cx);
    }
}

pub(super) fn zero_on_impact(hub: &Entity<Hub>, cx: &mut Context<ZeroView>) -> Task<()> {
    let mut receiver = hub.read(cx).subscribe_impact();
    cx.spawn(async move |this, cx| {
        loop {
            match receiver.recv().await {
                Ok((device, impact)) => {
                    if this
                        .update(cx, |zero, cx| {
                            zero.zero_on_shot(&device, impact.timestamp, cx);
                        })
                        .is_err()
                    {
                        break;
                    }
                }
                Err(RecvError::Lagged(_)) => {}
                Err(RecvError::Closed) => break,
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failed_undo_names_only_a_button_that_is_there() {
        for unsaved in [true, false] {
            let message = refused(Operation::Undo, unsaved);
            assert_eq!(message.contains("Go back to saved zero"), unsaved);
        }
    }

    #[test]
    fn queue_acceptance_cannot_stand_in_for_device_result() {
        assert_eq!(
            acknowledged_result(Operation::Apply, &DeviceEventKind::SaveZeroResult(true)),
            None
        );
        assert_eq!(
            acknowledged_result(Operation::Save, &DeviceEventKind::ZeroResult(true)),
            None
        );
        for operation in [Operation::Reset, Operation::Clear] {
            assert_eq!(
                acknowledged_result(operation, &DeviceEventKind::ZeroResult(true)),
                Some(true)
            );
            assert_eq!(
                acknowledged_result(operation, &DeviceEventKind::SaveZeroResult(true)),
                None
            );
        }
        assert_eq!(
            acknowledged_result(Operation::Apply, &DeviceEventKind::ZeroResult(false)),
            Some(false)
        );
        assert_eq!(
            acknowledged_result(Operation::Save, &DeviceEventKind::SaveZeroResult(false)),
            Some(false)
        );
    }
}
