//! Which screen each tracker is aiming at, from the hub's tracking events.
//!
//! A tracker sends about a hundred events a second. Only a change of screen reaches the page. The hub
//! goes on for a few seconds after a tracker lost sight of the markers, so an event alone doesn't
//! mean that the tracker aims at the screen. The point has to be on it.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use futures::StreamExt as _;
use gpui::{Context, Entity, Task};
use nalgebra::Vector2;
use odyssey_common::ScreenId;
use odyssey_hub_common::events::{DeviceEvent, DeviceEventKind, Event};
use odyssey_hub_server::HubService;
use tokio::sync::watch;
use tokio_util::task::AbortOnDropHandle;

use super::ScreensView;
use crate::hub::Hub;
use crate::runtime;

/// How long a screen stays lit after the last point on it. Aiming along its edge doesn't flicker.
const MAX_AGE: Duration = Duration::from_millis(500);
const CHECK_INTERVAL: Duration = Duration::from_millis(100);

/// The last screen a tracker aimed at.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Sight {
    pub(super) screen: ScreenId,
    /// Whether the tracker aims at it right now.
    pub(super) now: bool,
}

/// By tracker. One that has aimed at no screen since the page opened is missing.
pub(super) type Sights = HashMap<[u8; 6], Sight>;

/// When each tracker last aimed at a screen.
#[derive(Default)]
struct Seen(HashMap<[u8; 6], (ScreenId, Instant)>);

/// Whether a point is on its screen, which goes from 0 to 1 in both directions.
fn on_screen(aimpoint: Vector2<f32>) -> bool {
    aimpoint.iter().all(|at| (0.0..=1.0).contains(at))
}

impl Seen {
    fn at(&self, now: Instant) -> Sights {
        let sight = |(uuid, (screen, last)): (&[u8; 6], &(ScreenId, Instant))| {
            let sight = Sight {
                screen: *screen,
                now: now.duration_since(*last) <= MAX_AGE,
            };
            (*uuid, sight)
        };
        self.0.iter().map(sight).collect()
    }
}

fn publish(sights: &watch::Sender<Sights>, new: Sights) {
    sights.send_if_modified(|old| {
        let changed = *old != new;
        if changed {
            *old = new;
        }
        changed
    });
}

async fn follow(service: impl Future<Output = Option<HubService>>, sights: watch::Sender<Sights>) {
    let Some(service) = service.await else {
        return;
    };
    let mut events = service.subscribe_events();
    let mut seen = Seen::default();
    let mut check = tokio::time::interval(CHECK_INTERVAL);
    loop {
        tokio::select! {
            Some(event) = events.next() => {
                if let Event::DeviceEvent(DeviceEvent(
                    device,
                    DeviceEventKind::TrackingEvent(tracking),
                )) = event
                    && on_screen(tracking.aimpoint)
                {
                    seen.0.insert(device.uuid, (tracking.screen_id, Instant::now()));
                }
            }
            _ = check.tick() => publish(&sights, seen.at(Instant::now())),
        }
    }
}

/// Keeps the page's sights current until the task is dropped with the page.
pub(super) fn follow_aim(hub: &Entity<Hub>, cx: &mut Context<ScreensView>) -> Task<()> {
    let (sender, mut sights) = watch::channel(Sights::new());
    let stream = AbortOnDropHandle::new(runtime::spawn(follow(hub.read(cx).started(), sender)));
    cx.spawn(async move |this, cx| {
        let _stream = stream;
        while sights.changed().await.is_ok() {
            let new = sights.borrow_and_update().clone();
            let shown = this.update(cx, |this, cx| {
                this.sights = new;
                cx.notify();
            });
            if shown.is_err() {
                return;
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_point_beside_the_screen_is_not_on_it() {
        assert!(on_screen(Vector2::new(0.0, 1.0)));
        for (x, y) in [(-0.1, 0.5), (0.5, 1.1), (f32::NAN, 0.5)] {
            assert!(!on_screen(Vector2::new(x, y)));
        }
    }

    #[test]
    fn a_tracker_keeps_its_last_screen_after_it_looks_away() {
        let start = Instant::now();
        let mut seen = Seen::default();
        assert!(seen.at(start).is_empty());

        seen.0.insert([1; 6], (ScreenId::new(0), start));
        seen.0.insert([1; 6], (ScreenId::new(3), start));
        let screen = ScreenId::new(3);
        let sight = |now| Sight { screen, now };
        assert_eq!(seen.at(start + MAX_AGE)[&[1; 6]], sight(true));
        assert_eq!(seen.at(start + MAX_AGE * 2)[&[1; 6]], sight(false));
    }
}
