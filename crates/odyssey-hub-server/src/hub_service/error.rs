use odyssey_hub_common::accessory::AccessoryProblem;
use odyssey_hub_common::config::ScreenGroupError;

use crate::accessories::MarkerRequestError;
use crate::accessory_store::AccessoryEditError;
use crate::device_tasks::TaskError;
use crate::device_tasks::image_stream::ImageError;

/// Whose task a call goes to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Task {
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

/// Why the hub didn't do what it was asked. The text goes to people.
#[derive(Debug, thiserror::Error)]
pub enum HubError {
    /// What the call names can never exist. Carries what is wrong with it.
    #[error("{0} is out of range")]
    OutOfRange(&'static str),
    /// No device or dongle in the list matches the call.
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
    /// No tracker takes this exposure or gain.
    #[error("{0}")]
    Exposure(TaskError),
    /// The screen groups can't be changed as asked.
    #[error(transparent)]
    ScreenGroup(#[from] ScreenGroupError),
    /// The accessories can't be changed as asked.
    #[error(transparent)]
    Accessory(#[from] AccessoryEditError),
    /// The accessory or its radio can't do that now.
    #[error(transparent)]
    AccessoryProblem(#[from] AccessoryProblem),
    /// The camera sends no pictures.
    #[error(transparent)]
    Images(#[from] ImageError),
}

/// A failure that a program can do something about, besides showing the text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeviceFailure {
    /// The device isn't in the device list, or left it before the call was done.
    Gone,
    /// The device is in the list, but has no connection right now that the call can use.
    NotConnected,
    /// The device uses the exposure of its screen group, which the call would change.
    SharedExposure,
}

impl HubError {
    /// `None` when all a program can do is show the text.
    pub fn device_failure(&self) -> Option<DeviceFailure> {
        match self {
            // The task ends when its device disconnects.
            Self::NotFound(Task::Device)
            | Self::TaskEnded(Task::Device)
            | Self::ReplyDropped(Task::Device) => Some(DeviceFailure::Gone),
            Self::TaskFailed(Task::Device, TaskError::NotConnected(_)) => {
                Some(DeviceFailure::NotConnected)
            }
            Self::TaskFailed(Task::Device, TaskError::SharedExposure) => {
                Some(DeviceFailure::SharedExposure)
            }
            Self::OutOfRange(_)
            | Self::NotFound(Task::Dongle)
            | Self::TaskEnded(Task::Dongle)
            | Self::TaskBusy(_)
            | Self::ReplyDropped(Task::Dongle)
            | Self::TaskFailed(Task::Dongle, _)
            | Self::TaskFailed(Task::Device, TaskError::Other(_))
            | Self::Failed(_)
            | Self::Exposure(_)
            | Self::ScreenGroup(_)
            | Self::Accessory(_)
            | Self::AccessoryProblem(_)
            | Self::Images(_) => None,
        }
    }

    /// What the accessory or its radio needs, if the hub knows it. Its text tells the user what to
    /// do.
    pub fn accessory_problem(&self) -> Option<&AccessoryProblem> {
        match self {
            Self::AccessoryProblem(AccessoryProblem::Other(_)) => None,
            Self::AccessoryProblem(problem) => Some(problem),
            _ => None,
        }
    }
}

impl From<MarkerRequestError> for HubError {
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
