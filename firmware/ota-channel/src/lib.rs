//! HAL-independent OTA request/reply service. A board library supplies the flash backend.
//!
//! The worker finishes one write at a time. Only control writes and scheduled packets
//! produce DFU notifications on the link.

#![no_std]

use core::cell::Cell;

use better_ota::{Action, Receiver, Slots};
use embassy_sync::blocking_mutex::raw::{NoopRawMutex, ThreadModeRawMutex};
use embassy_sync::channel::Channel;
use embassy_sync::signal::Signal;
use odyssey_protocol::ota::{Code, MAX_FRAME, Request, STATUS_LEN, nrf_dfu};
use odyssey_protocol::v1::{Error, OtaRequest, OtaStatus};

const QUEUE: usize = 1;

static REQUESTS: Channel<ThreadModeRawMutex, Frame, QUEUE> = Channel::new();
static REPLIES: Channel<ThreadModeRawMutex, Reply, QUEUE> = Channel::new();
static NOTIFICATIONS: Channel<ThreadModeRawMutex, Result<Option<nrf_dfu::Reply>, Error>, QUEUE> =
    Channel::new();

#[derive(Clone, Copy)]
struct Frame {
    nrf_dfu: bool,
    len: u16,
    bytes: [u8; MAX_FRAME],
}

/// Status for the hub, and whether to reset after the reply is sent.
#[derive(Clone, Copy, Debug)]
pub struct Reply {
    /// Encoded `odyssey_protocol::ota::Status`.
    pub status: [u8; STATUS_LEN],
    /// A commit succeeded; the caller resets the device once the reply has gone out.
    pub reset: bool,
}

/// Sends OTA frames to [`run`]. Every copy talks to the same task.
#[derive(Clone, Copy, Debug, Default)]
pub struct OtaHandle;

impl OtaHandle {
    /// Returns the reply to `bytes`, or `None` if the frame is over [`MAX_FRAME`].
    pub async fn request(&self, bytes: &[u8]) -> Option<Reply> {
        Self::send(bytes, false).await?;
        Some(REPLIES.receive().await)
    }

    async fn send(bytes: &[u8], nrf_dfu: bool) -> Option<()> {
        let Ok(len) = u16::try_from(bytes.len()) else {
            return None;
        };
        if bytes.len() > MAX_FRAME {
            return None;
        }
        let mut frame = Frame {
            nrf_dfu,
            len,
            bytes: [0; MAX_FRAME],
        };
        frame.bytes[..bytes.len()].copy_from_slice(bytes);
        REQUESTS.send(frame).await;
        Some(())
    }

    /// Returns a control point notification only when the write requires one.
    pub async fn nrf_dfu(&self, step: &OtaRequest) -> Result<Option<nrf_dfu::Reply>, Error> {
        Self::send(step, true).await.ok_or(Error::InvalidArgument)?;
        NOTIFICATIONS.receive().await
    }

    /// Runs one `v1` OTA step. Returns the status to answer with and whether the caller
    /// resets once that answer has gone out.
    ///
    /// # Errors
    ///
    /// Returns [`Error::InvalidArgument`] for an oversized frame.
    pub async fn step(&self, step: &OtaRequest) -> Result<(OtaStatus, bool), Error> {
        let reply = self.request(step).await.ok_or(Error::InvalidArgument)?;
        Ok((reply.status, reply.reset))
    }
}

/// Current boot state, shared with the startup future on the same executor.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Boot {
    /// Local checks or the flash write are still in progress.
    Starting,
    /// Boot confirmation ran; OTA is served.
    Confirmed,
    /// Startup succeeded; explicit host confirmation is pending.
    AwaitingConfirmation,
    /// Startup failed and the application runs without its sensors; nothing may be staged.
    Failed,
}

/// Owns the receiver for the life of the firmware. `app_slot` and `supported` are reported in
/// every status.
///
/// Until confirmation, nothing may touch the rollback copy. Only an explicit
/// `Confirm` after local checks can release the startup future.
pub async fn run(
    mut slots: impl Slots,
    app_slot: u8,
    supported: u8,
    boot: &Cell<Boot>,
    approval: &Signal<NoopRawMutex, ()>,
) -> ! {
    let mut receiver = Receiver::new();
    loop {
        let frame = REQUESTS.receive().await;
        let input = &frame.bytes[..usize::from(frame.len)];
        if frame.nrf_dfu {
            let notification = if boot.get() != Boot::Confirmed {
                Err(Error::Busy)
            } else {
                match input {
                    [nrf_dfu::CONTROL, value @ ..] => Ok(Some(receiver.nrf_dfu_control(value))),
                    [nrf_dfu::PACKET, data @ ..] => {
                        Ok(receiver.nrf_dfu_packet(&mut slots, data).await)
                    }
                    _ => Err(Error::InvalidArgument),
                }
            };
            NOTIFICATIONS.send(notification).await;
            continue;
        }
        let (status, reset) = if boot.get() == Boot::Confirmed {
            let action = receiver.handle(&mut slots, input).await;
            let status = receiver.status(app_slot, supported);
            (status, matches!(action, Ok(Action::Reset)))
        } else {
            let mut status = receiver.status(app_slot, supported);
            if boot.get() == Boot::AwaitingConfirmation
                && Request::decode(input) == Ok(Request::Confirm)
            {
                boot.set(Boot::Starting);
                approval.signal(());
            }
            status.error = match boot.get() {
                Boot::Failed => Code::SensorFailed,
                Boot::AwaitingConfirmation => Code::AwaitingConfirmation,
                Boot::Starting | Boot::Confirmed => Code::Starting,
            };
            (status, false)
        };
        REPLIES
            .send(Reply {
                status: status.encode(),
                reset,
            })
            .await;
    }
}

#[cfg(test)]
mod tests {
    use core::future::Future;
    use core::pin::pin;
    use core::task::{Context, Poll, Waker};

    use odyssey_protocol::ota::MAX_FRAME;

    use super::OtaHandle;

    #[test]
    fn oversized_frames_fail_without_contacting_worker() {
        let handle = OtaHandle;
        let bytes = [0; MAX_FRAME + 1];
        let mut request = pin!(handle.request(&bytes));
        let mut context = Context::from_waker(Waker::noop());
        assert!(matches!(
            request.as_mut().poll(&mut context),
            Poll::Ready(None)
        ));
    }
}
