use odyssey_hub_common::zero::ZeroOutcome;

use crate::ZeroReply;

impl From<ZeroOutcome> for ZeroReply {
    fn from(outcome: ZeroOutcome) -> Self {
        let (outcome, problem) = match outcome {
            ZeroOutcome::Done => (crate::ZeroOutcome::Done, String::new()),
            ZeroOutcome::NoAim => (crate::ZeroOutcome::NoAim, String::new()),
            ZeroOutcome::NothingToPutBack => (crate::ZeroOutcome::NothingToPutBack, String::new()),
            ZeroOutcome::NotSaved(problem) => (crate::ZeroOutcome::NotSaved, problem),
            ZeroOutcome::Unknown => (crate::ZeroOutcome::Unspecified, String::new()),
        };
        Self {
            outcome: outcome.into(),
            problem,
        }
    }
}

impl From<ZeroReply> for ZeroOutcome {
    fn from(reply: ZeroReply) -> Self {
        // An older hub's reply is empty, which reads as unspecified. It says nothing about how the
        // change ends, so it must not look like one that worked.
        match crate::ZeroOutcome::try_from(reply.outcome) {
            Ok(crate::ZeroOutcome::Done) => Self::Done,
            Ok(crate::ZeroOutcome::NoAim) => Self::NoAim,
            Ok(crate::ZeroOutcome::NothingToPutBack) => Self::NothingToPutBack,
            Ok(crate::ZeroOutcome::NotSaved) => Self::NotSaved(reply.problem),
            Ok(crate::ZeroOutcome::Unspecified) | Err(_) => Self::Unknown,
        }
    }
}

#[cfg(test)]
mod tests {
    use prost::Message as _;

    use super::*;

    #[test]
    fn an_outcome_arrives_as_it_was_sent() {
        for outcome in [
            ZeroOutcome::Done,
            ZeroOutcome::NoAim,
            ZeroOutcome::NothingToPutBack,
            ZeroOutcome::NotSaved("the disk is full".to_owned()),
            ZeroOutcome::Unknown,
        ] {
            assert_eq!(ZeroOutcome::from(ZeroReply::from(outcome.clone())), outcome);
        }
    }

    #[test]
    fn an_older_hub_and_an_older_client_get_along_with_the_reply() {
        let nothing = crate::EmptyReply {}.encode_to_vec();
        let reply = ZeroReply::decode(nothing.as_slice()).unwrap();
        assert_eq!(ZeroOutcome::from(reply), ZeroOutcome::Unknown);
        let done = ZeroReply::from(ZeroOutcome::Done).encode_to_vec();
        crate::EmptyReply::decode(done.as_slice()).unwrap();
    }
}
