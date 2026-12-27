//! How much to send and when: the data rate, gaps between packets, and what the
//! viewer can tell about the line from the times on the packets.

use std::collections::VecDeque;

use crate::wire::{PIECE, UNDER};

pub(crate) const MS: u64 = 1_000_000;
pub(crate) const SECOND: u64 = 1000 * MS;

pub(crate) const START: f64 = 12e6;
const LEAST: f64 = 1.5e6;
const MOST: f64 = 50e6;
/// Pictures leave faster than the average rate, or they would arrive late.
const FAST: f64 = 40e6;
const SLOW: f64 = 8e6;

/// The encoder's bitrate, from what the viewer reports ten times a second.
pub(crate) struct Rate {
    bits: f64,
    /// At least this fast between packets; lower on a line that showed its limit.
    fast: f64,
    cut_at: Option<u64>,
    up_at: u64,
    sent: u64,
    sent_at_up: u64,
}

impl Rate {
    pub fn new(now: u64) -> Self {
        Self {
            bits: START,
            fast: FAST,
            cut_at: None,
            up_at: now,
            sent: 0,
            sent_at_up: 0,
        }
    }

    pub fn bits(&self) -> u32 {
        self.bits as u32
    }

    pub fn count(&mut self, bytes: usize) {
        self.sent += bytes as u64;
    }

    /// Bits per second between the packets of one picture.
    pub fn pace(&self) -> f64 {
        (self.bits * 3.0).max(self.fast)
    }

    /// Packets sent at once: about 2.5 ms of the line, so gaps stay short and a
    /// slow line is not flooded.
    pub fn burst(&self) -> usize {
        let packet = ((PIECE + UNDER) * 8) as f64;
        ((self.pace() * 0.0025 / packet) as usize).clamp(2, 10)
    }

    /// The new bitrate, when it changed.
    pub fn report(&mut self, now: u64, loss: f64, queue_ms: f64) -> Option<u32> {
        let before = self.bits();
        let since_cut = self.cut_at.map(|at| now.saturating_sub(at));
        if (loss > 0.05 || queue_ms > 40.0) && since_cut.is_none_or(|t| t > 400 * MS) {
            let part = if queue_ms > 100.0 { 0.6 } else { 0.8 };
            self.bits = (self.bits * part).max(LEAST);
            self.fast = (self.fast * 0.7).max(self.bits * 2.0).clamp(SLOW, FAST);
            self.cut_at = Some(now);
            self.restart_up(now);
        } else if now.saturating_sub(self.up_at) > 500 * MS
            && since_cut.is_none_or(|t| t > 1500 * MS)
        {
            let seconds = now.saturating_sub(self.up_at) as f64 / SECOND as f64;
            let used = (self.sent - self.sent_at_up) as f64 * 8.0 / seconds;
            // A still screen says nothing about the line.
            if used > self.bits * 0.5 {
                self.bits = (self.bits * 1.1).min(MOST);
                self.fast = (self.fast * 1.1).min(FAST);
            }
            self.restart_up(now);
        }
        (self.bits() != before).then_some(self.bits())
    }

    fn restart_up(&mut self, now: u64) {
        self.up_at = now;
        self.sent_at_up = self.sent;
    }
}

/// When the next packets may leave.
#[derive(Default)]
pub(crate) struct Pacer {
    pub next: u64,
}

impl Pacer {
    pub fn ready(&self, now: u64) -> bool {
        self.next <= now
    }

    /// A caller that woke up late catches up, by 2 ms at most.
    pub fn sent(&mut self, now: u64, bytes: usize, bits_per_second: f64) {
        let gap = bytes as f64 * 8.0 / bits_per_second * SECOND as f64;
        self.next = self.next.max(now.saturating_sub(2 * MS)) + gap as u64;
    }

    pub fn hold(&mut self, until: u64) {
        self.next = self.next.max(until);
    }
}

/// How long packets wait in the line: their travel time over the shortest seen.
/// The two clocks differ by an unknown amount, which cancels out.
#[derive(Default)]
pub(crate) struct Queue {
    samples: Vec<i64>,
    /// The shortest of each report, for 15 s.
    lows: VecDeque<(u64, i64)>,
    high_since: Option<u64>,
}

impl Queue {
    pub fn sample(&mut self, travel: i64) {
        self.samples.push(travel);
    }

    /// Milliseconds since the last call.
    pub fn take(&mut self, now: u64) -> f64 {
        if self.samples.is_empty() {
            return 0.0;
        }
        self.samples.sort_unstable();
        let (low, middle) = (self.samples[0], self.samples[self.samples.len() / 2]);
        self.samples.clear();
        while self
            .lows
            .front()
            .is_some_and(|(at, _)| now.saturating_sub(*at) > 15 * SECOND)
        {
            self.lows.pop_front();
        }
        self.lows.push_back((now, low));
        let mut base = self.lows.iter().map(|(_, low)| *low).min().unwrap_or(low);
        // Even the fastest packets stay slow although the rate was cut: the path
        // is another one now, such as a relay, and this is its normal.
        if low.saturating_sub(base) > 40 * MS as i64 {
            let since = *self.high_since.get_or_insert(now);
            if now.saturating_sub(since) > 1500 * MS {
                self.lows.clear();
                self.lows.push_back((now, low));
                self.high_since = None;
                base = low;
            }
        } else {
            self.high_since = None;
        }
        middle.saturating_sub(base).max(0) as f64 / MS as f64
    }
}

