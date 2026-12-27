// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

//! Turning a stretch of credited time into Hackatime heartbeats, so that
//! Hackatime counts at most that stretch.
//!
//! Hackatime counts a heartbeat as the time since the one before it, at most
//! two minutes. The first heartbeat after a break is worth the full two
//! minutes, so a heartbeat right at the start of a stretch would count two
//! minutes nobody worked. That is why the first one goes two minutes in.
//!
//! Adding a heartbeat to others can raise Hackatime's count by no more than
//! its distance to our own one before it. So what is added is at most the
//! stretch, whatever else the person's editors sent meanwhile.

/// How long Hackatime counts after a break, in seconds.
pub const HACKATIME_TIMEOUT: i64 = 120;

/// The shortest stretch that can be sent without Hackatime counting more.
pub const MIN_PUSHED: i64 = HACKATIME_TIMEOUT;

/// Ember's hours are in their own Hackatime projects, named this and then the
/// Ember project. Everything that reads Hackatime skips them, so Ember never
/// counts its own time as Hackatime's.
pub const PUSHED_PREFIX: &str = "ember - ";

/// Whether a Hackatime project holds time Ember sent there.
pub fn is_pushed(project: &str) -> bool {
    project.starts_with(PUSHED_PREFIX)
}

/// The heartbeat times for `start..end`. Empty when it is too short to send.
pub fn beats(start: i64, end: i64) -> Vec<i64> {
    if end.saturating_sub(start) < MIN_PUSHED {
        return Vec::new();
    }
    let mut out: Vec<i64> = (1..)
        .map(|n| start + n * HACKATIME_TIMEOUT)
        .take_while(|t| *t < end)
        .collect();
    out.push(end);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `Heartbeatable.duration_seconds`: the gap to the heartbeat before,
    /// at most two minutes, and nothing for the very first.
    fn counted(times: &[i64]) -> i64 {
        let mut t = times.to_vec();
        t.sort_unstable();
        t.windows(2).map(|w| (w[1] - w[0]).min(120)).sum()
    }

    #[test]
    fn a_stretch_after_a_break_counts_exactly_itself() {
        for len in [120, 121, 239, 240, 241, 3_600, 5_000] {
            let mut times = vec![0];
            times.extend(beats(10_000, 10_000 + len));
            assert_eq!(counted(&times), len, "{len}");
        }
    }

    #[test]
    fn stretches_that_touch_count_once() {
        let mut times = vec![0];
        times.extend(beats(1_000, 1_500));
        times.extend(beats(1_500, 1_900));
        assert_eq!(counted(&times), 900);
    }

    #[test]
    fn too_short_sends_nothing() {
        assert!(beats(0, 119).is_empty());
        assert!(beats(5, 5).is_empty());
        assert!(beats(9, 2).is_empty());
    }

    /// With any heartbeats already there, in any order and overlapping ours,
    /// Hackatime's count goes up by no more than what was sent.
    #[test]
    fn never_adds_more_than_was_sent() {
        let mut seed = 7u64;
        let mut rand = |n: i64| {
            seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
            ((seed >> 33) as i64) % n
        };
        for _ in 0..3_000 {
            let mut times: Vec<i64> = (0..rand(40)).map(|_| rand(9_000)).collect();
            let before = counted(&times);
            let (mut at, mut sent) = (rand(600), 0);
            while at < 9_000 {
                let len = rand(1_500);
                let new = beats(at, at + len);
                sent += if new.is_empty() { 0 } else { len };
                times.extend(new);
                at += len + rand(400);
            }
            assert!(counted(&times) - before <= sent, "{times:?}");
        }
    }
}
