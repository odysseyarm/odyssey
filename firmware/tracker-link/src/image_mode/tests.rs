use odyssey_protocol::Port;
use proptest::prelude::*;

use super::*;

const CONFIG: ImageStreamConfig = ImageStreamConfig {
    camera: Port::Nf,
    fps: 5,
};
const USB: u32 = 10;
const SESSION: Session = Session {
    generation: 7,
    usb_generation: USB,
};
const START: Instant = Instant::from_secs(100);

fn at(millis: u64) -> Instant {
    START + Duration::from_millis(millis)
}

fn answer(generation: u32, status: ImageStatusCode) -> Action {
    Action::Answer(ImageStatus { generation, status })
}

fn start(generation: u32) -> ImageCommand {
    ImageCommand::Start {
        generation,
        config: CONFIG,
    }
}

fn capturing() -> ImageMode {
    let mut mode = ImageMode::new();
    assert_eq!(
        mode.command(START, start(7), USB),
        Some(Action::Start(SESSION, CONFIG))
    );
    assert!(mode.is_capturing(SESSION));
    mode
}

/// Restores the settings at once, and returns what the host learns.
fn status_after(end: End, restored: bool) -> Option<ImageStatusCode> {
    let mut mode = capturing();
    mode.end(end);
    assert!(!mode.is_capturing(SESSION));
    let status = mode.restored(restored)?;
    assert_eq!(status.generation, 7);
    Some(status.status)
}

#[test]
fn the_host_learns_how_its_session_ended() {
    let status = |end| status_after(end, true);
    assert_eq!(status(End::Stopped), Some(ImageStatusCode::Stopped));
    assert_eq!(status(End::Expired), Some(ImageStatusCode::LeaseExpired));
    assert_eq!(status(End::Failed), Some(ImageStatusCode::CaptureError));
    assert_eq!(status(End::Disconnected), None);
}

#[test]
fn a_camera_without_its_settings_is_an_error_whatever_ended_the_session() {
    let status = |end| status_after(end, false);
    assert_eq!(status(End::Stopped), Some(ImageStatusCode::CaptureError));
    assert_eq!(status(End::Expired), Some(ImageStatusCode::CaptureError));
    assert_eq!(status(End::Failed), Some(ImageStatusCode::CaptureError));
    assert_eq!(status(End::Disconnected), None);
}

#[test]
fn a_session_ends_when_the_host_is_silent() {
    let mut mode = capturing();
    assert_eq!(mode.deadline(), Some(at(IMAGE_LEASE_TIMEOUT_MS)));
    assert!(!mode.expire(at(IMAGE_LEASE_TIMEOUT_MS - 1)));
    assert!(mode.expire(at(IMAGE_LEASE_TIMEOUT_MS)));
    assert!(!mode.is_capturing(SESSION));
    assert_eq!(mode.deadline(), None);
}

#[test]
fn only_a_renewal_of_the_same_session_that_comes_in_time_extends_it() {
    let mut mode = capturing();
    let renew = |generation| ImageCommand::Renew { generation };
    assert_eq!(mode.command(at(1000), renew(8), USB), None);
    assert_eq!(mode.command(at(1000), renew(7), USB + 1), None);
    assert_eq!(mode.deadline(), Some(at(IMAGE_LEASE_TIMEOUT_MS)));

    assert_eq!(mode.command(at(1000), renew(7), USB), None);
    let deadline = at(1000 + IMAGE_LEASE_TIMEOUT_MS);
    assert_eq!(mode.deadline(), Some(deadline));

    // It waited in the queue while the camera was busy.
    assert_eq!(mode.command(deadline, renew(7), USB), None);
    assert!(mode.expire(deadline));
}

#[test]
fn a_stop_ends_only_its_own_session() {
    let stop = |generation| ImageCommand::Stop { generation };
    let mut mode = capturing();
    let stopped = Some(answer(6, ImageStatusCode::Stopped));
    assert_eq!(mode.command(START, stop(6), USB), stopped);
    assert_eq!(mode.command(START, stop(7), USB + 1), None);
    assert!(mode.is_capturing(SESSION));
    assert_eq!(mode.command(START, stop(7), USB), Some(Action::Stop));
    assert!(!mode.is_capturing(SESSION));
}

#[test]
fn another_session_waits_until_this_one_has_ended() {
    let mut mode = capturing();
    let busy = Some(answer(8, ImageStatusCode::Busy));
    assert_eq!(mode.command(START, start(8), USB), busy);
    assert!(mode.is_capturing(SESSION));
}

#[test]
fn settings_stay_locked_until_the_camera_has_them_back() {
    let mut mode = ImageMode::new();
    assert!(mode.is_tracking());
    mode.command(START, start(7), USB);
    assert!(!mode.is_tracking());
    mode.end(End::Stopped);
    assert!(!mode.is_tracking());
    assert!(mode.restored(false).is_some());
    // A setting that changed now would be overwritten by the next try.
    assert!(!mode.is_tracking() && mode.needs_restore());
    assert_eq!(mode.restored(false), None, "the host knows");
    assert!(!mode.is_tracking() && mode.needs_restore());
    assert_eq!(mode.restored(true), None);
    assert!(mode.is_tracking() && !mode.needs_restore());
}

