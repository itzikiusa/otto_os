//! A small in-process rate limiter for the public pairing routes, keyed by
//! the client address. The codes are 256-bit (unguessable), so this is about
//! abuse and noise, not brute force: a peer that keeps presenting bad codes is
//! locked out for a while, and every peer's poll rate is bounded.

use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// Bad claims tolerated per window before the peer is locked out.
pub const CLAIM_FAILURES: u32 = 5;
/// Requests (claims + polls) per window per peer.
pub const REQUESTS_PER_WINDOW: u32 = 300;
/// Window / lockout length.
pub const WINDOW: Duration = Duration::from_secs(10 * 60);
/// Tracked peers before the stalest are dropped.
const MAX_KEYS: usize = 4096;

#[derive(Default)]
struct Slot {
    start: Option<Instant>,
    requests: u32,
    failures: u32,
}

/// Per-peer counters.
#[derive(Default)]
pub struct Throttle {
    slots: Mutex<HashMap<IpAddr, Slot>>,
}

impl Throttle {
    /// The process-wide throttle for the pairing routes.
    pub fn global() -> &'static Throttle {
        static T: std::sync::OnceLock<Throttle> = std::sync::OnceLock::new();
        T.get_or_init(Throttle::default)
    }

    /// Count one request; `false` = refuse it (429).
    pub fn allow(&self, ip: IpAddr) -> bool {
        self.check(ip).is_ok()
    }

    /// Count one request, returning the remaining window wait seconds on 429.
    pub fn check(&self, ip: IpAddr) -> Result<(), u64> {
        let mut slots = self.slots.lock().unwrap_or_else(|p| p.into_inner());
        if slots.len() >= MAX_KEYS && !slots.contains_key(&ip) {
            slots.retain(|_, s| s.start.is_some_and(|t| t.elapsed() < WINDOW));
            if slots.len() >= MAX_KEYS {
                return Err(WINDOW.as_secs());
            }
        }
        let s = slots.entry(ip).or_default();
        if s.start.is_none_or(|t| t.elapsed() >= WINDOW) {
            *s = Slot {
                start: Some(Instant::now()),
                ..Slot::default()
            };
        }
        if s.failures >= CLAIM_FAILURES || s.requests >= REQUESTS_PER_WINDOW {
            let remaining = s
                .start
                .map(|t| WINDOW.saturating_sub(t.elapsed()).as_secs())
                .unwrap_or(WINDOW.as_secs())
                .max(1);
            return Err(remaining);
        }
        s.requests += 1;
        Ok(())
    }

    /// Record a bad code from `ip`.
    pub fn fail(&self, ip: IpAddr) {
        let mut slots = self.slots.lock().unwrap_or_else(|p| p.into_inner());
        if slots.len() >= MAX_KEYS && !slots.contains_key(&ip) {
            slots.retain(|_, s| s.start.is_some_and(|t| t.elapsed() < WINDOW));
            if slots.len() >= MAX_KEYS {
                return;
            }
        }
        let s = slots.entry(ip).or_default();
        if s.start.is_none_or(|t| t.elapsed() >= WINDOW) {
            *s = Slot {
                start: Some(Instant::now()),
                ..Slot::default()
            };
        }
        s.failures = s.failures.saturating_add(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failures_lock_a_peer_out_but_not_others() {
        let t = Throttle::default();
        let a: IpAddr = "100.1.1.1".parse().unwrap();
        let b: IpAddr = "100.1.1.2".parse().unwrap();
        for _ in 0..CLAIM_FAILURES {
            assert!(t.allow(a));
            t.fail(a);
        }
        assert!(!t.allow(a));
        let wait = t.check(a).unwrap_err();
        assert!((1..=WINDOW.as_secs()).contains(&wait));
        assert!(t.allow(b));
    }

    #[test]
    fn request_rate_is_bounded() {
        let t = Throttle::default();
        let a: IpAddr = "100.1.1.1".parse().unwrap();
        for _ in 0..REQUESTS_PER_WINDOW {
            assert!(t.allow(a));
        }
        assert!(!t.allow(a));
    }

    #[test]
    fn fail_before_check_persists_and_respects_max_keys() {
        let t = Throttle::default();
        let ip: IpAddr = "100.1.2.3".parse().unwrap();
        // Recording failures before any `check()` must not be erased when `check()` runs.
        for _ in 0..CLAIM_FAILURES {
            t.fail(ip);
        }
        assert!(
            !t.allow(ip),
            "failures recorded prior to check() must enforce lockout"
        );
        // Saturating MAX_KEYS via fail() must not grow the map past MAX_KEYS.
        let t2 = Throttle::default();
        for i in 0..(MAX_KEYS + 32) {
            let a = IpAddr::V4(std::net::Ipv4Addr::from(0x0A00_0000u32 + i as u32));
            t2.fail(a);
        }
        assert!(
            t2.slots.lock().unwrap().len() <= MAX_KEYS,
            "fail() must respect MAX_KEYS cap"
        );
    }
}
