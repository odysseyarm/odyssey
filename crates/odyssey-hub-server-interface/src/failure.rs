//! Why a call failed, for programs. It travels in the details of the gRPC status, next to the code
//! and the text.

use odyssey_hub_common::accessory::AccessoryProblem;
use prost::Message as _;
use tonic::{Code, Status};

use crate::{FailureDetails, FailureReason};

/// A status that tells programs `reason`, and people `message`.
pub fn status_with_reason(code: Code, message: String, reason: FailureReason) -> Status {
    let details = FailureDetails {
        reason: reason.into(),
        accessory_problem: None,
    };
    Status::with_details(code, message, details.encode_to_vec().into())
}

/// A status that tells programs what an accessory needs, and people the same as text.
pub fn status_with_accessory_problem(code: Code, problem: AccessoryProblem) -> Status {
    let message = problem.to_string();
    let details = FailureDetails {
        reason: FailureReason::Unspecified.into(),
        accessory_problem: Some(problem.into()),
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

/// What an accessory needs, according to `status`. `None` when the call failed for another reason.
pub fn accessory_problem(status: &Status) -> Option<AccessoryProblem> {
    let details = FailureDetails::decode(status.details()).ok()?;
    details.accessory_problem.map(Into::into)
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
    fn what_an_accessory_needs_arrives_with_the_status() {
        for problem in [
            AccessoryProblem::PairAgain,
            AccessoryProblem::Other("GATT failed".to_owned()),
        ] {
            let sent = status_with_accessory_problem(Code::FailedPrecondition, problem.clone());
            let received = Status::from_header_map(sent.into_http::<()>().headers()).unwrap();
            assert_eq!(received.message(), problem.to_string());
            assert_eq!(accessory_problem(&received), Some(problem));
            assert_eq!(failure_reason(&received), None);
        }
        assert_eq!(accessory_problem(&Status::not_found("gone")), None);
    }

    #[test]
    fn a_status_without_a_known_reason_has_none() {
        assert_eq!(failure_reason(&Status::not_found("gone")), None);
        let newer = FailureDetails {
            reason: 1000,
            accessory_problem: None,
        };
        let status = Status::with_details(Code::Internal, "no", newer.encode_to_vec().into());
        assert_eq!(failure_reason(&status), None);
        let broken = Status::with_details(Code::Internal, "no", vec![0xff].into());
        assert_eq!(failure_reason(&broken), None);
    }
}
