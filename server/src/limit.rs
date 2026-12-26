//! Sliding-window limits on how often something may be attempted, kept in
//! memory: a restart forgets them.

use std::{
    collections::{HashMap, VecDeque},
    sync::{Mutex, MutexGuard},
    time::{Duration, Instant},
};

/// How many keys are tracked at once, so that made-up keys cannot use up memory.
const CAPACITY: usize = 10_000;

/// At most `max` attempts per key within any `window`.
pub struct RateLimiter {
    max: usize,
    window: Duration,
    capacity: usize,
    /// The times of the counted attempts, oldest first. Never empty.
    keys: Mutex<HashMap<String, VecDeque<Instant>>>,
}

impl RateLimiter {
    pub fn new(max: usize, window: Duration) -> RateLimiter {
        RateLimiter::with_capacity(max, window, CAPACITY)
    }

    fn with_capacity(max: usize, window: Duration, capacity: usize) -> RateLimiter {
        RateLimiter {
            max,
            window,
            capacity,
            keys: Mutex::default(),
        }
    }

    /// Counts an attempt on `key` and allows it, unless the key is at its
    /// maximum; a refused attempt is not counted. Counting before the outcome
    /// is known keeps simultaneous attempts within the limit too: call
    /// [`forget`](Self::forget) for one that should not have counted.
    pub fn attempt(&self, key: &str) -> bool {
        self.attempt_at(key, Instant::now())
    }

    /// Whether an attempt on `key` would be refused now.
    pub fn is_full(&self, key: &str) -> bool {
        let now = Instant::now();
        self.lock().get(key).is_some_and(|times| {
            let live = times
                .iter()
                .filter(|at| now.saturating_duration_since(**at) < self.window);
            live.count() >= self.max
        })
    }

    /// Takes back the latest attempt on `key`.
    pub fn forget(&self, key: &str) {
        let mut keys = self.lock();
        if let Some(times) = keys.get_mut(key) {
            times.pop_back();
            if times.is_empty() {
                keys.remove(key);
            }
        }
    }

    fn attempt_at(&self, key: &str, now: Instant) -> bool {
        let live = |at: &Instant| now.saturating_duration_since(*at) < self.window;
        let mut keys = self.lock();
        if let Some(times) = keys.get_mut(key) {
            while times.front().is_some_and(|at| !live(at)) {
                times.pop_front();
            }
            if times.len() >= self.max {
                return false;
            }
            times.push_back(now);
            return true;
        }
        if keys.len() >= self.capacity {
            keys.retain(|_, times| times.back().is_some_and(&live));
        }
        if keys.len() >= self.capacity {
            // The key with the least to lose goes, so that a flood of new keys
            // does not wipe out one that has reached its limit.
            let least = keys
                .iter()
                .min_by_key(|(_, times)| (times.len(), times.back().copied()))
                .map(|(key, _)| key.clone());
            if let Some(least) = least {
                keys.remove(&least);
            }
        }
        keys.insert(key.to_owned(), VecDeque::from([now]));
        true
    }

    fn lock(&self) -> MutexGuard<'_, HashMap<String, VecDeque<Instant>>> {
        // Nothing panics while holding it, and the counts stay usable if it did.
        self.keys
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.lock().len()
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::*;

    const MINUTE: Duration = Duration::from_secs(60);

    #[test]
    fn refuses_past_the_maximum_until_the_window_has_moved_on() {
        let limit = RateLimiter::new(2, MINUTE);
        let start = Instant::now();
        assert!(limit.attempt_at("a", start));
        assert!(limit.attempt_at("a", start + MINUTE / 2));
        assert!(!limit.attempt_at("a", start + MINUTE / 2));
        assert!(limit.attempt_at("b", start));
        // The first has aged out, and the refused one never counted.
        assert!(limit.attempt_at("a", start + MINUTE));
        assert!(!limit.attempt_at("a", start + MINUTE));
    }

    #[test]
    fn a_key_is_full_at_its_maximum() {
        let limit = RateLimiter::new(2, MINUTE);
        assert!(!limit.is_full("a"));
        assert!(limit.attempt("a"));
        assert!(!limit.is_full("a"));
        assert!(limit.attempt("a"));
        assert!(limit.is_full("a"));
        // Attempts older than the window no longer fill it.
        let limit = RateLimiter::new(1, Duration::ZERO);
        assert!(limit.attempt("a"));
        assert!(!limit.is_full("a"));
    }

    #[test]
    fn a_forgotten_attempt_does_not_count() {
        let limit = RateLimiter::new(1, MINUTE);
        assert!(limit.attempt("a"));
        limit.forget("a");
        limit.forget("never seen");
        assert!(limit.attempt("a"));
        assert!(!limit.attempt("a"));
    }

    #[test]
    fn memory_is_bounded_and_a_reached_limit_outlasts_a_flood_of_keys() {
        let limit = RateLimiter::with_capacity(2, MINUTE, 10);
        let now = Instant::now();
        assert!(limit.attempt_at("victim", now));
        assert!(limit.attempt_at("victim", now));
        for n in 0..100 {
            assert!(limit.attempt_at(&n.to_string(), now));
        }
        assert_eq!(limit.len(), 10);
        assert!(!limit.attempt_at("victim", now));
    }
}
