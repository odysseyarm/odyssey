//! Zero operations for the selected tracker: taking the sample from the moment of the shot,
//! sending the command, and saying what came of it.

use gpui::{App, Context, Entity, Task};
use odyssey_hub_common::device::Device;
use odyssey_hub_common::events::TrackingEvent;
use odyssey_hub_common::zero::ZeroOutcome;
use odyssey_hub_server::HubDevice;
use tokio::sync::broadcast::error::RecvError;
use tokio_util::sync::CancellationToken;

use super::device_state::{Failure, Operation, ZeroingShots};
use super::history::closest_sample;
use super::{ANSWER_TIMEOUT, ZERO_TARGET, ZeroView};
use crate::hub::Hub;

pub(super) const DISCONNECTED: &str = "The tracker disconnected before it answered, so the zero may be wrong. Reconnect it, then zero again.";

pub(super) const SAVE_DISCONNECTED: &str = "The tracker disconnected before it answered, so the zero may not be saved. Reconnect it, then select Save zero again.";

pub(super) async fn run_operation(
    tracker: HubDevice,
    operation: Operation,
    sample: Option<TrackingEvent>,
    origin: Option<[f32; 2]>,
    unsaved: bool,
    disconnected: CancellationToken,
) -> Result<(), Failure> {
    let target = ZERO_TARGET.into();
    let change = async {
        match operation {
            Operation::Apply => {
                let sight = origin.map(|[x, y]| nalgebra::Translation3::new(x, y, 0.0));
                tracker.zero(sight, target, sample).await
            }
            Operation::Save => tracker.save_zero().await,
            Operation::Reset => tracker.reset_zero().await,
            Operation::Clear => tracker.clear_zero().await,
            Operation::Undo => tracker.undo_zero_change().await,
        }
    };
    let silence = tokio::select! {
        () = disconnected.cancelled() => Silence::Disconnected,
        answer = tokio::time::timeout(ANSWER_TIMEOUT, change) => match answer {
            Ok(Ok(outcome)) => return result(outcome, unsaved),
            Ok(Err(error)) => Silence::Error(error.to_string()),
            Err(_elapsed) => Silence::TooLong,
        },
    };
    Err(no_result(operation, silence))
}

/// Why nobody knows what came of a change.
enum Silence {
    Disconnected,
    TooLong,
    Error(String),
}

fn no_result(operation: Operation, silence: Silence) -> Failure {
    // The zero in use stays as it was, so saving can be tried again.
    let saves = operation == Operation::Save;
    let seconds = ANSWER_TIMEOUT.as_secs();
    let message = match silence {
        Silence::Error(error) => error,
        Silence::Disconnected if saves => SAVE_DISCONNECTED.to_owned(),
        Silence::Disconnected => DISCONNECTED.to_owned(),
        Silence::TooLong if saves => format!(
            "The tracker didn't answer within {seconds} seconds, so the zero may not be saved. Make sure it's turned on and nearby, then select Save zero again."
        ),
        Silence::TooLong => format!(
            "The tracker didn't answer within {seconds} seconds, so the zero may be wrong. Make sure it's turned on and nearby, then zero again."
        ),
    };
    Failure {
        message,
        unknown: !saves,
    }
}

/// What to do about a change that didn't work. **Go back to saved zero** is only there while the
/// zero in use is `unsaved`.
fn result(outcome: ZeroOutcome, unsaved: bool) -> Result<(), Failure> {
    let known = |message: String| Failure {
        message,
        unknown: false,
    };
    Err(match outcome {
        ZeroOutcome::Done => return Ok(()),
        ZeroOutcome::NoAim => known(
            "Couldn't zero. Make sure the tracker can see the screen's markers, then zero again."
                .to_owned(),
        ),
        ZeroOutcome::NothingToPutBack => known(format!(
            "Couldn't put the zero back, because it changed again since. Zero again{}.",
            if unsaved {
                ", or select Go back to saved zero"
            } else {
                ""
            }
        )),
        ZeroOutcome::NotSaved(problem) => known(format!(
            "Couldn't save the zero. Stay on this screen and select Save zero again. ({problem})"
        )),
        ZeroOutcome::Unknown => Failure {
            message: "An unknown error occurred, so the zero may be wrong. Zero again.".to_owned(),
            unknown: true,
        },
    })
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
        let sample = closest_sample(
            &self.history,
            uuid,
            controls.read(cx).state.shot_lookback_ms(),
            impact_timestamp,
        );
        controls.update(cx, |controls, cx| {
            controls.start_operation(Operation::Apply, sample, cx);
        });
    }

    /// Zeroes the selected tracker and replaces its unsaved zero, if its shots do that now.
    pub(super) fn zero_on_shot(
        &mut self,
        device: &Device,
        impact_timestamp: u32,
        cx: &mut Context<Self>,
    ) {
        if self.selected_device == Some(device.uuid) && self.zeroing_shots(cx) != ZeroingShots::None
        {
            self.capture_selected(Some(impact_timestamp), cx);
        }
    }

    /// Which shots of the selected tracker zero it.
    pub(super) fn zeroing_shots(&self, cx: &App) -> ZeroingShots {
        self.selected_device
            .and_then(|uuid| self.controls.get(&uuid))
            .map_or(ZeroingShots::None, |controls| {
                controls.read(cx).state.zeroing_shots
            })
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
    use super::super::device_state::DeviceState;
    use super::*;
    use crate::workspace::Alignment;

    fn message(outcome: ZeroOutcome, unsaved: bool) -> String {
        let failure = result(outcome, unsaved).unwrap_err();
        assert!(!failure.unknown, "the zero is as before");
        failure.message
    }

    #[test]
    fn a_failed_undo_names_only_a_button_that_is_there() {
        for unsaved in [true, false] {
            let message = message(ZeroOutcome::NothingToPutBack, unsaved);
            assert_eq!(message.contains("Go back to saved zero"), unsaved);
        }
    }

    #[test]
    fn a_save_without_an_answer_can_be_tried_again() {
        for operation in Operation::ALL {
            for silence in [Silence::Disconnected, Silence::TooLong] {
                let saves = operation == Operation::Save;
                let failure = no_result(operation, silence);
                assert_eq!(failure.message.contains("select Save zero again"), saves);
                let mut state = DeviceState::new(Alignment::Applied);
                state.begin(operation);
                state.finish(operation, Err(failure));
                assert_eq!(state.can_save(), saves, "{operation:?}");
            }
        }
    }

    #[test]
    fn a_failed_change_says_what_the_hub_found() {
        assert!(result(ZeroOutcome::Done, true).is_ok());
        assert!(message(ZeroOutcome::NoAim, true).contains("markers"));
        let full = ZeroOutcome::NotSaved("no space left on device".into());
        assert!(message(full, true).contains("no space left on device"));
        assert!(result(ZeroOutcome::Unknown, true).is_err_and(|failure| failure.unknown));
    }
}
