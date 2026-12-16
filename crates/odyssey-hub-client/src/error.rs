/// An error from a hub call, with its gRPC status kept.
///
/// Its `Display` output is only the message the server sent. The `Display` impl of
/// `tonic::Status` appends the code, details, and gRPC metadata, which would end up
/// verbatim in UI error text. Call `into_status` to get the original status when you
/// need the code or metadata.
///
/// The status is boxed because it is about 176 bytes, which would otherwise make
/// every `Result<_, RpcError>` and `Result<_, ClientError>` that large.
///
/// Since: Odyssey Desktop 0.6.3.
#[derive(Debug, Clone, thiserror::Error)]
#[error("{}", rpc_message(.0))]
pub struct RpcError(Box<tonic::Status>);

impl RpcError {
    /// Consumes the error, returning its gRPC status.
    ///
    /// Since: Odyssey Desktop 0.6.3.
    pub fn into_status(self) -> tonic::Status {
        *self.0
    }
}

impl From<tonic::Status> for RpcError {
    fn from(status: tonic::Status) -> Self {
        Self(Box::new(status))
    }
}

impl From<RpcError> for tonic::Status {
    fn from(error: RpcError) -> Self {
        *error.0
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
    fn status_survives_the_round_trip() {
        let status = tonic::Status::permission_denied("no");
        let back = RpcError::from(status).into_status();
        assert_eq!(back.code(), tonic::Code::PermissionDenied);
        assert_eq!(back.message(), "no");
    }
}
