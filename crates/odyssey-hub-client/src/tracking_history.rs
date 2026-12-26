use odyssey_hub_common::events::TrackingEvent;

/// Ring buffer of the most recent tracking events of one device.
///
/// Since: Odyssey Desktop 0.5.0 (earliest tagged release).
#[derive(Debug)]
pub struct TrackingHistory {
    buffer: Vec<Option<TrackingEvent>>,
    head: usize,
    full: bool,
    capacity: usize,
}

impl TrackingHistory {
    /// Creates an empty history that keeps the last `capacity` events.
    ///
    /// Since: Odyssey Desktop 0.5.0 (earliest tagged release).
    pub fn new(capacity: usize) -> Self {
        Self {
            buffer: vec![None; capacity],
            head: 0,
            full: false,
            capacity,
        }
    }

    /// Adds `event` to the history, overwriting the oldest event when the history is full.
    ///
    /// A zero-capacity history discards events.
    ///
    /// Since: Odyssey Desktop 0.5.0 (earliest tagged release).
    pub fn push(&mut self, event: TrackingEvent) {
        if self.capacity == 0 {
            return;
        }
        self.buffer[self.head] = Some(event);
        self.head = (self.head + 1) % self.capacity;
        if self.head == 0 {
            self.full = true;
        }
    }

    /// Returns the most recent event, or `None` if the history is empty.
    ///
    /// Since: Odyssey Desktop 0.5.0 (earliest tagged release).
    pub fn latest(&self) -> Option<TrackingEvent> {
        if self.head == 0 && !self.full {
            return None;
        }
        let idx = (self.head + self.capacity - 1) % self.capacity;
        self.buffer[idx]
    }

    /// Returns the stored event whose timestamp is nearest to `timestamp`, or `None` if the
    /// history is empty. Timestamps are compared modulo 2³², because the device clock wraps
    /// about every 71 minutes.
    ///
    /// If two events are equally near, returns the older one. Of events with the same timestamp, it
    /// returns the last one, which a later camera frame has corrected.
    ///
    /// Since: Odyssey Desktop 0.5.0 (earliest tagged release).
    pub fn get_closest(&self, timestamp: u32) -> Option<TrackingEvent> {
        let len = if self.full { self.capacity } else { self.head };
        let mut best: Option<TrackingEvent> = None;
        let mut best_diff = u32::MAX;

        // Start at the oldest retained event, not physical slot zero after wrap.
        let start = if self.full { self.head } else { 0 };
        let events = self.buffer[start..]
            .iter()
            .chain(self.buffer[..start].iter())
            .take(len)
            .flatten();
        for event in events {
            // The device clock wraps, so the nearest event can be on the other side of zero.
            let ahead = event.timestamp.wrapping_sub(timestamp);
            let diff = ahead.min(ahead.wrapping_neg());
            let replaces =
                best.is_none_or(|best| diff < best_diff || event.timestamp == best.timestamp);
            if replaces {
                best_diff = diff;
                best = Some(*event);
            }
        }
        best
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[expect(
        clippy::default_trait_access,
        reason = "the vector and matrix types belong to nalgebra, which this crate does not depend on"
    )]
    fn event_at(timestamp: u32) -> TrackingEvent {
        let pose = odyssey_hub_common::events::Pose {
            rotation: Default::default(),
            translation: Default::default(),
        };
        TrackingEvent {
            timestamp,
            aimpoint: Default::default(),
            pose,
            aim_pose: pose,
            distance: 0.0,
            screen_id: 0,
        }
    }

    #[test]
    fn the_last_event_of_a_timestamp_counts() {
        let mut history = TrackingHistory::new(4);
        for (timestamp, screen_id) in [(10, 0), (20, 1), (20, 2), (30, 3)] {
            history.push(TrackingEvent {
                screen_id,
                ..event_at(timestamp)
            });
        }
        assert_eq!(history.get_closest(19).map(|e| e.screen_id), Some(2));
    }

    #[test]
    fn empty_history_has_nothing() {
        let history = TrackingHistory::new(3);
        assert!(history.latest().is_none());
        assert!(history.get_closest(10).is_none());
    }

    #[test]
    fn latest_follows_the_newest_push_across_wraparound() {
        let mut history = TrackingHistory::new(2);
        for timestamp in [10, 20, 30] {
            history.push(event_at(timestamp));
            assert_eq!(history.latest().map(|e| e.timestamp), Some(timestamp));
        }
    }

    #[test]
    fn closest_ignores_overwritten_events() {
        let mut history = TrackingHistory::new(2);
        for timestamp in [10, 20, 30] {
            history.push(event_at(timestamp));
        }
        // 10 was overwritten, so 20 is the nearest to 11.
        assert_eq!(history.get_closest(11).map(|e| e.timestamp), Some(20));
        assert_eq!(history.get_closest(100).map(|e| e.timestamp), Some(30));
    }

    #[test]
    fn closest_prefers_the_older_event_on_a_tie() {
        let mut history = TrackingHistory::new(4);
        history.push(event_at(10));
        history.push(event_at(20));
        assert_eq!(history.get_closest(15).map(|e| e.timestamp), Some(10));
    }

    #[test]
    fn closest_prefers_the_older_event_after_wraparound() {
        let mut history = TrackingHistory::new(2);
        for timestamp in [10, 20, 30] {
            history.push(event_at(timestamp));
        }
        assert_eq!(history.get_closest(25).map(|e| e.timestamp), Some(20));
    }

    #[test]
    fn closest_includes_maximum_timestamp_distance() {
        let mut history = TrackingHistory::new(1);
        history.push(event_at(0));
        assert_eq!(history.get_closest(u32::MAX).map(|e| e.timestamp), Some(0));
    }

    #[test]
    fn closest_is_the_newest_event_just_after_the_clock_wraps() {
        let mut history = TrackingHistory::new(3);
        for before in [2_000_000, 1_000_000, 10] {
            history.push(event_at(u32::MAX - before));
        }
        let closest = history.get_closest(5).map(|e| e.timestamp);
        assert_eq!(closest, Some(u32::MAX - 10));
        history.push(event_at(300));
        let closest = history.get_closest(u32::MAX - 5).map(|e| e.timestamp);
        assert_eq!(closest, Some(u32::MAX - 10));
        assert_eq!(history.get_closest(290).map(|e| e.timestamp), Some(300));
    }

    #[test]
    fn zero_capacity_discards_events() {
        let mut history = TrackingHistory::new(0);
        history.push(event_at(10));
        assert!(history.latest().is_none());
        assert!(history.get_closest(10).is_none());
    }
}
