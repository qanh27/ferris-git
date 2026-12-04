//! When to fetch in the background. Time comes in from outside, so tests
//! drive it with a fake clock.

use std::time::{Duration, Instant};

/// The default interval.
pub const AUTO_FETCH_EVERY: Duration = Duration::from_secs(10 * 60);

#[derive(Debug, Clone)]
pub struct AutoFetch {
    /// `None`: off.
    every: Option<Duration>,
    /// When the last fetch started (or when counting began).
    last: Instant,
}

impl AutoFetch {
    pub fn new(every: Option<Duration>, now: Instant) -> Self {
        Self { every, last: now }
    }

    pub fn set_every(&mut self, every: Option<Duration>) {
        self.every = every;
    }

    /// A fetch is due: the interval has passed and nothing else is running.
    /// While busy it waits, and fetches on the first idle tick after.
    pub fn due(&mut self, now: Instant, busy: bool) -> bool {
        let Some(every) = self.every else {
            return false;
        };
        if busy || now.saturating_duration_since(self.last) < every {
            return false;
        }
        self.last = now;
        true
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::AutoFetch;

    const MIN: Duration = Duration::from_secs(60);

    #[test]
    fn fetches_each_interval_waits_while_busy_and_can_be_off() {
        let t0 = Instant::now();
        let mut a = AutoFetch::new(Some(10 * MIN), t0);
        assert!(!a.due(t0, false));
        assert!(!a.due(t0 + 9 * MIN, false));
        assert!(!a.due(t0 + 10 * MIN, true), "a user op is running");
        assert!(a.due(t0 + 11 * MIN, false), "first idle tick after");
        assert!(!a.due(t0 + 12 * MIN, false), "counts from that fetch");
        assert!(a.due(t0 + 21 * MIN, false));
        a.set_every(None);
        assert!(!a.due(t0 + 60 * MIN, false), "off");
    }
}
