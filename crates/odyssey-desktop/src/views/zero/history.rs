//! A short history of tracking events per device, so a zero can use the sample
//! from the moment of the shot instead of the one from the moment of the click.

use std::collections::HashMap;

use futures::StreamExt as _;
use gpui::{Context, Entity, Task};
use odyssey_common::ScreenId;
use odyssey_hub_client::tracking_history::TrackingHistory;
use odyssey_hub_common::device::Device;
use odyssey_hub_common::events::{DeviceEvent, DeviceEventKind, Event, TrackingEvent};
use odyssey_hub_server::HubService;
use tokio::sync::{mpsc, watch};
use tokio_util::task::AbortOnDropHandle;

use super::ZeroView;
use crate::hub::Hub;
use crate::runtime;

/// Events kept per device: more than the longest shot lookback, 1023 ms. A tracker makes one for
/// each motion message, up to 1000 a second, and for each camera frame, 180 a second.
const TRACKING_HISTORY_CAP: usize = 2048;

/// Milliseconds to the microseconds of the device's timestamps.
const MICROS_PER_MILLI: u32 = 1000;

/// Recent tracking events, by device uuid.
pub(super) type HistoryByDevice = HashMap<[u8; 6], TrackingHistory>;

fn record(history: &mut HistoryByDevice, uuid: [u8; 6], event: TrackingEvent) {
    history
        .entry(uuid)
        .or_insert_with(|| TrackingHistory::new(TRACKING_HISTORY_CAP))
        .push(event);
}

/// Sends the tracking events that are about the chosen screen, and keeps its markers lit.
async fn stream_tracking(
    service: impl Future<Output = Option<HubService>>,
    updates: mpsc::Sender<(Device, TrackingEvent)>,
    mut screen: watch::Receiver<Option<ScreenId>>,
) {
    let Some(service) = service.await else {
        return;
    };
    loop {
        let selected = *screen.borrow_and_update();
        let events = selected.map(|screen| service.subscribe_events_for_screen(screen));
        let mut events = match events.transpose() {
            Ok(events) => events.unwrap_or_else(|| futures::stream::pending().boxed()),
            Err(error) => {
                tracing::warn!("Zero can't follow the trackers: {error}");
                futures::stream::pending().boxed()
            }
        };
        loop {
            tokio::select! {
                changed = screen.changed() => {
                    if changed.is_err() {
                        return;
                    }
                    break;
                }
                Some(event) = events.next() => {
                    if let Event::DeviceEvent(DeviceEvent(
                        device,
                        DeviceEventKind::TrackingEvent(tracking),
                    )) = event
                        && Some(tracking.screen_id) == selected
                        && updates.send((device, tracking)).await.is_err()
                    {
                        return;
                    }
                }
            }
        }
    }
}

/// The window owns the stream, so the markers are only lit while Zero is open.
pub(super) fn follow_tracking(
    hub: &Entity<Hub>,
    screen: watch::Receiver<Option<ScreenId>>,
    cx: &mut Context<ZeroView>,
) -> Task<()> {
    let (updates, mut receiver) = mpsc::channel(128);
    let stream = AbortOnDropHandle::new(runtime::spawn(stream_tracking(
        hub.read(cx).started(),
        updates,
        screen,
    )));
    cx.spawn(async move |this, cx| {
        let _stream = stream;
        while let Some((device, event)) = receiver.recv().await {
            let recorded = this.update(cx, |zero, cx| {
                if zero
                    .devices
                    .iter()
                    .any(|known| known.uuid == device.uuid && known.events_connected)
                    && zero
                        .tracking_screen
                        .borrow()
                        .is_some_and(|screen| event.screen_id == screen)
                {
                    record(&mut zero.history, device.uuid, event);
                    zero.tracking
                        .insert(device.uuid, (event, std::time::Instant::now()));
                    if zero.selected_device == Some(device.uuid) {
                        zero.refresh_readiness(cx);
                        cx.notify();
                    }
                }
            });
            if recorded.is_err() {
                break;
            }
        }
    })
}

/// The sample to zero with: the newest one, or for a shot the one from when the trigger broke.
///
/// `impact_timestamp` is the shot's own device timestamp, and the trigger broke `shot_lookback_ms`
/// before it. Accessories report `u32::MAX`, so their shot is taken to be at the newest sample,
/// which is at most one sample interval stale.
pub(super) fn closest_sample(
    history: &HistoryByDevice,
    uuid: [u8; 6],
    shot_lookback_ms: u16,
    impact_timestamp: Option<u32>,
) -> Option<TrackingEvent> {
    let history = history.get(&uuid)?;
    let latest = history.latest()?;
    let shot = match impact_timestamp {
        None => return Some(latest),
        Some(u32::MAX) => latest.timestamp,
        Some(timestamp) => timestamp,
    };
    let lookback_us = u32::from(shot_lookback_ms) * MICROS_PER_MILLI;
    history.get_closest(shot.wrapping_sub(lookback_us))
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    pub(in crate::views::zero) fn event_at(timestamp: u32) -> TrackingEvent {
        let pose = odyssey_hub_common::events::Pose {
            rotation: nalgebra::Matrix3::identity(),
            translation: nalgebra::Matrix3x1::zeros(),
        };
        TrackingEvent {
            timestamp,
            aimpoint: nalgebra::Vector2::zeros(),
            pose,
            aim_pose: pose,
            distance: 0.0,
            screen_id: 0.into(),
        }
    }

    fn history_of(timestamps: &[u32]) -> HistoryByDevice {
        let mut ring = TrackingHistory::new(16);
        for &timestamp in timestamps {
            ring.push(event_at(timestamp));
        }
        HashMap::from([([1; 6], ring)])
    }

    #[test]
    fn without_a_shot_the_newest_sample_counts() {
        let history = history_of(&[1_000_000, 1_010_000, 1_020_000, 1_030_000]);
        let sample = closest_sample(&history, [1; 6], 20, None).expect("a sample");
        assert_eq!(sample.timestamp, 1_030_000);
    }

    #[test]
    fn an_impact_looks_back_from_its_own_timestamp() {
        let history = history_of(&[1_000_000, 1_010_000, 1_020_000, 1_030_000]);
        let sample = closest_sample(&history, [1; 6], 10, Some(1_025_000)).expect("a sample");
        assert_eq!(sample.timestamp, 1_010_000);
    }

    #[test]
    fn an_accessorys_impact_looks_back_from_the_newest_sample() {
        let history = history_of(&[1_000_000, 1_010_000, 1_020_000, 1_030_000]);
        for (lookback_ms, want) in [(0, 1_030_000), (20, 1_010_000)] {
            let sample = closest_sample(&history, [1; 6], lookback_ms, Some(u32::MAX));
            assert_eq!(
                sample.expect("a sample").timestamp,
                want,
                "{lookback_ms} ms"
            );
        }
    }

    #[test]
    fn a_device_without_history_has_no_sample() {
        let history = history_of(&[1_000_000]);
        assert!(closest_sample(&history, [2; 6], 0, None).is_none());
    }
}
