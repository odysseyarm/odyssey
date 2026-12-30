//! The camera pictures of a unit, on their way from its handler to whoever asked for them. A slow
//! consumer sees the newest complete frame, never an unbounded pixel backlog or partial frames.

use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};

use futures::Stream;
use futures::task::AtomicWaker;
use odyssey_protocol::image::{ImageFrame, ImageStreamConfig};
use parking_lot::Mutex;
use tokio_util::sync::CancellationToken;

/// Why there are no pictures, or no more of them.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum ImageError {
    #[error("the pictures need the tracker's USB cable")]
    NoCable,
    #[error("the tracker's firmware doesn't support pictures")]
    Unsupported,
    #[error("the tracker doesn't have this camera")]
    UnsupportedCamera,
    #[error("the frame rate must be between {} and {}", ImageStreamConfig::FPS.start(), ImageStreamConfig::FPS.end())]
    UnsupportedRate,
    #[error("something else already uses the tracker's camera")]
    Busy,
    /// Its sensor stays in image mode until then.
    #[error("the tracker has to restart before it can track or send pictures again")]
    RebootRequired,
    #[error("the tracker stopped because Odyssey didn't ask for more pictures")]
    LeaseExpired,
    #[error("the camera didn't start in time")]
    StartTimedOut,
    #[error("the camera didn't stop in time")]
    StopTimedOut,
    #[error("a picture arrived damaged: {0}")]
    Damaged(&'static str),
    #[error("the tracker was needed for something else")]
    Interrupted,
    #[error("the tracker disconnected")]
    Disconnected,
    #[error("the pictures couldn't be sent: {0}")]
    Transport(String),
}

#[derive(Default)]
struct State {
    latest: Option<ImageFrame>,
    finished: bool,
    error: Option<ImageError>,
}

struct Shared {
    state: Mutex<State>,
    waker: AtomicWaker,
    closed: CancellationToken,
}

pub(crate) struct ImageDelivery(Arc<Shared>);

impl std::fmt::Debug for ImageFrames {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ImageFrames").finish_non_exhaustive()
    }
}

/// The pictures as they arrive. Dropping it stops the camera.
pub struct ImageFrames(Arc<Shared>);

impl ImageDelivery {
    pub(crate) fn channel() -> (Self, ImageFrames) {
        let shared = Arc::new(Shared {
            state: Mutex::new(State::default()),
            waker: AtomicWaker::new(),
            closed: CancellationToken::new(),
        });
        (Self(Arc::clone(&shared)), ImageFrames(shared))
    }

    pub(crate) fn publish(&self, frame: ImageFrame) {
        self.0.state.lock().latest = Some(frame);
        self.0.waker.wake();
    }

    pub(crate) fn finish(&self, error: Option<ImageError>) {
        let mut state = self.0.state.lock();
        state.finished = true;
        state.error = error;
        drop(state);
        self.0.waker.wake();
    }

    pub(crate) fn is_closed(&self) -> bool {
        self.0.closed.is_cancelled()
    }

    pub(crate) async fn closed(&self) {
        self.0.closed.cancelled().await;
    }
}

impl Drop for ImageDelivery {
    fn drop(&mut self) {
        self.0.state.lock().finished = true;
        self.0.waker.wake();
    }
}

impl Stream for ImageFrames {
    type Item = Result<ImageFrame, ImageError>;

    fn poll_next(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        // Register before inspecting the slot so publication cannot race a Pending.
        self.0.waker.register(cx.waker());
        let mut state = self.0.state.lock();
        if let Some(frame) = state.latest.take() {
            Poll::Ready(Some(Ok(frame)))
        } else if state.finished {
            Poll::Ready(state.error.take().map(Err))
        } else {
            Poll::Pending
        }
    }
}

impl Drop for ImageFrames {
    fn drop(&mut self) {
        self.0.closed.cancel();
    }
}

#[cfg(test)]
mod tests {
    use futures::StreamExt as _;

    use super::*;

    fn frame(frame_id: u32) -> ImageFrame {
        ImageFrame {
            frame_id,
            timestamp_us: 0,
            camera: odyssey_protocol::Port::Nf,
            width: 98,
            height: 98,
            pixels: vec![frame_id as u8; 98 * 98],
            objects: Vec::new(),
            objects_timestamp_us: 0,
        }
    }

    #[tokio::test]
    async fn slow_consumer_gets_newest_frame_then_terminal_transport_error() {
        let (delivery, mut stream) = ImageDelivery::channel();
        delivery.publish(frame(1));
        delivery.publish(frame(2));
        delivery.finish(Some(ImageError::Disconnected));
        drop(delivery);
        let newest = stream.next().await.unwrap().unwrap();
        assert_eq!(newest.frame_id, 2);
        assert_eq!(newest.pixels, vec![2; 98 * 98]);
        assert_eq!(stream.next().await, Some(Err(ImageError::Disconnected)));
        assert!(stream.next().await.is_none());
    }
}
