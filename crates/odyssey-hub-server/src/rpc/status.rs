//! What a program on the socket hears when a call fails.

use odyssey_hub_server_interface::{
    FailureReason, status_with_accessory_problem, status_with_reason,
};
use tonic::{Code, Status};

use crate::accessory_store::AccessoryEditError;
use crate::hub_service::{DeviceFailure, HubError};

/// A request that can never work, whatever the hub is doing.
///
/// `Status` is large, so helpers return this and the RPC bodies let `?` convert it. The text is the
/// message the client receives.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub(super) enum RequestError {
    /// A required field was not set. Carries the field's path.
    #[error("{0} missing")]
    Missing(&'static str),
    /// A value that the hub's own types can't hold.
    #[error("{0} is out of range")]
    Invalid(&'static str),
}

impl From<RequestError> for Status {
    fn from(error: RequestError) -> Self {
        Self::invalid_argument(error.to_string())
    }
}

fn code(error: &HubError) -> Code {
    match error {
        HubError::OutOfRange(_)
        | HubError::Exposure(_)
        | HubError::Accessory(
            AccessoryEditError::WrongAssignment(_) | AccessoryEditError::Invalid(_),
        ) => Code::InvalidArgument,
        HubError::ScreenGroup(_) | HubError::AccessoryProblem(_) | HubError::Images(_) => {
            Code::FailedPrecondition
        }
        HubError::NotFound(_) | HubError::Accessory(AccessoryEditError::NotFound) => Code::NotFound,
        HubError::TaskEnded(_) | HubError::TaskBusy(_) => Code::Unavailable,
        HubError::ReplyDropped(_)
        | HubError::TaskFailed(..)
        | HubError::Failed(_)
        | HubError::Accessory(AccessoryEditError::NotSaved(_)) => Code::Internal,
    }
}

impl From<HubError> for Status {
    fn from(error: HubError) -> Self {
        if let HubError::AccessoryProblem(problem) = error {
            return status_with_accessory_problem(Code::FailedPrecondition, problem);
        }
        let message = error.to_string();
        let reason = match error.device_failure() {
            Some(DeviceFailure::Gone) => FailureReason::DeviceGone,
            Some(DeviceFailure::NotConnected) => FailureReason::DeviceNotConnected,
            Some(DeviceFailure::SharedExposure) => FailureReason::SharedExposure,
            None => return Self::new(code(&error), message),
        };
        status_with_reason(code(&error), message, reason)
    }
}

#[cfg(test)]
mod tests {
    use odyssey_hub_common::accessory::AccessoryProblem;
    use odyssey_hub_server_interface::{accessory_problem, failure_reason};

    use super::*;
    use crate::device_tasks::TaskError;
    use crate::hub_service::Task;

    /// An app can show the text, and act on the reason.
    #[test]
    fn a_missing_device_is_named_with_what_is_wrong() {
        let status = Status::from(HubError::NotFound(Task::Device));
        assert_eq!(status.code(), Code::NotFound);
        assert_eq!(status.message(), "device not found");
        assert_eq!(failure_reason(&status), Some(FailureReason::DeviceGone));
    }

    #[test]
    fn a_missing_dongle_is_no_missing_device() {
        let status = Status::from(HubError::NotFound(Task::Dongle));
        assert_eq!(status.message(), "dongle not found");
        assert_eq!(failure_reason(&status), None);
    }

    #[test]
    fn a_tasks_failure_keeps_its_text_and_its_reason() {
        for (error, reason) in [
            (
                TaskError::not_connected("no link"),
                Some(FailureReason::DeviceNotConnected),
            ),
            (
                TaskError::SharedExposure,
                Some(FailureReason::SharedExposure),
            ),
            (TaskError::from("the tracker refused"), None),
        ] {
            let text = error.to_string();
            let status = Status::from(HubError::TaskFailed(Task::Device, error));
            assert_eq!(status.code(), Code::Internal);
            assert_eq!(status.message(), text);
            assert_eq!(failure_reason(&status), reason);
        }
    }

    /// The command-line tool shows a problem it knows as it is.
    #[test]
    fn an_accessory_problem_reaches_the_client_whole() {
        for problem in [
            AccessoryProblem::DongleFull,
            AccessoryProblem::Other("no reply".into()),
        ] {
            let status = Status::from(HubError::from(problem.clone()));
            assert_eq!(status.code(), Code::FailedPrecondition);
            assert_eq!(status.message(), problem.to_string());
            assert_eq!(failure_reason(&status), None);
            assert_eq!(accessory_problem(&status), Some(problem));
        }
    }
}