/// Round trips, and how far the other Mac's clock is ahead of this one.
#[derive(Default)]
pub(crate) struct Clock {
    /// When, round trip, offset; the last 10 s.
    pings: VecDeque<(u64, u64, i64)>,
    /// The typical one of the last 2 s.
    trip: Option<u64>,
}

impl Clock {
    /// Sent at `t0` here, received at `h1` and answered at `h2` there.
    pub fn add(&mut self, now: u64, t0: u64, h1: u64, h2: u64) {
        if now < t0 || h2 < h1 {
            return;
        }
        let trip = (now - t0).saturating_sub(h2 - h1);
        let there = h1.wrapping_sub(t0) as i64;
        let back = h2.wrapping_sub(now) as i64;
        let offset = there.wrapping_add(back.wrapping_sub(there) / 2);
        self.pings.push_back((now, trip, offset));
        while self
            .pings
            .front()
            .is_some_and(|(at, ..)| now.saturating_sub(*at) > 10 * SECOND)
        {
            self.pings.pop_front();
        }
        let mut last: Vec<u64> = self
            .pings
            .iter()
            .rev()
            .take(20)
            .map(|(_, t, _)| *t)
            .collect();
        last.sort_unstable();
        self.trip = last.get(last.len() / 2).copied();
    }

    /// The quickest answer waited least on the way, so its offset is the best.
    pub fn offset(&self) -> Option<i64> {
        self.pings
            .iter()
            .min_by_key(|(_, trip, _)| *trip)
            .map(|(.., offset)| *offset)
    }

    /// 50 ms until one is known.
    pub fn trip(&self) -> u64 {
        self.trip.unwrap_or(50 * MS)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_rate_rises_only_while_it_is_used() {
        let mut rate = Rate::new(0);
        assert_eq!(rate.report(600 * MS, 0.0, 0.0), None);
        rate.count(1_000_000);
        assert_eq!(rate.report(1200 * MS, 0.0, 0.0), Some(13_200_000));
        // Not again before half a second has passed.
        rate.count(1_000_000);
        assert_eq!(rate.report(1300 * MS, 0.0, 0.0), None);
        for i in 1..100 {
            rate.count(10_000_000);
            rate.report(1300 * MS + i * 600 * MS, 0.0, 0.0);
        }
        assert_eq!(rate.bits(), MOST as u32);
    }

    #[test]
    fn a_full_line_cuts_the_rate_once_per_400_ms_and_never_to_nothing() {
        let mut rate = Rate::new(0);
        assert_eq!(rate.report(100 * MS, 0.06, 0.0), Some(9_600_000));
        assert_eq!(rate.report(200 * MS, 0.06, 50.0), None);
        assert_eq!(rate.report(600 * MS, 0.0, 120.0), Some(5_760_000));
        for i in 1..50 {
            rate.report(600 * MS + i * 500 * MS, 1.0, 500.0);
        }
        assert_eq!(rate.bits(), LEAST as u32);
        assert!(rate.pace() >= SLOW && rate.burst() >= 2);
    }

    #[test]
    fn a_late_caller_catches_up_a_little_not_everything() {
        let mut pacer = Pacer::default();
        // 10,000 bytes at 40 Mbit/s take 2 ms.
        pacer.sent(100 * MS, 10_000, 40e6);
        assert_eq!(pacer.next, 100 * MS);
        pacer.sent(100 * MS, 10_000, 40e6);
        assert!(!pacer.ready(101 * MS));
        assert!(pacer.ready(102 * MS));
    }

    #[test]
    fn a_growing_queue_is_seen_whatever_the_clocks_say() {
        for apart in [0i64, 7_200_000 * MS as i64, -7_200_000 * MS as i64] {
            let mut queue = Queue::default();
            let ms = MS as i64;
            for wait in [10, 11, 12] {
                queue.sample(apart + wait * ms);
            }
            assert_eq!(queue.take(100 * MS), 1.0);
            for wait in [70, 75, 80] {
                queue.sample(apart + wait * ms);
            }
            assert_eq!(queue.take(200 * MS), 65.0);
            assert_eq!(queue.take(300 * MS), 0.0);
        }
    }

    #[test]
    fn a_longer_path_becomes_normal_after_a_while() {
        let mut queue = Queue::default();
        queue.sample(0);
        queue.take(0);
        let mut last = 0.0;
        for i in 1..=20 {
            queue.sample(80 * MS as i64);
            last = queue.take(i * 100 * MS);
            if i == 10 {
                assert_eq!(last, 80.0);
            }
        }
        assert_eq!(last, 0.0);
    }

    #[test]
    fn the_quickest_ping_gives_the_offset() {
        let mut clock = Clock::default();
        assert_eq!((clock.offset(), clock.trip()), (None, 50 * MS));
        let far = 7_200_000 * MS;
        // 5 ms each way.
        clock.add(10 * MS, 0, far + 5 * MS, far + 5 * MS);
        // 5 ms there, 95 ms back: misleading, and not used.
        clock.add(200 * MS, 100 * MS, far + 105 * MS, far + 105 * MS);
        assert_eq!(clock.offset(), Some(far as i64));
        // The host's own waiting is not part of the trip.
        clock.add(330 * MS, 300 * MS, far + 305 * MS, far + 325 * MS);
        assert_eq!(clock.trip(), 10 * MS);
        clock.add(300 * MS, 310 * MS, 0, 0);
        assert_eq!(clock.pings.len(), 3);
    }
}
