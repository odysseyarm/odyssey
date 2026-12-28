//! Notices that nobody takes the reports of a tracker any more.

use embassy_time::{Duration, Instant};

/// How long every report may be left lying. A computer that is only busy takes some of them again
/// long before.
pub const UNREAD_LIMIT: Duration = Duration::from_secs(10);

/// Since when the computer has taken no report, if it has stopped.
///
/// It stops when it goes to sleep and when Odyssey is closed. Neither ends the Bluetooth link, so
/// the tracker would go on for nobody until its battery is empty. A new link starts without
/// streams, and a tracker that is not used turns itself off.
#[derive(Debug, Default)]
pub struct Unread(Option<Instant>);

impl Unread {
    /// Takes in whether there was room for the report that came at `now`. Says whether there has
    /// been none for [`UNREAD_LIMIT`].
    pub fn report(&mut self, taken: bool, now: Instant) -> bool {
        if taken {
            self.0 = None;
            return false;
        }
        now.duration_since(*self.0.get_or_insert(now)) >= UNREAD_LIMIT
    }
}

#[cfg(test)]
mod tests {
    use embassy_time::{Duration, Instant};

    use super::{UNREAD_LIMIT, Unread};

    /// Sends a report every 5 ms for `time`, and returns after how long the link is given up.
    fn given_up_after(time: Duration, taken: impl Fn(u64) -> bool) -> Option<Duration> {
        let start = Instant::from_secs(3);
        let mut unread = Unread::default();
        (0..time.as_millis() / 5)
            .map(|index| (index, start + Duration::from_millis(5 * index)))
            .find(|&(index, now)| unread.report(taken(index), now))
            .map(|(_, now)| now - start)
    }

    #[test]
    fn a_computer_that_takes_nothing_has_gone() {
        let hour = Duration::from_secs(60 * 60);
        assert_eq!(given_up_after(hour, |_| false), Some(UNREAD_LIMIT));
    }

    #[test]
    fn a_computer_that_is_too_slow_or_away_for_a_moment_keeps_the_link() {
        let hour = Duration::from_secs(60 * 60);
        assert_eq!(given_up_after(hour, |_| true), None);
        assert_eq!(given_up_after(hour, |index| index % 100 == 0), None);
        // Away for 9 of every 10 seconds.
        assert_eq!(given_up_after(hour, |index| index % 2000 >= 1800), None);
    }
}
