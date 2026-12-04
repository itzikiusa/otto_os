use std::path::Path;
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use chrono::Utc;
use otto_core::{Error, Result};
use sysinfo::System;

use crate::types::{FlowPresetConfig, ResourceSnapshot};

pub(crate) const LIVE_TICK: Duration = Duration::from_secs(5);
pub(crate) const RESOURCE_TICK: Duration = Duration::from_secs(15);

pub(crate) async fn sample(
    cwd: &str,
    scratch: &Path,
    config: &FlowPresetConfig,
) -> Result<ResourceSnapshot> {
    let cwd = cwd.to_string();
    let scratch = scratch.to_path_buf();
    let disk_floor = config.min_free_disk_gb;
    let ram_ceiling = config.max_ram_percent;
    tokio::task::spawn_blocking(move || {
        static SYSTEM: OnceLock<Mutex<std::result::Result<System, sysinfo::Error>>> =
            OnceLock::new();
        let mut shared = SYSTEM
            .get_or_init(|| Mutex::new(System::new()))
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let system = shared
            .as_mut()
            .map_err(|e| Error::Internal(format!("resource sampling: {e}")))?;
        system.refresh_memory();
        let cpus = std::thread::available_parallelism().map_or(1, std::num::NonZeroUsize::get);
        let cpu_load_pct = System::load_average()
            .map(|load| (100.0 * load.one / cpus as f64).clamp(0.0, 100.0) as f32)
            .unwrap_or_default();
        let ram_used_pct =
            100.0 * system.used_memory() as f64 / system.total_memory().max(1) as f64;
        drop(shared);

        let scratch_disk = scratch
            .ancestors()
            .find(|path| path.is_dir())
            .ok_or_else(|| Error::Internal("cannot locate the flow scratch disk".into()))?;
        let free_disk_gb = free_space(Path::new(&cwd))?.min(free_space(scratch_disk)?);
        let warning = if free_disk_gb < disk_floor {
            Some(format!(
                "Only {free_disk_gb:.1} GB free (minimum {disk_floor:.1} GB)"
            ))
        } else if ram_used_pct > ram_ceiling {
            Some(format!(
                "RAM use is {ram_used_pct:.1}% (maximum {ram_ceiling:.1}%)"
            ))
        } else {
            None
        };
        Ok(ResourceSnapshot {
            free_disk_gb,
            cpu_load_pct,
            ram_used_pct,
            warning,
            sampled_at: Utc::now(),
        })
    })
    .await
    .map_err(|e| Error::Internal(format!("resource sampler: {e}")))?
}

pub(crate) fn active_secs(elapsed: Duration, lock_wait_secs: u64) -> u64 {
    elapsed.as_secs().saturating_sub(lock_wait_secs)
}

pub(crate) fn stall_after(budget_secs: u64) -> Duration {
    if budget_secs == 0 {
        return Duration::from_secs(600);
    }
    Duration::from_secs(((budget_secs.saturating_mul(3)) / 4).clamp(60, 480))
}

#[cfg(unix)]
fn free_space(cwd: &Path) -> Result<f64> {
    let disk = nix::sys::statvfs::statvfs(cwd)
        .map_err(|e| Error::Internal(format!("disk sampling: {e}")))?;
    Ok(disk.blocks_available() as f64 * disk.fragment_size() as f64 / 1_000_000_000.0)
}

#[cfg(not(unix))]
fn free_space(cwd: &Path) -> Result<f64> {
    let disk = sysinfo::Disks::new_with_refreshed_list()
        .map_err(|e| Error::Internal(format!("disk sampling: {e}")))?;
    disk.iter()
        .filter(|d| cwd.starts_with(d.mount_point()))
        .max_by_key(|d| d.mount_point().components().count())
        .map(|d| d.available_space() as f64 / 1_000_000_000.0)
        .ok_or_else(|| Error::Internal("cannot locate the flow workspace's disk".into()))
}
