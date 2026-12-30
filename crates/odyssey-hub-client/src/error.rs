use std::error::Error as _;

use odyssey_hub_common::accessory::AccessoryProblem;
use odyssey_hub_server_interface as proto;

/// Why a call failed, for the cases that a program can act on.
///
/// Every other failure has only its text, which is for people.
///
/// Since: Unreleased.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FailureReason {
    /// Odyssey Desktop isn't running, or closed before it answered. Connect again.
    HubNotRunning,
    /// This Odyssey Desktop is too old for the call.
    HubTooOld,
    /// The device isn't in the device list, or left it before the call was done.
    DeviceGone,
    /// The device is in the list, but has no connection right now that the call can use. Calls for
    /// pairing need a USB cable.
    DeviceNotConnected,
    /// The device uses the exposure of its screen group, which the call would change. Give it an
    /// exposure of its own first.
    SharedExposure,
}

/// An error from a hub call, with its gRPC status kept.
///
/// Its `Display` output is only the message the server sent. The `Display` impl of
/// `tonic::Status` adds the code, which would end up in UI error text. Call `into_status`
/// to get the original status when you need the code or metadata.
///
/// Since: Odyssey Desktop 0.6.3.
#[derive(Debug, Clone, thiserror::Error)]
#[error("{}", rpc_message(.0))]
pub struct RpcError(tonic::Status);

impl RpcError {
    /// Returns why the call failed, or `None` if all a program can do is show the message.
    ///
    /// Odyssey Desktop 0.7.5 and older only give [`FailureReason::HubNotRunning`] and
    /// [`FailureReason::HubTooOld`].
    ///
    /// Since: Unreleased.
    pub fn reason(&self) -> Option<FailureReason> {
        // The hub's answers have no source. tonic sets it when the connection breaks.
        if self.0.source().is_some() {
            return Some(FailureReason::HubNotRunning);
        }
        if self.0.code() == tonic::Code::Unimplemented {
            return Some(FailureReason::HubTooOld);
        }
        match proto::failure_reason(&self.0)? {
            proto::FailureReason::Unspecified => None,
            proto::FailureReason::DeviceGone => Some(FailureReason::DeviceGone),
            proto::FailureReason::DeviceNotConnected => Some(FailureReason::DeviceNotConnected),
            proto::FailureReason::SharedExposure => Some(FailureReason::SharedExposure),
        }
    }

    /// Returns what the accessory or its radio needs, if the hub knows it. Its text tells the user
    /// what to do.
    ///
    /// Since: Unreleased.
    pub fn accessory_problem(&self) -> Option<AccessoryProblem> {
        proto::accessory_problem(&self.0)
            .filter(|problem| !matches!(problem, AccessoryProblem::Other(_)))
    }

    /// The answer to a request to zero without a sight offset, which an older hub calls invalid.
    /// Nothing else about such a request can be.
    pub(crate) fn without_sight_offset(status: tonic::Status) -> Self {
        Self(if status.code() == tonic::Code::InvalidArgument {
            tonic::Status::unimplemented("Odyssey Desktop is too old to keep the sight offset")
        } else {
            status
        })
    }

    /// Consumes the error, returning its gRPC status.
    ///
    /// Since: Odyssey Desktop 0.6.3.
    pub fn into_status(self) -> tonic::Status {
        self.0
    }
}

impl From<tonic::Status> for RpcError {
    fn from(status: tonic::Status) -> Self {
        Self(status)
    }
}

impl From<RpcError> for tonic::Status {
    fn from(error: RpcError) -> Self {
        error.0
    }
}

fn rpc_message(status: &tonic::Status) -> String {
    let message = status.message().trim();
    if message.is_empty() {
        status.code().to_string()
    } else {
        message.to_owned()
    }
}

/// The error type for [`Client`] and [`DeviceClient`] calls.
///
/// Since: Odyssey Desktop 0.6.3.
///
/// [`Client`]: crate::client::Client
/// [`DeviceClient`]: crate::client::DeviceClient
#[derive(Debug, thiserror::Error)]
pub enum ClientError {
    /// A hub call failed. The error holds its gRPC status.
    #[error(transparent)]
    Rpc(#[from] RpcError),
    /// The connection to the hub failed.
    #[error(transparent)]
    Transport(#[from] tonic::transport::Error),
    /// A local I/O error, such as a socket name that is invalid on this platform.
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

impl ClientError {
    /// Returns why the call failed, or `None` if all a program can do is show the message. See
    /// [`RpcError::reason`].
    ///
    /// Since: Unreleased.
    pub fn reason(&self) -> Option<FailureReason> {
        match self {
            Self::Rpc(error) => error.reason(),
            Self::Transport(_) => Some(FailureReason::HubNotRunning),
            Self::Io(_) => None,
        }
    }

    /// Returns what the accessory or its radio needs, if the hub knows it. See
    /// [`RpcError::accessory_problem`].
    ///
    /// Since: Unreleased.
    pub fn accessory_problem(&self) -> Option<AccessoryProblem> {
        match self {
            Self::Rpc(error) => error.accessory_problem(),
            Self::Transport(_) | Self::Io(_) => None,
        }
    }
}

/// Lets RPC methods use `?` directly on a `tonic::Status`.
impl From<tonic::Status> for ClientError {
    fn from(status: tonic::Status) -> Self {
        Self::Rpc(status.into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn displays_only_the_trimmed_server_message() {
        let error = RpcError::from(tonic::Status::not_found("  device gone \n"));
        assert_eq!(error.to_string(), "device gone");
    }

    #[test]
    fn displays_the_code_when_the_message_is_blank() {
        let error = RpcError::from(tonic::Status::new(tonic::Code::Unavailable, "  "));
        assert_eq!(error.to_string(), tonic::Code::Unavailable.to_string());
    }

    #[test]
    fn a_program_can_tell_the_failures_apart() {
        let reason = |status: tonic::Status| ClientError::from(status).reason();
        let gone = proto::status_with_reason(
            tonic::Code::NotFound,
            "device not found".to_owned(),
            proto::FailureReason::DeviceGone,
        );
        assert_eq!(reason(gone), Some(FailureReason::DeviceGone));
        // tonic answers this for a method that the hub doesn't have.
        let missing = tonic::Status::new(tonic::Code::Unimplemented, "");
        assert_eq!(reason(missing), Some(FailureReason::HubTooOld));
        let broken = tonic::Status::from_error("the connection broke".into());
        assert_eq!(reason(broken), Some(FailureReason::HubNotRunning));
        assert_eq!(reason(tonic::Status::internal("the flash is full")), None);
    }

    #[test]
    fn a_hub_that_needs_a_sight_offset_is_too_old_to_keep_it() {
        let reason = |status| ClientError::from(RpcError::without_sight_offset(status)).reason();
        let refused = tonic::Status::invalid_argument("missing translation");
        assert_eq!(reason(refused), Some(FailureReason::HubTooOld));
        assert_eq!(reason(tonic::Status::internal("the flash is full")), None);
    }

    #[test]
    fn status_survives_the_round_trip() {
        let status = tonic::Status::permission_denied("no");
        let back = RpcError::from(status).into_status();
        assert_eq!(back.code(), tonic::Code::PermissionDenied);
        assert_eq!(back.message(), "no");
    }
}
