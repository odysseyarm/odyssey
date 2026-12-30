use odyssey_hub_common::accessory::AccessoryProblem;
use odyssey_hub_common::config::ScreenGroupError;
use odyssey_hub_server_interface::{
    FailureReason, status_with_accessory_problem, status_with_reason,
};
use tonic::{Code, Status};

use crate::accessories::MarkerRequestError;
use crate::accessory_store::AccessoryEditError;
use crate::device_tasks::TaskError;

/// Whose task an RPC talks to.
#[derive(Clone, Copy, Debug)]
pub(super) enum Task {
    Device,
    Dongle,
}

impl std::fmt::Display for Task {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Device => "device",
            Self::Dongle => "dongle",
        })
    }
}

/// Why an RPC could not be served.
///
/// `Status` is large, so helpers return this and the RPC bodies let `?` convert it.
/// The display text is the message the client receives.
#[derive(Debug, thiserror::Error)]
pub(super) enum RpcError {
    /// A required request field was not set. Carries the field's path.
    #[error("{0} missing")]
    MissingField(&'static str),
    /// A wire value cannot be represented by the device protocol.
    #[error("{0} is out of range")]
    InvalidField(&'static str),
    /// No listed device or dongle matches the request.
    #[error("{0} not found")]
    NotFound(Task),
    /// The task ended before it took the command.
    #[error("{0} task not available")]
    TaskEnded(Task),
    /// The task has too many commands waiting.
    #[error("{0} task is busy")]
    TaskBusy(Task),
    /// The task took the command but dropped its reply channel without answering.
    #[error("{0} task dropped reply")]
    ReplyDropped(Task),
    /// The task answered with a failure.
    #[error("{1}")]
    TaskFailed(Task, TaskError),
    #[error("{0}")]
    Failed(String),
    /// The screen groups can't be changed as asked.
    #[error(transparent)]
    ScreenGroup(ScreenGroupError),
    /// The accessories can't be changed as asked.
    #[error(transparent)]
    Accessory(#[from] AccessoryEditError),
    /// The accessory or its radio can't do that now.
    #[error(transparent)]
    AccessoryProblem(#[from] AccessoryProblem),
}

impl RpcError {
    fn code(&self) -> Code {
        match self {
            Self::MissingField(_)
            | Self::InvalidField(_)
            | Self::Accessory(
                AccessoryEditError::WrongAssignment(_) | AccessoryEditError::Invalid(_),
            ) => Code::InvalidArgument,
            Self::ScreenGroup(_) | Self::AccessoryProblem(_) => Code::FailedPrecondition,
            Self::NotFound(_) | Self::Accessory(AccessoryEditError::NotFound) => Code::NotFound,
            Self::TaskEnded(_) | Self::TaskBusy(_) => Code::Unavailable,
            Self::ReplyDropped(_)
            | Self::TaskFailed(..)
            | Self::Failed(_)
            | Self::Accessory(AccessoryEditError::NotSaved(_)) => Code::Internal,
        }
    }

    /// `None` when all a client can do is show the text.
    fn reason(&self) -> Option<FailureReason> {
        match self {
            // The task ends when its device disconnects.
            Self::NotFound(Task::Device)
            | Self::TaskEnded(Task::Device)
            | Self::ReplyDropped(Task::Device) => Some(FailureReason::DeviceGone),
            Self::TaskFailed(Task::Device, TaskError::NotConnected(_)) => {
                Some(FailureReason::DeviceNotConnected)
            }
            Self::TaskFailed(Task::Device, TaskError::SharedExposure) => {
                Some(FailureReason::SharedExposure)
            }
            Self::MissingField(_)
            | Self::InvalidField(_)
            | Self::NotFound(Task::Dongle)
            | Self::TaskEnded(Task::Dongle)
            | Self::TaskBusy(_)
            | Self::ReplyDropped(Task::Dongle)
            | Self::TaskFailed(Task::Dongle, _)
            | Self::TaskFailed(Task::Device, TaskError::Other(_))
            | Self::Failed(_)
            | Self::ScreenGroup(_)
            | Self::Accessory(_)
            | Self::AccessoryProblem(_) => None,
        }
    }
}

impl From<MarkerRequestError> for RpcError {
    fn from(error: MarkerRequestError) -> Self {
        match error {
            MarkerRequestError::NotConfigured => AccessoryEditError::NotFound.into(),
            MarkerRequestError::NotMarker => {
                AccessoryEditError::Invalid("the accessory is not a marker board").into()
            }
            MarkerRequestError::Failed(problem) => problem.into(),
        }
    }
}

impl From<RpcError> for Status {
    fn from(error: RpcError) -> Self {
        if let RpcError::AccessoryProblem(problem) = error {
            return status_with_accessory_problem(Code::FailedPrecondition, problem);
        }
        let message = error.to_string();
        match error.reason() {
            Some(reason) => status_with_reason(error.code(), message, reason),
            None => Self::new(error.code(), message),
        }
    }
}

#[cfg(test)]
mod tests {
    use odyssey_hub_server_interface::{accessory_problem, failure_reason};

    use super::*;

    /// Desktop shows the text as it is, and the reason decides what it says about it.
    #[test]
    fn a_missing_device_is_named_with_what_is_wrong() {
        let status = Status::from(RpcError::NotFound(Task::Device));
        assert_eq!(status.code(), Code::NotFound);
        assert_eq!(status.message(), "device not found");
        assert_eq!(failure_reason(&status), Some(FailureReason::DeviceGone));
    }

    #[test]
    fn a_missing_dongle_is_no_missing_device() {
        let status = Status::from(RpcError::NotFound(Task::Dongle));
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
            let status = Status::from(RpcError::TaskFailed(Task::Device, error));
            assert_eq!(status.code(), Code::Internal);
            assert_eq!(status.message(), text);
            assert_eq!(failure_reason(&status), reason);
        }
    }

    /// Desktop shows a problem it knows as it is, and adds advice to others.
    #[test]
    fn an_accessory_problem_reaches_the_client_whole() {
        for problem in [
            AccessoryProblem::DongleFull,
            AccessoryProblem::Other("no reply".into()),
        ] {
            let status = Status::from(RpcError::from(problem.clone()));
            assert_eq!(status.code(), Code::FailedPrecondition);
            assert_eq!(status.message(), problem.to_string());
            assert_eq!(failure_reason(&status), None);
            assert_eq!(accessory_problem(&status), Some(problem));
        }
    }
}
