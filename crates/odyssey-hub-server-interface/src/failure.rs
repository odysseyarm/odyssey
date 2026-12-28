//! Why a call failed, for programs. It travels in the details of the gRPC status, next to the code
//! and the text.

use prost::Message as _;
use tonic::{Code, Status};

use crate::{FailureDetails, FailureReason};

/// A status that tells programs `reason`, and people `message`.
pub fn status_with_reason(code: Code, message: String, reason: FailureReason) -> Status {
    let details = FailureDetails {
        reason: reason.into(),
    };
    Status::with_details(code, message, details.encode_to_vec().into())
}

/// The reason in `status`. `None` when the hub gave none, or one that is newer than this program.
pub fn failure_reason(status: &Status) -> Option<FailureReason> {
    let details = FailureDetails::decode(status.details()).ok()?;
    FailureReason::try_from(details.reason)
        .ok()
        .filter(|reason| *reason != FailureReason::Unspecified)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_reason_arrives_with_the_status() {
        let reason = FailureReason::SharedExposure;
        let sent = status_with_reason(Code::Internal, "no".to_owned(), reason);
        let received = Status::from_header_map(sent.into_http::<()>().headers()).unwrap();
        assert_eq!(received.code(), Code::Internal);
        assert_eq!(received.message(), "no");
        assert_eq!(failure_reason(&received), Some(reason));
    }

    #[test]
    fn a_status_without_a_known_reason_has_none() {
        assert_eq!(failure_reason(&Status::not_found("gone")), None);
        let newer = FailureDetails { reason: 1000 }.encode_to_vec().into();
        let status = Status::with_details(Code::Internal, "no", newer);
        assert_eq!(failure_reason(&status), None);
        let broken = Status::with_details(Code::Internal, "no", vec![0xff].into());
        assert_eq!(failure_reason(&broken), None);
    }
}