#[test]
fn a_camera_without_its_settings_takes_no_pictures() {
    let mut mode = capturing();
    mode.end(End::Disconnected);
    mode.restored(false);
    let error = |generation| Some(answer(generation, ImageStatusCode::CaptureError));
    assert_eq!(mode.command(START, start(8), USB), error(8));
    let stop = ImageCommand::Stop { generation: 7 };
    assert_eq!(mode.command(START, stop, USB), error(7));
    assert!(mode.needs_restore());
}

#[test]
fn a_new_host_can_use_the_same_number_again() {
    let mut mode = capturing();
    let next = Session {
        usb_generation: USB + 1,
        ..SESSION
    };
    assert!(!mode.is_capturing(next));
    mode.end(End::Disconnected);
    mode.restored(true);
    mode.command(START, start(7), USB + 1);
    assert!(mode.is_capturing(next));
    assert!(!mode.is_capturing(SESSION));
}

/// The two numbers come from different counters, which can cross.
#[test]
fn a_session_is_not_taken_for_one_with_its_numbers_swapped() {
    let mode = capturing();
    assert!(!mode.is_capturing(Session {
        generation: USB,
        usb_generation: 7,
    }));
}

#[test]
fn a_session_ends_with_the_first_reason() {
    let mut mode = capturing();
    let stop = ImageCommand::Stop { generation: 7 };
    assert_eq!(mode.command(START, stop, USB), Some(Action::Stop));
    mode.end(End::Failed);
    let status = mode.restored(true).map(|status| status.status);
    assert_eq!(status, Some(ImageStatusCode::Stopped));

    mode.end(End::Failed);
    assert!(mode.is_tracking(), "no session runs");
}

#[derive(Clone, Copy, Debug)]
enum Happening {
    Command {
        kind: u8,
        generation: u32,
        usb_generation: u32,
    },
    Wait {
        millis: u64,
    },
    End(End),
    Restored(bool),
}

fn happening() -> impl Strategy<Value = Happening> {
    let end = prop_oneof![Just(End::Failed), Just(End::Disconnected)];
    prop_oneof![
        4 => (0..3_u8, 1..4_u32, 1..3_u32).prop_map(|(kind, generation, usb_generation)| {
            Happening::Command { kind, generation, usb_generation }
        }),
        2 => (0..4000_u64).prop_map(|millis| Happening::Wait { millis }),
        1 => end.prop_map(Happening::End),
        2 => any::<bool>().prop_map(Happening::Restored),
    ]
}

proptest! {
    /// Every start, and every stop of a session that doesn't run, gets one answer. The camera tracks
    /// again only after it got its settings back.
    #[test]
    fn every_session_gets_one_end(happenings in prop::collection::vec(happening(), 1..60)) {
        let mut mode = ImageMode::new();
        let mut now = START;
        let mut running: Option<(Session, Instant)> = None;
        // Whether the camera's settings are away, and the session whose host has to learn its end.
        let mut away = false;
        let mut owed: Option<u32> = None;
        for happening in happenings {
            match happening {
                Happening::Command { kind, generation, usb_generation } => {
                    let command = match kind {
                        0 => start(generation),
                        1 => ImageCommand::Stop { generation },
                        _ => ImageCommand::Renew { generation },
                    };
                    let action = mode.command(now, command, usb_generation);
                    let session = Session { generation, usb_generation };
                    let same = running.is_some_and(|(running, _)| running == session);
                    let stranger = running.is_some_and(|(s, _)| s.usb_generation != usb_generation);
                    match action {
                        Some(Action::Start(started, _)) => {
                            prop_assert!(kind == 0 && !away, "the camera was in use");
                            prop_assert_eq!(started, session);
                            running = Some((session, now + LEASE));
                            away = true;
                        }
                        Some(Action::Stop) => {
                            prop_assert!(kind == 1 && same);
                            running = None;
                            owed = Some(generation);
                        }
                        Some(Action::Answer(status)) => {
                            prop_assert!(kind != 2 && !stranger);
                            prop_assert_eq!(status.generation, generation);
                            prop_assert!(kind == 0 || !same, "it runs and has to stop");
                        }
                        None => {
                            prop_assert!(kind == 2 || stranger, "no answer");
                            if let Some((_, deadline)) = &mut running
                                && same
                                && now < *deadline
                            {
                                *deadline = now + LEASE;
                            }
                        }
                    }
                }
                Happening::Wait { millis } => {
                    now += Duration::from_millis(millis);
                    let ended = running.take_if(|(_, deadline)| *deadline <= now);
                    prop_assert_eq!(mode.expire(now), ended.is_some());
                    owed = ended.map(|(session, _)| session.generation).or(owed);
                }
                Happening::End(end) => {
                    mode.end(end);
                    if let Some((session, _)) = running.take() {
                        owed = (end != End::Disconnected).then_some(session.generation);
                    }
                }
                Happening::Restored(ok) => {
                    // The camera only gets its settings back after a session.
                    if running.is_none() && away {
                        let status = mode.restored(ok);
                        prop_assert_eq!(status.map(|status| status.generation), owed.take());
                        away = !ok;
                    }
                }
            }
            prop_assert_eq!(mode.is_tracking(), !away);
            prop_assert_eq!(mode.needs_restore(), away && running.is_none());
            prop_assert_eq!(mode.deadline(), running.map(|(_, deadline)| deadline));
            if let Some((session, _)) = running {
                prop_assert!(mode.is_capturing(session));
            }
        }
    }
}
