//! The entry points of the `/admin/storage*` handlers and the hourly pass:
//! the cached measurement, one clean-up at a time, and the audited clean-ups
//! and retention settings.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};

use otto_core::{Error, Id, Result};
use otto_state::audit::NewAuditEntry;

use super::{
    category, clean, measure_with_wake, retention, Category, Clean, CleanReport, StorageCtx,
    StorageReport, MAX_DAYS, MIN_DAYS, RETENTION_SETTING,
};

/// The last measurement, per data dir. Measuring walks the whole data dir, so
/// it runs only when the page asks and is reused until a refresh or a clean.
static CACHE: tokio::sync::Mutex<Option<(PathBuf, StorageReport)>> =
    tokio::sync::Mutex::const_new(None);
/// One clean-up at a time (manual or automatic).
static CLEANING: AtomicBool = AtomicBool::new(false);

struct Cleaning<'a>(&'a AtomicBool);
impl<'a> Cleaning<'a> {
    fn take(lock: &'a AtomicBool) -> Option<Self> {
        lock.compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .ok()?;
        Some(Self(lock))
    }
}
impl Drop for Cleaning<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

/// A clean-up changed the sizes: the next plain report measures again, a
/// `cached` one says its figures are from before.
async fn outdate_measurement() {
    if let Some((_, report)) = CACHE.lock().await.as_mut() {
        report.outdated = true;
    }
}

/// `GET /admin/storage[?refresh=true]`: the cached (or a new) measurement,
/// with each category's retention.
pub async fn report(ctx: &dyn StorageCtx, refresh: bool) -> Result<StorageReport> {
    let mut cache = CACHE.lock().await;
    let mut report = match cache.as_ref() {
        Some((dir, r)) if !refresh && !r.outdated && dir == ctx.data_dir() => r.clone(),
        _ => {
            let r = measure_with_wake(ctx, refresh).await?;
            *cache = Some((ctx.data_dir().to_path_buf(), r.clone()));
            r
        }
    };
    drop(cache);
    with_retention(ctx, &mut report).await;
    Ok(report)
}

async fn with_retention(ctx: &dyn StorageCtx, report: &mut StorageReport) {
    let days = retention(ctx).await;
    for c in &mut report.categories {
        c.retention_days = days.get(c.id).copied().unwrap_or(0);
    }
}

/// `GET /admin/storage?cached=true`: the last measurement however old, with
/// the retention as it is now. Never measures (that walks the whole data dir):
/// `None` when nothing was measured since the daemon started or a measurement
/// is running.
pub async fn cached_report(ctx: &dyn StorageCtx) -> Result<Option<StorageReport>> {
    // A running measurement holds the lock for its whole walk: do not wait.
    let cached = CACHE.try_lock().ok().and_then(|cache| {
        cache
            .as_ref()
            .filter(|(dir, _)| dir == ctx.data_dir())
            .map(|(_, report)| report.clone())
    });
    let Some(mut report) = cached else {
        return Ok(None);
    };
    with_retention(ctx, &mut report).await;
    Ok(Some(report))
}

/// The person's confirmed clean-up: one at a time, audited, and the next
/// report measures again.
pub async fn clean_confirmed(
    ctx: &dyn StorageCtx,
    cat: &'static Category,
    days: u32,
    user_id: Id,
) -> Result<CleanReport> {
    let _busy = Cleaning::take(&CLEANING)
        .ok_or_else(|| Error::Conflict("a clean-up is already running".into()))?;
    let report = clean(ctx, cat, days, true).await?;
    outdate_measurement().await;
    ctx.changed();
    ctx.audit(NewAuditEntry {
        user_id: Some(user_id),
        action: "storage.clean".into(),
        target: Some(cat.id.into()),
        detail: Some(serde_json::json!({
            "older_than_days": report.older_than_days,
            "items": report.items.len(),
            "total_bytes": report.total_bytes,
        })),
        ip: None,
    })
    .await;
    Ok(report)
}

/// Switch a category's automatic hourly clean-up on (older than `days`) or
/// off (0, the default).
pub async fn set_retention(
    ctx: &dyn StorageCtx,
    cat: &'static Category,
    days: u32,
    user_id: Id,
) -> Result<()> {
    if cat.clean == Clean::No {
        return Err(Error::Invalid(format!("{} is shown size-only", cat.label)));
    }
    if days != 0 && !(MIN_DAYS..=MAX_DAYS).contains(&days) {
        return Err(Error::Invalid(format!(
            "days must be 0 (off) or {MIN_DAYS}..={MAX_DAYS}"
        )));
    }
    // All categories share one setting. Serialize the read-modify-write so
    // a second window cannot undo a confirmed change to another category.
    static WRITES: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let write = WRITES.lock().await;
    let repo = otto_state::SettingsRepo::new(ctx.pool().clone());
    let mut all: std::collections::HashMap<String, u32> = match repo.get(RETENTION_SETTING).await? {
        None => Default::default(),
        Some(value) => serde_json::from_value(value)
            .map_err(|e| Error::Internal(format!("cannot read existing storage retention: {e}")))?,
    };
    if days == 0 {
        all.remove(cat.id);
    } else {
        all.insert(cat.id.to_string(), days);
    }
    repo.put(RETENTION_SETTING, &serde_json::json!(all)).await?;
    drop(write);
    ctx.audit(NewAuditEntry {
        user_id: Some(user_id),
        action: "storage.retention".into(),
        target: Some(cat.id.into()),
        detail: Some(serde_json::json!({ "days": days })),
        ip: None,
    })
    .await;
    Ok(())
}

/// The automatic retentions the person switched on, run from the hourly
/// data-retention pass. Skips the pass while a manual clean-up runs.
pub async fn run_retention(ctx: &dyn StorageCtx) {
    let days = retention(ctx).await;
    if days.values().all(|d| *d == 0) {
        return;
    }
    let Some(_busy) = Cleaning::take(&CLEANING) else {
        return;
    };
    let mut removed = false;
    for (id, d) in days {
        let Some(cat) = category(&id).filter(|c| c.clean != Clean::No && d > 0) else {
            continue;
        };
        // The hourly pass never wakes a stopped usage store; a background
        // lease keeps a running one up until the pass is done.
        let _lease = if cat.clean == Clean::ChPartitions {
            match ctx.clickhouse().and_then(|c| c.try_keep_awake_background()) {
                Some(lease) => Some(lease),
                None => continue,
            }
        } else {
            None
        };
        match clean(ctx, cat, d, true).await {
            Ok(r) if !r.items.is_empty() => {
                removed = true;
                tracing::info!(
                    "storage retention: {id} older than {d} days — {} item(s), {} bytes",
                    r.items.len(),
                    r.total_bytes
                );
                ctx.audit(NewAuditEntry {
                    user_id: None,
                    action: "storage.clean".into(),
                    target: Some(cat.id.into()),
                    detail: Some(serde_json::json!({
                        "automatic": true,
                        "older_than_days": d,
                        "items": r.items.len(),
                        "total_bytes": r.total_bytes,
                    })),
                    ip: None,
                })
                .await;
            }
            Ok(_) => {}
            Err(e) => tracing::warn!("storage retention: {id} failed: {e}"),
        }
    }
    if removed {
        outdate_measurement().await;
        ctx.changed();
    }
}

#[test]
fn rejected_clean_does_not_release_the_active_cleaner() {
    let lock = AtomicBool::new(false);
    let owner = Cleaning::take(&lock).unwrap();
    assert!(Cleaning::take(&lock).is_none());
    assert!(Cleaning::take(&lock).is_none());
    drop(owner);
    assert!(Cleaning::take(&lock).is_some());
}
