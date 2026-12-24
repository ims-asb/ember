// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

//! A small in-memory rate limiter (token buckets), so one client can't flood
//! sign-in, sync or submissions. One server, one SQLite file: no need for
//! anything shared.

use std::collections::HashMap;
use std::sync::Mutex;

#[derive(Clone, Copy, Debug)]
pub struct Rate {
    /// Requests allowed in a burst.
    pub burst: f64,
    /// Requests regained per second.
    pub per_sec: f64,
}

impl Rate {
    pub const fn per_minute(n: u32) -> Rate {
        Rate {
            burst: n as f64,
            per_sec: n as f64 / 60.0,
        }
    }
}

#[derive(Default)]
pub struct Limiter {
    buckets: Mutex<HashMap<String, (f64, f64)>>,
}

/// Forget idle buckets once there are this many.
const MAX_BUCKETS: usize = 100_000;

impl Limiter {
    /// True if `key` may make one more request at time `now` (seconds).
    pub fn allow(&self, key: &str, rate: Rate, now: f64) -> bool {
        self.take(key, 1.0, rate, now)
    }

    /// Like `allow`, for something that costs more than one (such as bytes).
    pub fn take(&self, key: &str, cost: f64, rate: Rate, now: f64) -> bool {
        let mut b = crate::db::lock(&self.buckets);
        if b.len() >= MAX_BUCKETS {
            // A full bucket after an hour idle is the same as no bucket.
            b.retain(|_, (_, last)| now - *last < 3_600.0);
        }
        let (tokens, last) = b.entry(key.to_string()).or_insert((rate.burst, now));
        *tokens = (*tokens + (now - *last).max(0.0) * rate.per_sec).min(rate.burst);
        *last = now;
        if *tokens >= cost {
            *tokens -= cost;
            true
        } else {
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_costly_request_uses_up_more() {
        let l = Limiter::default();
        let r = Rate {
            burst: 100.0,
            per_sec: 1.0,
        };
        assert!(l.take("a", 80.0, r, 0.0));
        assert!(!l.take("a", 30.0, r, 0.0));
        assert!(l.take("a", 20.0, r, 0.0), "a refusal costs nothing");
        assert!(l.take("a", 30.0, r, 30.0));
    }

    #[test]
    fn bursts_then_refills() {
        let l = Limiter::default();
        let r = Rate::per_minute(3);
        assert!(l.allow("a", r, 0.0));
        assert!(l.allow("a", r, 0.0));
        assert!(l.allow("a", r, 0.0));
        assert!(!l.allow("a", r, 0.0), "burst used up");
        assert!(l.allow("b", r, 0.0), "other keys unaffected");
        assert!(!l.allow("a", r, 10.0));
        assert!(l.allow("a", r, 20.0), "one back after 20 s");
    }
}
