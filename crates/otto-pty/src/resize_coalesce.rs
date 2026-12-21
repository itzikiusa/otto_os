//! Rapid terminal resize coalescer that guarantees the final settled
//! dimensions are always applied (OT-05.26).

use crate::{RESIZE_MAX_COLS, RESIZE_MAX_ROWS, RESIZE_MIN_COLS, RESIZE_MIN_ROWS};

/// Coalesces rapid bursts of resize requests within `window_ms` while
/// guaranteeing that the final valid `(cols, rows)` is always emitted and
/// identical consecutive dimensions never emit redundant `SIGWINCH` calls.
#[derive(Debug, Clone)]
pub struct ResizeCoalescer {
    window_ms: u64,
    last_applied: Option<(u16, u16)>,
    last_applied_at_ms: Option<u64>,
    pending: Option<(u16, u16)>,
    coalesced_count: u64,
    applied_count: u64,
}

impl ResizeCoalescer {
    pub fn new(window_ms: u64) -> Self {
        Self {
            window_ms: window_ms.max(1),
            last_applied: None,
            last_applied_at_ms: None,
            pending: None,
            coalesced_count: 0,
            applied_count: 0,
        }
    }

    /// True if `(cols, rows)` is within live PTY resize bounds.
    pub fn is_valid(cols: u16, rows: u16) -> bool {
        (RESIZE_MIN_COLS..=RESIZE_MAX_COLS).contains(&cols)
            && (RESIZE_MIN_ROWS..=RESIZE_MAX_ROWS).contains(&rows)
    }

    /// Submit a resize event at `now_ms`.
    ///
    /// Returns `Some((cols, rows))` when the resize should be applied
    /// immediately (outside the coalescing window), or `None` when it is
    /// coalesced into `pending` for trailing flush.
    pub fn submit(&mut self, cols: u16, rows: u16, now_ms: u64) -> Option<(u16, u16)> {
        if !Self::is_valid(cols, rows) {
            return None;
        }
        let target = (cols, rows);
        if self.pending.is_none() && self.last_applied == Some(target) {
            return None;
        }
        let within_window = self
            .last_applied_at_ms
            .is_some_and(|prev| now_ms.saturating_sub(prev) < self.window_ms);
        if !within_window && self.pending.is_none() {
            self.last_applied = Some(target);
            self.last_applied_at_ms = Some(now_ms);
            self.applied_count = self.applied_count.saturating_add(1);
            return Some(target);
        }
        if self.pending.replace(target).is_some() {
            self.coalesced_count = self.coalesced_count.saturating_add(1);
        }
        None
    }

    /// Flush the pending final dimensions once `window_ms` has elapsed since
    /// the last applied resize.
    pub fn poll(&mut self, now_ms: u64) -> Option<(u16, u16)> {
        let target = self.pending?;
        let elapsed = self
            .last_applied_at_ms
            .map_or(self.window_ms, |prev| now_ms.saturating_sub(prev));
        if elapsed < self.window_ms {
            return None;
        }
        self.pending = None;
        if self.last_applied == Some(target) {
            return None;
        }
        self.last_applied = Some(target);
        self.last_applied_at_ms = Some(now_ms);
        self.applied_count = self.applied_count.saturating_add(1);
        Some(target)
    }

    /// Force-apply any pending final dimensions immediately (e.g., on drag end,
    /// reconnect attach, or layout settle).
    pub fn flush_final(&mut self, now_ms: u64) -> Option<(u16, u16)> {
        let target = self.pending.take()?;
        if self.last_applied == Some(target) {
            return None;
        }
        self.last_applied = Some(target);
        self.last_applied_at_ms = Some(now_ms);
        self.applied_count = self.applied_count.saturating_add(1);
        Some(target)
    }

    /// Record an explicit out-of-band resize (e.g. `claim` with dimensions) and
    /// drop any older coalesced pending dimensions so a stale timer cannot
    /// overwrite the explicit target (OT-05.26).
    pub fn record_applied(&mut self, cols: u16, rows: u16, now_ms: u64) {
        self.pending = None;
        if Self::is_valid(cols, rows) {
            self.last_applied = Some((cols, rows));
            self.last_applied_at_ms = Some(now_ms);
        }
    }

    pub fn last_applied(&self) -> Option<(u16, u16)> {
        self.last_applied
    }

    pub fn pending(&self) -> Option<(u16, u16)> {
        self.pending
    }

    pub fn coalesced_count(&self) -> u64 {
        self.coalesced_count
    }

    pub fn applied_count(&self) -> u64 {
        self.applied_count
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coalesces_rapid_burst_and_always_applies_final_dimensions() {
        let mut c = ResizeCoalescer::new(60);
        // Leading resize applies immediately.
        assert_eq!(c.submit(80, 24, 100), Some((80, 24)));
        // Rapid burst within 60ms coalesces into pending.
        for i in 1..=15u16 {
            assert_eq!(c.submit(80 + i, 24 + (i % 5), 100 + u64::from(i) * 3), None);
        }
        assert_eq!(c.pending(), Some((95, 24)));
        assert_eq!(c.coalesced_count(), 14);
        // Too early to poll.
        assert_eq!(c.poll(150), None);
        // Once window elapses, final dimensions apply.
        assert_eq!(c.poll(160), Some((95, 24)));
        assert_eq!(c.last_applied(), Some((95, 24)));
        assert_eq!(c.applied_count(), 2);
        // Duplicate of final dimensions is suppressed.
        assert_eq!(c.submit(95, 24, 300), None);
    }

    #[test]
    fn rejects_collapsed_and_oversized_dimensions_without_clobbering_pending() {
        let mut c = ResizeCoalescer::new(60);
        assert_eq!(c.submit(100, 30, 0), Some((100, 30)));
        assert_eq!(c.submit(110, 32, 10), None);
        // Invalid collapsed 0x0 or 1x1 must not replace pending 110x32.
        assert_eq!(c.submit(0, 0, 20), None);
        assert_eq!(c.submit(1, 24, 25), None);
        assert_eq!(c.submit(999, 24, 30), None);
        assert_eq!(c.flush_final(35), Some((110, 32)));
    }
}
