//! Live image capture, run inside the unit's handler.
//!
//! Camera ownership stays in the handler, next to the unit's controls and transport
//! changes, instead of another task opening another USB handle.

use std::time::Duration;

use futures::StreamExt as _;
use odyssey_protocol::ProductId;
use odyssey_protocol::image::{
    IMAGE_LEASE_RENEW_INTERVAL_MS, ImageFrame, ImageStatusCode, ImageStreamConfig,
};
use odyssey_usb::image::ImageStream;
use tokio::time::{Interval, MissedTickBehavior, interval};
use tracing::warn;

use super::{DeviceHandler, Link};
use crate::device_tasks::image_stream::{ImageDelivery, ImageError, ImageFrames};

// Budget for starting or stopping an image session. A start can need a status wait and a
// cleanup Stop before it reports old firmware as unsupported, and the budget covers both.
const IMAGE_SESSION_TIMEOUT: Duration = Duration::from_secs(12);

pub(super) struct ImageSession {
    stream: ImageStream,
    delivery: ImageDelivery,
    /// When to tell the unit that somebody still wants the pictures.
    renewal: Interval,
}

pub(super) async fn next_image_event(
    session: &mut Option<ImageSession>,
) -> Option<odyssey_usb::Result<ImageFrame>> {
    let Some(session) = session else {
        return std::future::pending().await;
    };
    loop {
        tokio::select! {
            biased;
            () = session.delivery.closed() => return None,
            // A closed stream already reports Closed through the frame path.
            _ = session.renewal.tick() => { let _ = session.stream.renew_lease(); }
            frame = session.stream.next() => return frame,
        }
    }
}

fn image_error(error: odyssey_usb::Error) -> ImageError {
    match error {
        odyssey_usb::Error::ImageUsbRequired
        | odyssey_usb::Error::ImageStatus(ImageStatusCode::UsbRequired) => ImageError::NoCable,
        odyssey_usb::Error::ImageUnsupported
        | odyssey_usb::Error::ImageStatus(ImageStatusCode::Unsupported) => ImageError::Unsupported,
        odyssey_usb::Error::ImageStatus(ImageStatusCode::UnsupportedCamera) => {
            ImageError::UnsupportedCamera
        }
        odyssey_usb::Error::ImageStatus(ImageStatusCode::Busy) => ImageError::Busy,
        odyssey_usb::Error::ImageStatus(ImageStatusCode::RebootRequired) => {
            ImageError::RebootRequired
        }
        odyssey_usb::Error::ImageStatus(ImageStatusCode::LeaseExpired) => ImageError::LeaseExpired,
        odyssey_usb::Error::InvalidImage(reason) => ImageError::Damaged(reason),
        error => ImageError::Transport(error.to_string()),
    }
}

/// Whether the sensor of this product stays in image mode until it restarts.
fn needs_reboot_after_images(product_id: u16) -> bool {
    matches!(
        ProductId::from_u16(product_id),
        Some(ProductId::AtsVm | ProductId::AtsLite)
    )
}

impl DeviceHandler {
    /// Whether the camera sends images, or a tracker still needs a reboot after it did.
    pub(super) fn is_in_image_mode(&self) -> bool {
        self.image_session.is_some() || self.image_reboot_required
    }

    pub(super) async fn start_image_session(
        &mut self,
        config: ImageStreamConfig,
    ) -> Result<ImageFrames, ImageError> {
        if self
            .image_session
            .as_ref()
            .is_some_and(|session| session.delivery.is_closed())
        {
            self.stop_image_session(None).await;
        }
        if self.image_session.is_some() {
            return Err(ImageError::Busy);
        }
        if self.image_reboot_required {
            return Err(ImageError::RebootRequired);
        }
        if !ImageStreamConfig::FPS.contains(&config.fps) {
            return Err(ImageError::UnsupportedRate);
        }
        let Some(device) = (self.links.cable())
            .filter(|cable| cable.can_stream())
            .map(|cable: &Link| cable.device.clone())
        else {
            return Err(ImageError::NoCable);
        };
        // Firmware owns marker/image interleaving. Keep IMU, impact and battery
        // subscriptions alive rather than disabling every sensor for diagnostics.
        if self.stream_timers.is_paused() {
            self.on_streams_resume_due().await;
        }
        let result =
            tokio::time::timeout(IMAGE_SESSION_TIMEOUT, device.stream_images(config)).await;
        let stream = match result {
            Ok(Ok(stream)) => stream,
            result => {
                self.image_reboot_required = needs_reboot_after_images(self.device.product_id)
                    && !matches!(
                        &result,
                        Ok(Err(odyssey_usb::Error::ImageUnsupported
                            | odyssey_usb::Error::ImageUsbRequired))
                    );
                if !self.image_reboot_required {
                    self.on_streams_resume_due().await;
                }
                return Err(match result {
                    Ok(Err(error)) => image_error(error),
                    Err(_) => ImageError::StartTimedOut,
                    Ok(Ok(_)) => unreachable!(),
                });
            }
        };
        self.image_reboot_required = needs_reboot_after_images(self.device.product_id);
        let (delivery, response) = ImageDelivery::channel();
        let mut renewal = interval(Duration::from_millis(IMAGE_LEASE_RENEW_INTERVAL_MS));
        renewal.set_missed_tick_behavior(MissedTickBehavior::Delay);
        self.image_session = Some(ImageSession {
            stream,
            delivery,
            renewal,
        });
        Ok(response)
    }

    pub(super) async fn on_image_event(&mut self, frame: Option<odyssey_usb::Result<ImageFrame>>) {
        match frame {
            Some(Ok(frame)) => {
                if let Some(session) = &self.image_session {
                    session.delivery.publish(frame);
                }
            }
            Some(Err(error)) => self.stop_image_session(Some(image_error(error))).await,
            None => self.stop_image_session(None).await,
        }
    }

    pub(super) async fn stop_image_session(&mut self, error: Option<ImageError>) {
        let Some(mut session) = self.image_session.take() else {
            return;
        };
        let stopped = tokio::time::timeout(IMAGE_SESSION_TIMEOUT, session.stream.stop()).await;
        if matches!(
            &stopped,
            Ok(Err(odyssey_usb::Error::ImageStatus(
                ImageStatusCode::RebootRequired
            )))
        ) {
            self.image_reboot_required = true;
        }
        let cleanup_error = match stopped {
            Ok(Ok(())) => None,
            Ok(Err(error)) => {
                warn!("Image stop failed for {:02x?}: {error}", self.device.uuid);
                Some(image_error(error))
            }
            Err(_) => {
                warn!("Image stop timed out for {:02x?}", self.device.uuid);
                Some(ImageError::StopTimedOut)
            }
        };
        session.delivery.finish(error.or(cleanup_error));
        drop(session);
        // The streams restart through the handler's normal lifecycle, every link and
        // retries included, the same way as after a rejected start.
        if !self.image_reboot_required {
            self.on_streams_resume_due().await;
        }
    }
}
