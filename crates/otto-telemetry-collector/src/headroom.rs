//! Disk headroom guard (OT-38.03): reserves minimum free space for `otto.db`
//! WAL, drafts, and critical local state before large disposable telemetry
//! writes (collector binary downloads, batch flushes, native profile dumps).

use std::path::{Path, PathBuf};

use anyhow::{bail, Result};
use serde::{Deserialize, Serialize};

/// Minimum free space reserved on the data volume for `otto.db` WAL, active
/// drafts, and critical state (512 MiB).
pub const DEFAULT_CRITICAL_RESERVE_BYTES: u64 = 512 * 1024 * 1024;
/// Estimated disk footprint for downloading and unpacking `otelcol-contrib`.
pub const COLLECTOR_INSTALL_WRITE_BYTES: u64 = 450 * 1024 * 1024;
/// Estimated disk headroom required for a telemetry flush batch + logs.
pub const FLUSH_WRITE_BYTES: u64 = 16 * 1024 * 1024;
/// Estimated disk headroom required for a macOS native sampler capture.
pub const PROFILE_WRITE_BYTES: u64 = 8 * 1024 * 1024;

/// Structured report of remaining disk headroom relative to the critical
/// reserve and an incoming background write.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiskHeadroomReport {
    pub available_bytes: u64,
    pub reserved_bytes: u64,
    pub required_write_bytes: u64,
    pub headroom_after_write_bytes: u64,
    pub sufficient: bool,
}

/// Pre-write free-space check that pauses disposable background writes before
/// they can exhaust the volume needed by `otto.db` WAL and user drafts.
#[derive(Debug, Clone)]
pub struct DiskHeadroomGuard {
    path: PathBuf,
    reserve_bytes: u64,
    override_available: Option<u64>,
}

impl DiskHeadroomGuard {
    pub fn new(path: impl Into<PathBuf>, reserve_bytes: u64) -> Self {
        Self {
            path: path.into(),
            reserve_bytes,
            override_available: None,
        }
    }

    pub fn for_critical_state(path: impl Into<PathBuf>) -> Self {
        Self::new(path, DEFAULT_CRITICAL_RESERVE_BYTES)
    }

    pub fn with_available_override(
        path: impl Into<PathBuf>,
        reserve_bytes: u64,
        available_bytes: u64,
    ) -> Self {
        Self {
            path: path.into(),
            reserve_bytes,
            override_available: Some(available_bytes),
        }
    }

    pub fn reserve_bytes(&self) -> u64 {
        self.reserve_bytes
    }

    /// Evaluate a known `available_bytes` reading against `reserve_bytes` +
    /// `estimated_write_bytes`.
    pub fn evaluate(&self, available_bytes: u64, estimated_write_bytes: u64) -> DiskHeadroomReport {
        let required_total = self.reserve_bytes.saturating_add(estimated_write_bytes);
        let sufficient = available_bytes >= required_total;
        let headroom_after_write_bytes = available_bytes.saturating_sub(estimated_write_bytes);
        DiskHeadroomReport {
            available_bytes,
            reserved_bytes: self.reserve_bytes,
            required_write_bytes: estimated_write_bytes,
            headroom_after_write_bytes,
            sufficient,
        }
    }

    /// Measure available bytes on the volume holding `self.path`.
    pub fn available_bytes(&self) -> Option<u64> {
        if let Some(v) = self.override_available {
            return Some(v);
        }
        available_bytes_for_path(&self.path)
    }

    /// Check headroom synchronously; returns `Ok(Some(report))` when sufficient,
    /// `Ok(None)` if the volume could not be queried, or `Err` naming remaining
    /// headroom and reserved capacity when the write would breach the reserve.
    pub fn check(&self, estimated_write_bytes: u64) -> Result<Option<DiskHeadroomReport>> {
        let Some(available) = self.available_bytes() else {
            return Ok(None);
        };
        self.check_with_available(available, estimated_write_bytes)
            .map(Some)
    }

    /// Deterministic check against an explicit `available_bytes` reading.
    pub fn check_with_available(
        &self,
        available_bytes: u64,
        estimated_write_bytes: u64,
    ) -> Result<DiskHeadroomReport> {
        let report = self.evaluate(available_bytes, estimated_write_bytes);
        if report.sufficient {
            return Ok(report);
        }
        let mb = |b: u64| b as f64 / (1024.0 * 1024.0);
        bail!(
            "Disk headroom low ({:.0} MiB free; {:.0} MiB reserved for drafts and local state, {:.0} MiB needed) — pausing disposable telemetry writes",
            mb(report.available_bytes),
            mb(report.reserved_bytes),
            mb(report.required_write_bytes),
        );
    }
}

/// Query free bytes available on the volume holding `path` (walking up to the
/// nearest existing ancestor when `path` does not exist yet).
pub fn available_bytes_for_path(path: &Path) -> Option<u64> {
    let existing = path.ancestors().find(|p| p.exists())?;
    let canonical = existing
        .canonicalize()
        .unwrap_or_else(|_| existing.to_path_buf());
    let disks = sysinfo::Disks::new_with_refreshed_list().ok()?;
    disks
        .iter()
        .filter(|d| canonical.starts_with(d.mount_point()))
        .max_by_key(|d| d.mount_point().components().count())
        .map(|d| d.available_space())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn headroom_guard_blocks_writes_that_breach_critical_reserve() {
        let guard = DiskHeadroomGuard::for_critical_state("/tmp/otto-test");
        // 500 MiB free < 512 MiB reserve + 16 MiB flush
        let available = 500 * 1024 * 1024;
        let report = guard.evaluate(available, FLUSH_WRITE_BYTES);
        assert!(!report.sufficient);
        assert_eq!(report.available_bytes, available);
        assert_eq!(report.reserved_bytes, DEFAULT_CRITICAL_RESERVE_BYTES);
        assert_eq!(report.required_write_bytes, FLUSH_WRITE_BYTES);
        assert_eq!(
            report.headroom_after_write_bytes,
            available - FLUSH_WRITE_BYTES
        );

        let err = guard
            .check_with_available(available, FLUSH_WRITE_BYTES)
            .unwrap_err();
        let msg = err.to_string();
        assert!(msg.contains("Disk headroom low"), "{msg}");
        assert!(msg.contains("reserved for drafts and local state"), "{msg}");
    }

    #[test]
    fn headroom_guard_allows_writes_leaving_critical_reserve_intact() {
        let guard = DiskHeadroomGuard::for_critical_state("/tmp/otto-test");
        let available = DEFAULT_CRITICAL_RESERVE_BYTES + COLLECTOR_INSTALL_WRITE_BYTES + 1;
        let report = guard
            .check_with_available(available, COLLECTOR_INSTALL_WRITE_BYTES)
            .expect("sufficient headroom");
        assert!(report.sufficient);
        assert_eq!(
            report.headroom_after_write_bytes,
            DEFAULT_CRITICAL_RESERVE_BYTES + 1
        );
    }

    #[test]
    fn headroom_guard_measures_real_temp_directory() {
        let tmp = tempfile::tempdir().unwrap();
        let nested = tmp.path().join("not-created-yet/telemetry");
        let avail = available_bytes_for_path(&nested).expect("volume readable");
        assert!(avail > 0);
    }
}
