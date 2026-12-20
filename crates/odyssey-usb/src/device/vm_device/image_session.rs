//! Image capture sessions of one unit.
//!
//! `supervise` runs beside the message dispatcher for the life of the link. It is the sole
//! owner of image sessions and awaits every cancellation cleanup instead of detaching it.

use std::sync::Arc;
use std::time::Duration;

use odyssey_protocol::image::{ImageCommand, ImageStatus, ImageStatusCode, ImageStreamConfig};
use odyssey_protocol::v1::{Request, UnitMsg};
use tokio::sync::{mpsc, oneshot};
use tokio_util::sync::CancellationToken;

use super::Core;
use crate::image::{ImageStream, Reassembler};
use crate::{Error, Result};

// Bounded startup plus uncertain-start cleanup fits the hub's control deadline.
const IMAGE_COMMAND_TIMEOUT: Duration = Duration::from_secs(1);
/// Image messages queued for the session before the dispatcher waits.
const IMAGE_QUEUE: usize = 64;

pub(super) struct ImageRequest {
    pub config: ImageStreamConfig,
    pub cancel: CancellationToken,
    pub ready: oneshot::Sender<Result<ImageStream>>,
    pub _keepalive: Arc<(tokio_util::sync::DropGuard, tokio_util::sync::DropGuard)>,
}

pub(super) async fn supervise(
    core: Arc<Core>,
    mut requests: mpsc::Receiver<ImageRequest>,
    shutdown: CancellationToken,
) {
    let mut unsupported = false;
    // A random initial generation avoids collisions after reconnecting to a unit which still
    // has a session from a previous host process.
    let mut generation = rand::random::<u32>();
    loop {
        let request = tokio::select! {
            biased;
            () = shutdown.cancelled() => break,
            request = requests.recv() => match request { Some(request) => request, None => break },
        };
        if request.cancel.is_cancelled() || request.ready.is_closed() {
            continue;
        }
        if unsupported {
            let _ = request.ready.send(Err(Error::ImageUnsupported));
            continue;
        }
        generation = generation.wrapping_add(1);
        let (route, mut events) = mpsc::channel(IMAGE_QUEUE);
        *core.images.lock() = Some(route);
        let started = tokio::select! {
            biased;
            () = shutdown.cancelled() => Err(Error::Closed),
            () = request.cancel.cancelled() => Err(Error::Closed),
            result = tokio::time::timeout(
                IMAGE_COMMAND_TIMEOUT,
                command(&core, &mut events, generation, ImageCommand::Start { generation, config: request.config }),
            ) => result.unwrap_or(Err(Error::Timeout(IMAGE_COMMAND_TIMEOUT))).and_then(started),
        };
        if let Err(error) = started {
            unsupported = matches!(error, Error::ImageUnsupported);
            // Only an uncertain or cancelled startup can have enabled capture. An explicit
            // refusal never needs a second request to the unit.
            if !matches!(
                error,
                Error::ImageUnsupported | Error::ImageUsbRequired | Error::ImageStatus(_)
            ) && let Err(error) = stop(&core, &mut events, generation).await
            {
                tracing::debug!(?error, "image startup cleanup");
            }
            *core.images.lock() = None;
            let _ = request.ready.send(Err(error));
            continue;
        }
        let (done, stopped) = oneshot::channel();
        let (stream, frames) = ImageStream::channel(request.cancel.clone(), stopped);
        let delivered = request.ready.send(Ok(stream)).is_ok();
        let mut assembler = Reassembler::new(generation, request.config.camera);
        let mut accepts_competitors = true;
        if delivered {
            loop {
                tokio::select! {
                    biased;
                    () = shutdown.cancelled() => { frames.send(Err(Error::Closed)); break; },
                    () = request.cancel.cancelled() => break,
                    // Do not queue competing physical sessions behind a stream whose consumer
                    // may keep it open indefinitely.
                    competing = requests.recv(), if accepts_competitors => match competing {
                        Some(competing) => { let _ = competing.ready.send(Err(Error::ImageStatus(ImageStatusCode::Busy))); },
                        None => accepts_competitors = false,
                    },
                    () = frames.renewal_requested() => {
                        let renew = Request::ImageCommand(ImageCommand::Renew { generation });
                        if core.send_detached(renew).await.is_err() { frames.send(Err(Error::Closed)); break; }
                    },
                    message = events.recv() => match message {
                        Some(UnitMsg::ImageChunk(chunk)) => match assembler.chunk(&chunk) {
                            Ok(Some(frame)) => frames.send(Ok(frame)),
                            Ok(None) => {},
                            Err(error) => { frames.send(Err(error)); break; },
                        },
                        Some(UnitMsg::ImageObject(object)) => if let Err(error) = assembler.object(object) {
                            frames.send(Err(error));
                            break;
                        },
                        Some(UnitMsg::ImageStatus(status)) if status.generation == generation => {
                            frames.send(Err(Error::ImageStatus(status.status)));
                            break;
                        },
                        Some(_) => {},
                        None => { frames.send(Err(Error::Closed)); break; },
                    }
                }
            }
        }
        // Late data is discarded with this session and cannot reach a replacement.
        let result = stop(&core, &mut events, generation).await;
        *core.images.lock() = None;
        drop(frames);
        let _ = done.send(result);
    }
    *core.images.lock() = None;
}

/// What a start status means for the caller.
fn started(status: ImageStatus) -> Result<()> {
    match status.status {
        ImageStatusCode::Started => Ok(()),
        ImageStatusCode::Unsupported => Err(Error::ImageUnsupported),
        ImageStatusCode::UsbRequired => Err(Error::ImageUsbRequired),
        other => Err(Error::ImageStatus(other)),
    }
}

/// Sends `command` and returns the status the unit reports for `generation`.
///
/// The response and the status are separate messages in either order, so both are awaited
/// while the queue keeps draining: a full queue would stall the dispatcher and with it the
/// response.
async fn command(
    core: &Core,
    events: &mut mpsc::Receiver<UnitMsg>,
    generation: u32,
    command: ImageCommand,
) -> Result<ImageStatus> {
    let request = core.request_ok(Request::ImageCommand(command));
    tokio::pin!(request);
    let mut answered = false;
    let mut status = None;
    loop {
        tokio::select! {
            result = &mut request, if !answered => match result {
                Ok(()) => answered = true,
                Err(Error::Device(odyssey_protocol::v1::Error::Unsupported)) => {
                    return Err(Error::ImageUnsupported);
                }
                Err(error) => return Err(error),
            },
            message = events.recv() => match message {
                Some(UnitMsg::ImageStatus(reported)) if reported.generation == generation => {
                    status = Some(reported);
                }
                Some(_) => {}
                None => return Err(Error::Closed),
            },
        }
        if answered && let Some(status) = status {
            return Ok(status);
        }
    }
}

async fn stop(core: &Core, events: &mut mpsc::Receiver<UnitMsg>, generation: u32) -> Result<()> {
    tokio::time::timeout(IMAGE_COMMAND_TIMEOUT, async {
        let status = command(core, events, generation, ImageCommand::Stop { generation }).await?;
        match status.status {
            ImageStatusCode::Stopped => Ok(()),
            other => Err(Error::ImageStatus(other)),
        }
    })
    .await
    .map_err(|_elapsed| Error::Timeout(IMAGE_COMMAND_TIMEOUT))?
}

#[cfg(test)]
mod tests;
