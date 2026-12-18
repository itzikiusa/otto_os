//! Incremental `usage_rollup_daily` backfill and refresh helpers for
//! [`UsageEngine`]. Split out of `engine.rs`.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;

use otto_core::Result;

use crate::clickhouse::ClickHouse;
use crate::types::UsageEvent;

use super::{json_u64, UsageEngine};

/// Max `event_date` values refreshed per `ALTER DELETE` + `INSERT SELECT`
/// chunk so even a multi-month backfill stays bounded in memory.
const ROLLUP_REFRESH_CHUNK: usize = 14;

/// On-disk checkpoint for rollup backfill completion and pending dirty dates.
const ROLLUP_STATE_FILE: &str = "rollup_state.json";

/// For date discovery, read only the date column from each source. Replayed
/// durable rows share an event_date (part of the replacement key), so DISTINCT
/// gives the same set before and after merges. Totals still need usage_accounted.
const RAW_EVENT_DATES_SQL: &str = "SELECT DISTINCT toString(event_date) AS d FROM (\
    SELECT event_date FROM usage_events UNION ALL SELECT event_date FROM usage_events_durable)";

#[derive(Debug, Default, Clone, serde::Serialize, serde::Deserialize)]
struct PersistedRollupState {
    backfilled: bool,
    dirty_dates: BTreeSet<String>,
    #[serde(default)]
    purged_dates: BTreeSet<String>,
}

/// Durable + sequence-tracked dirty date registry for `usage_rollup_daily`.
///
/// - Persists `backfilled` and `dirty_dates` atomically to `rollup_state.json`
///   whenever a new dirty date is added, a backfill starts/finishes, or a
///   refreshed chunk commits — so restarts after an interrupted first backfill
///   or an acknowledged late event from 3+ days ago never drop historical days.
/// - Tracks a monotonic sequence number per date so clearing a finished chunk
///   never drops a concurrent write that re-dirtied the same date mid-refresh.
pub(super) struct RollupDirtyState {
    state_path: PathBuf,
    state_file_exists: bool,
    backfilled_persisted: bool,
    dirty_dates: BTreeMap<String, u64>,
    purged_dates: BTreeSet<String>,
    /// In-memory only: dirty dates confirmed to have raw rows in ClickHouse
    /// during this process (live writes / just-probed crash-recovery dates).
    /// Skips the redundant date probe before `DELETE + INSERT`, while
    /// disk-reloaded dates still probe.
    confirmed_present: BTreeSet<String>,
    seq: u64,
}

impl RollupDirtyState {
    pub(super) fn load(data_dir: &Path) -> Self {
        let state_path = data_dir.join(ROLLUP_STATE_FILE);
        if let Ok(file) = std::fs::File::open(&state_path) {
            let reader = std::io::BufReader::new(file);
            if let Ok(persisted) = serde_json::from_reader::<_, PersistedRollupState>(reader) {
                let mut dirty_dates = BTreeMap::new();
                for d in persisted.dirty_dates {
                    if is_valid_ymd(&d) {
                        dirty_dates.insert(d, 1);
                    }
                }
                let purged_dates = persisted
                    .purged_dates
                    .into_iter()
                    .filter(|d| is_valid_ymd(d))
                    .collect();
                return Self {
                    state_path,
                    state_file_exists: true,
                    backfilled_persisted: persisted.backfilled,
                    dirty_dates,
                    purged_dates,
                    confirmed_present: BTreeSet::new(),
                    seq: 1,
                };
            }
        }
        Self {
            state_path,
            state_file_exists: false,
            backfilled_persisted: false,
            dirty_dates: BTreeMap::new(),
            purged_dates: BTreeSet::new(),
            confirmed_present: BTreeSet::new(),
            seq: 0,
        }
    }

    pub(super) fn is_empty(&self) -> bool {
        self.dirty_dates.is_empty()
    }

    /// Snapshot the persisted state so disk I/O runs AFTER dropping the mutex.
    fn snapshot_for_persist(&self) -> (PathBuf, PersistedRollupState) {
        (
            self.state_path.clone(),
            PersistedRollupState {
                backfilled: self.backfilled_persisted,
                dirty_dates: self.dirty_dates.keys().cloned().collect(),
                purged_dates: self.purged_dates.clone(),
            },
        )
    }

    #[must_use]
    fn mark_dates(
        &mut self,
        dates: impl IntoIterator<Item = String>,
        purged: bool,
    ) -> Option<(PathBuf, PersistedRollupState)> {
        let mut changed_persisted = false;
        self.seq = self.seq.wrapping_add(1);
        for d in dates {
            if !is_valid_ymd(&d) {
                continue;
            }
            if !self.dirty_dates.contains_key(&d) {
                changed_persisted = true;
            }
            self.dirty_dates.insert(d.clone(), self.seq);
            if purged {
                self.confirmed_present.remove(&d);
                if self.purged_dates.insert(d) {
                    changed_persisted = true;
                }
            } else {
                self.confirmed_present.insert(d);
            }
        }
        changed_persisted.then(|| self.snapshot_for_persist())
    }

    #[must_use]
    fn mark_backfill_started(&mut self, dates: &[String]) -> (PathBuf, PersistedRollupState) {
        self.state_file_exists = true;
        self.backfilled_persisted = false;
        self.seq = self.seq.wrapping_add(1);
        for d in dates {
            if is_valid_ymd(d) {
                self.dirty_dates.insert(d.clone(), self.seq);
            }
        }
        self.snapshot_for_persist()
    }

    #[must_use]
    fn mark_backfill_complete(&mut self) -> (PathBuf, PersistedRollupState) {
        self.state_file_exists = true;
        self.backfilled_persisted = true;
        self.snapshot_for_persist()
    }

    fn snapshot_dirty(&self) -> (Vec<(String, u64)>, BTreeSet<String>, BTreeSet<String>) {
        (
            self.dirty_dates
                .iter()
                .map(|(d, s)| (d.clone(), *s))
                .collect(),
            self.purged_dates.clone(),
            self.confirmed_present.clone(),
        )
    }

    #[must_use]
    fn clear_chunk(&mut self, chunk: &[(String, u64)]) -> Option<(PathBuf, PersistedRollupState)> {
        let mut removed_any = false;
        for (d, snap_seq) in chunk {
            if self.dirty_dates.get(d) == Some(snap_seq) {
                self.dirty_dates.remove(d);
                self.purged_dates.remove(d);
                self.confirmed_present.remove(d);
                removed_any = true;
            }
        }
        removed_any.then(|| self.snapshot_for_persist())
    }
}

/// Atomically persist rollup dirty-date state without holding any mutex:
/// streams JSON directly through `BufWriter` to a unique temp file in the same
/// directory, flushes + `sync_all`s, and renames into place.
fn persist_rollup_state(state_path: &Path, state: &PersistedRollupState) {
    use std::io::Write;
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQ: AtomicU64 = AtomicU64::new(1);

    if let Some(parent) = state_path.parent() {
        if let Err(e) = std::fs::create_dir_all(parent) {
            tracing::warn!("usage: create_dir_all {}: {e}", parent.display());
            return;
        }
    }
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = state_path.with_extension(format!("json.{}.{seq}.tmp", std::process::id()));
    let write_res = (|| -> std::io::Result<()> {
        let file = std::fs::File::create(&tmp)?;
        let mut writer = std::io::BufWriter::new(file);
        serde_json::to_writer(&mut writer, state)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        writer.flush()?;
        writer
            .into_inner()
            .map_err(|e| e.into_error())?
            .sync_all()?;
        Ok(())
    })();
    if let Err(e) = write_res {
        let _ = std::fs::remove_file(&tmp);
        tracing::warn!("usage: write {}: {e}", tmp.display());
        return;
    }
    if let Err(e) = std::fs::rename(&tmp, state_path) {
        let _ = std::fs::remove_file(&tmp);
        tracing::warn!("usage: rename {}: {e}", state_path.display());
    }
}

impl UsageEngine {
    /// Run a query against `usage_rollup_daily`, holding a shared rollup read
    /// guard across the query so no concurrent refresh can delete rows mid-read.
    pub(super) async fn rollup_rows<T: serde::de::DeserializeOwned>(
        &self,
        sql: &str,
    ) -> Result<Vec<T>> {
        let Some(ch) = self.ch_read().await else {
            return Ok(Vec::new());
        };
        let _guard = self.ensure_rollup_fresh(&ch).await?;
        ch.query_typed(sql).await
    }

    /// Flush pending usage events and ensure `usage_rollup_daily` is up to date.
    /// No-op when the engine is disabled or offline.
    pub async fn refresh_rollup(&self) -> Result<()> {
        let Some(ch) = self.ch_read().await else {
            return Ok(());
        };
        let _guard = self.ensure_rollup_fresh(&ch).await?;
        Ok(())
    }

    fn rollup_needs_refresh(&self) -> bool {
        !self.rollup_backfilled.load(Ordering::Acquire)
            || !self
                .dirty_rollup_dates
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .is_empty()
    }

    /// Foreground incremental refresh of `usage_rollup_daily`, returning a
    /// shared read guard held across the caller's ClickHouse query so no
    /// concurrent `DELETE` + `INSERT` replacement can make a day disappear.
    pub(super) async fn ensure_rollup_fresh(
        &self,
        ch: &ClickHouse,
    ) -> Result<tokio::sync::RwLockReadGuard<'_, ()>> {
        loop {
            let read = self.rollup_refresh_lock.read().await;
            if !self.rollup_needs_refresh() {
                return Ok(read);
            }
            drop(read);
            let _write = self.rollup_refresh_lock.write().await;
            if self.rollup_needs_refresh() {
                self.ensure_rollup_fresh_on(RollupExec::Foreground(ch))
                    .await?;
            }
        }
    }

    /// Background incremental refresh of `usage_rollup_daily` using a
    /// [`crate::ClickHouseLease`] so ClickHouse's foreground idle clock is
    /// never reset. Returns `Ok(None)` without waking when parked and `!wake`,
    /// or `Ok(Some(read_guard))` to hold across the caller's query.
    pub(super) async fn ensure_rollup_fresh_background(
        &self,
        ch: &Arc<ClickHouse>,
        wake: bool,
    ) -> Result<Option<tokio::sync::RwLockReadGuard<'_, ()>>> {
        loop {
            let read = self.rollup_refresh_lock.read().await;
            if !self.rollup_needs_refresh() {
                return Ok(Some(read));
            }
            drop(read);
            let _write = self.rollup_refresh_lock.write().await;
            if !self.rollup_needs_refresh() {
                continue;
            }
            let lease = if let Some(lease) = ch.try_keep_awake_background() {
                lease
            } else if wake {
                ch.wake_background().await?
            } else {
                return Ok(None);
            };
            self.ensure_rollup_fresh_on(RollupExec::Background {
                http: &self.bg_http,
                endpoint: &lease.endpoint,
            })
            .await?;
        }
    }

    /// Core backfill + incremental refresh implementation (caller holds the
    /// exclusive `rollup_refresh_lock` write guard).
    ///
    /// Dirty dates are NEVER cleared before both `DELETE` and `INSERT` succeed,
    /// and historical rollup rows whose raw source rows already expired via
    /// raw-table TTL are never deleted unless explicitly marked via
    /// `purge_claude_tailer_rows`.
    async fn ensure_rollup_fresh_on(&self, exec: RollupExec<'_>) -> Result<()> {
        if !self.rollup_backfilled.load(Ordering::Acquire) {
            let (state_file_exists, backfilled_persisted) = {
                let s = self
                    .dirty_rollup_dates
                    .lock()
                    .unwrap_or_else(|p| p.into_inner());
                (s.state_file_exists, s.backfilled_persisted)
            };
            let count_rows = exec
                .query_rows("SELECT count() AS n FROM usage_rollup_daily")
                .await?;
            let existing = count_rows
                .first()
                .and_then(|r| r.get("n").and_then(json_u64))
                .unwrap_or(0);

            if existing == 0 || (state_file_exists && !backfilled_persisted) {
                let raw_dates_rows = exec
                    .query_rows(&format!("{RAW_EVENT_DATES_SQL} ORDER BY d"))
                    .await?;
                let all_dates: Vec<String> = raw_dates_rows
                    .into_iter()
                    .filter_map(|r| {
                        r.get("d")
                            .and_then(serde_json::Value::as_str)
                            .filter(|d| is_valid_ymd(d))
                            .map(str::to_string)
                    })
                    .collect();

                // Persist `backfilled: false` + every raw date BEFORE running chunk 1
                // so a crash mid-backfill resumes cleanly on the next startup.
                let (chunk_entries, persist_snap): (
                    Vec<(String, u64)>,
                    (PathBuf, PersistedRollupState),
                ) = {
                    let mut s = self
                        .dirty_rollup_dates
                        .lock()
                        .unwrap_or_else(|p| p.into_inner());
                    let snap = s.mark_backfill_started(&all_dates);
                    let entries = all_dates
                        .iter()
                        .filter_map(|d| s.dirty_dates.get(d).map(|&seq| (d.clone(), seq)))
                        .collect();
                    (entries, snap)
                };
                persist_rollup_state(&persist_snap.0, &persist_snap.1);

                for chunk in chunk_entries.chunks(ROLLUP_REFRESH_CHUNK) {
                    let dates: Vec<String> = chunk.iter().map(|(d, _)| d.clone()).collect();
                    let in_list = format_date_in_list(&dates);
                    if existing > 0 {
                        exec.exec(&rollup_delete_sql(&in_list)).await?;
                    }
                    exec.exec(&rollup_insert_sql(&in_list)).await?;
                    let snap = self
                        .dirty_rollup_dates
                        .lock()
                        .unwrap_or_else(|p| p.into_inner())
                        .clear_chunk(chunk);
                    if let Some((path, state)) = snap {
                        persist_rollup_state(&path, &state);
                    }
                }

                let snap = self
                    .dirty_rollup_dates
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .mark_backfill_complete();
                persist_rollup_state(&snap.0, &snap.1);
                self.rollup_backfilled.store(true, Ordering::Release);
            } else {
                // Already populated from a completed run: reconcile today and
                // yesterday if raw rows exist there (crash recovery), while
                // keeping any persisted dirty dates from `rollup_state.json`
                // and never touching older expired months.
                let recent_rows = exec
                    .query_rows(&format!(
                        "{RAW_EVENT_DATES_SQL} WHERE event_date >= today() - 1"
                    ))
                    .await?;
                let recent_dates: Vec<String> = recent_rows
                    .into_iter()
                    .filter_map(|row| {
                        row.get("d")
                            .and_then(serde_json::Value::as_str)
                            .filter(|d| is_valid_ymd(d))
                            .map(str::to_string)
                    })
                    .collect();
                let snap = {
                    let mut s = self
                        .dirty_rollup_dates
                        .lock()
                        .unwrap_or_else(|p| p.into_inner());
                    let marked = s.mark_dates(recent_dates, false);
                    if !s.state_file_exists {
                        Some(s.mark_backfill_complete())
                    } else {
                        marked
                    }
                };
                if let Some((path, state)) = snap {
                    persist_rollup_state(&path, &state);
                }
                self.rollup_backfilled.store(true, Ordering::Release);
            }
        }

        let (dirty_snap, purged_snap, confirmed_snap) = self
            .dirty_rollup_dates
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .snapshot_dirty();
        if dirty_snap.is_empty() {
            return Ok(());
        }

        let raw_ttl_cutoff = raw_ttl_cutoff_date(
            chrono::Local::now().date_naive(),
            self.config().retention_days,
        );

        for chunk in dirty_snap.chunks(ROLLUP_REFRESH_CHUNK) {
            let mut replace_dates = Vec::new();
            let mut expired_ttl_dates = Vec::new();
            let mut unconfirmed_dates = Vec::new();

            // Purged dates rebuild unconditionally; expired (<= cutoff) dates
            // are insert-only; near-cutoff or unconfirmed dates (e.g. reloaded
            // from disk after restart) verify raw presence before issuing
            // `DELETE`, so rollup rows whose raw data was already expired or
            // removed are never erased.
            for (d, _) in chunk {
                match classify_rollup_date(d, &purged_snap, &confirmed_snap, raw_ttl_cutoff) {
                    RollupDateClass::Skip => {}
                    RollupDateClass::Replace => replace_dates.push(d.clone()),
                    RollupDateClass::InsertOnly => expired_ttl_dates.push(d.clone()),
                    RollupDateClass::VerifyRaw => unconfirmed_dates.push(d.clone()),
                }
            }
            if !unconfirmed_dates.is_empty() {
                let in_list = format_date_in_list(&unconfirmed_dates);
                let present_rows = exec
                    .query_rows(&format!(
                        "{RAW_EVENT_DATES_SQL} WHERE event_date IN ({in_list})"
                    ))
                    .await?;
                let present: BTreeSet<String> = present_rows
                    .into_iter()
                    .filter_map(|r| {
                        r.get("d")
                            .and_then(serde_json::Value::as_str)
                            .map(str::to_string)
                    })
                    .collect();
                for d in unconfirmed_dates {
                    if present.contains(&d) {
                        replace_dates.push(d);
                    }
                }
            }

            if !replace_dates.is_empty() {
                let in_list = format_date_in_list(&replace_dates);
                exec.exec(&rollup_delete_sql(&in_list)).await?;
                exec.exec(&rollup_insert_sql(&in_list)).await?;
            }

            // Dates older than raw-table TTL may only have partial surviving
            // raw rows: NEVER delete existing historical rollup rows for them.
            // Only insert if `usage_rollup_daily` currently has no rows at all
            // for that date.
            if !expired_ttl_dates.is_empty() {
                let in_list = format_date_in_list(&expired_ttl_dates);
                let existing_rows = exec
                    .query_rows(&format!(
                        "SELECT DISTINCT toString(event_date) AS d \
                         FROM usage_rollup_daily WHERE event_date IN ({in_list})"
                    ))
                    .await?;
                let already_present: BTreeSet<String> = existing_rows
                    .into_iter()
                    .filter_map(|r| {
                        r.get("d")
                            .and_then(serde_json::Value::as_str)
                            .map(str::to_string)
                    })
                    .collect();
                let insert_only: Vec<String> = expired_ttl_dates
                    .into_iter()
                    .filter(|d| !already_present.contains(d))
                    .collect();
                if !insert_only.is_empty() {
                    let insert_in = format_date_in_list(&insert_only);
                    exec.exec(&rollup_insert_sql(&insert_in)).await?;
                }
            }

            // Clear only AFTER both DELETE and INSERT for this chunk succeeded.
            let snap = self
                .dirty_rollup_dates
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .clear_chunk(chunk);
            if let Some((path, state)) = snap {
                persist_rollup_state(&path, &state);
            }
        }
        Ok(())
    }
}

#[derive(Debug, PartialEq, Eq)]
enum RollupDateClass {
    Skip,
    Replace,
    InsertOnly,
    VerifyRaw,
}

/// Decide how a dirty rollup date is refreshed. The cutoff day itself counts
/// as expired (`<=`), and any date within one day of the cutoff always
/// re-checks raw presence even when live-confirmed: its raw rows may be
/// partially TTL-deleted, so a blind DELETE+rebuild would erase retained totals.
fn classify_rollup_date(
    d: &str,
    purged: &BTreeSet<String>,
    confirmed: &BTreeSet<String>,
    raw_ttl_cutoff: chrono::NaiveDate,
) -> RollupDateClass {
    if !is_valid_ymd(d) {
        return RollupDateClass::Skip;
    }
    if purged.contains(d) {
        return RollupDateClass::Replace;
    }
    let Ok(nd) = chrono::NaiveDate::parse_from_str(d, "%Y-%m-%d") else {
        return RollupDateClass::Skip;
    };
    let cutoff_plus_one = raw_ttl_cutoff
        .checked_add_days(chrono::Days::new(1))
        .unwrap_or(raw_ttl_cutoff);
    if nd <= raw_ttl_cutoff {
        RollupDateClass::InsertOnly
    } else if nd <= cutoff_plus_one || !confirmed.contains(d) {
        RollupDateClass::VerifyRaw
    } else {
        RollupDateClass::Replace
    }
}

enum RollupExec<'a> {
    Foreground(&'a ClickHouse),
    Background {
        http: &'a reqwest::Client,
        endpoint: &'a str,
    },
}

impl RollupExec<'_> {
    async fn query_rows(&self, sql: &str) -> Result<Vec<serde_json::Value>> {
        match self {
            Self::Foreground(ch) => ch.query_rows(sql).await,
            Self::Background { http, endpoint } => bg_query_rows_on(http, endpoint, sql).await,
        }
    }

    async fn exec(&self, sql: &str) -> Result<()> {
        match self {
            Self::Foreground(ch) => ch.exec(sql).await,
            Self::Background { http, endpoint } => bg_exec_on(http, endpoint, sql).await,
        }
    }
}

pub(super) fn bg_http_client() -> reqwest::Client {
    reqwest::Client::builder()
        .pool_max_idle_per_host(0)
        .pool_idle_timeout(Duration::from_secs(2))
        .build()
        .unwrap_or_else(|_| reqwest::Client::new())
}

async fn bg_exec_on(http: &reqwest::Client, endpoint: &str, sql: &str) -> Result<()> {
    let url = format!("{endpoint}/?wait_end_of_query=1");
    let resp = http
        .post(&url)
        .timeout(Duration::from_secs(1800))
        .body(sql.to_string())
        .send()
        .await
        .map_err(|e| otto_core::Error::Internal(format!("clickhouse bg exec http: {e}")))?;
    let ok = resp.status().is_success();
    let body = resp
        .bytes()
        .await
        .map_err(|e| otto_core::Error::Internal(format!("clickhouse bg exec body: {e}")))?;
    if ok {
        Ok(())
    } else {
        Err(otto_core::Error::Internal(format!(
            "clickhouse bg exec failed: {}",
            String::from_utf8_lossy(&body).trim()
        )))
    }
}

async fn bg_query_rows_on(
    http: &reqwest::Client,
    endpoint: &str,
    sql: &str,
) -> Result<Vec<serde_json::Value>> {
    let url = format!(
        "{endpoint}/?output_format_json_quote_64bit_integers=0&prefer_column_name_to_alias=1"
    );
    let resp = http
        .post(&url)
        .timeout(Duration::from_secs(120))
        .body(format!("{sql}\nFORMAT JSONEachRow"))
        .send()
        .await
        .map_err(|e| otto_core::Error::Internal(format!("clickhouse bg query http: {e}")))?;
    let ok = resp.status().is_success();
    let body = resp
        .bytes()
        .await
        .map_err(|e| otto_core::Error::Internal(format!("clickhouse bg query body: {e}")))?;
    if !ok {
        return Err(otto_core::Error::Internal(format!(
            "clickhouse bg query failed: {}",
            String::from_utf8_lossy(&body).trim()
        )));
    }
    let mut rows = Vec::new();
    for line in body.split(|&b| b == b'\n') {
        let trimmed = trim_ascii_bytes(line);
        if trimmed.is_empty() {
            continue;
        }
        let val: serde_json::Value = serde_json::from_slice(trimmed)
            .map_err(|e| otto_core::Error::Internal(format!("decode clickhouse bg row: {e}")))?;
        rows.push(val);
    }
    Ok(rows)
}

fn trim_ascii_bytes(mut bytes: &[u8]) -> &[u8] {
    while let Some((&first, rest)) = bytes.split_first() {
        if first.is_ascii_whitespace() {
            bytes = rest;
        } else {
            break;
        }
    }
    while let Some((&last, rest)) = bytes.split_last() {
        if last.is_ascii_whitespace() {
            bytes = rest;
        } else {
            break;
        }
    }
    bytes
}

pub(super) fn is_valid_ymd(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 10
        && b[0].is_ascii_digit()
        && b[1].is_ascii_digit()
        && b[2].is_ascii_digit()
        && b[3].is_ascii_digit()
        && b[4] == b'-'
        && b[5].is_ascii_digit()
        && b[6].is_ascii_digit()
        && b[7] == b'-'
        && b[8].is_ascii_digit()
        && b[9].is_ascii_digit()
        && chrono::NaiveDate::parse_from_str(s, "%Y-%m-%d").is_ok()
}

/// `event_date DEFAULT toDate(ts)` in the embedded server uses the host
/// timezone. Match it when selecting partitions to refresh, including calls
/// whose RFC3339 timestamp crosses a calendar boundary in the host zone.
pub(super) fn event_date_from_ts(ts: Option<&str>) -> String {
    event_date_in(ts, &chrono::Local)
}

fn event_date_in<Tz: chrono::TimeZone>(ts: Option<&str>, zone: &Tz) -> String {
    if let Some(raw) = ts.map(str::trim).filter(|s| !s.is_empty()) {
        if let Ok(dt) = chrono::DateTime::parse_from_rfc3339(raw) {
            return dt.with_timezone(zone).date_naive().to_string();
        }
        if raw.len() >= 10 && raw.is_char_boundary(10) && is_valid_ymd(&raw[..10]) {
            return raw[..10].to_string();
        }
    }
    chrono::Utc::now()
        .with_timezone(zone)
        .date_naive()
        .to_string()
}

/// Mark only the date of the ClickHouse partition touched by the event.
fn push_dates_from_ts(out: &mut BTreeSet<String>, ts: Option<&str>) {
    out.insert(event_date_from_ts(ts));
}

/// Safe raw-TTL cutoff date clamped to `1..=36_500` days (100 years) so
/// extreme `u32` retention settings never overflow `NaiveDate` subtraction.
fn raw_ttl_cutoff_date(today: chrono::NaiveDate, retention_days: u32) -> chrono::NaiveDate {
    const MAX_RETENTION_DAYS: u32 = 36_500;
    let days = i64::from(retention_days.clamp(1, MAX_RETENTION_DAYS));
    chrono::Duration::try_days(days)
        .and_then(|d| today.checked_sub_signed(d))
        .unwrap_or(chrono::NaiveDate::MIN)
}

/// Fast zero-DOM scan of a `JSONEachRow` payload for `"event_date"` / `"ts"`
/// values, returning the distinct `YYYY-MM-DD` dates touched by the batch
/// (falling back to today in the host timezone when a line carries neither).
pub(super) fn extract_dates_from_ndjson(payload: &str) -> Vec<String> {
    let mut dates = BTreeSet::new();
    for line in payload.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Some(val) = extract_json_string_field(trimmed, "\"event_date\"") {
            if val.len() >= 10 && val.is_char_boundary(10) && is_valid_ymd(&val[..10]) {
                dates.insert(val[..10].to_string());
                continue;
            }
        }
        if let Some(val) = extract_json_string_field(trimmed, "\"ts\"") {
            push_dates_from_ts(&mut dates, Some(val));
        } else {
            push_dates_from_ts(&mut dates, None);
        }
    }
    dates.into_iter().collect()
}

/// Find `"key": "value"` in a single-line JSON object without parsing a DOM.
fn extract_json_string_field<'a>(line: &'a str, quoted_key: &str) -> Option<&'a str> {
    let mut offset = 0;
    while let Some(pos) = line[offset..].find(quoted_key) {
        let after_key = offset + pos + quoted_key.len();
        let rest = line[after_key..].trim_start();
        if let Some(after_colon) = rest.strip_prefix(':') {
            let val_rest = after_colon.trim_start();
            if let Some(after_quote) = val_rest.strip_prefix('"') {
                if let Some(end_quote) = after_quote.find('"') {
                    return Some(&after_quote[..end_quote]);
                }
            }
            return None;
        }
        offset = after_key;
    }
    None
}

pub(super) fn mark_dates_dirty(
    dirty: &std::sync::Mutex<RollupDirtyState>,
    dates: impl IntoIterator<Item = String>,
) {
    let snap = dirty
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .mark_dates(dates, false);
    if let Some((path, state)) = snap {
        persist_rollup_state(&path, &state);
    }
}

pub(super) fn mark_dates_purged(
    dirty: &std::sync::Mutex<RollupDirtyState>,
    dates: impl IntoIterator<Item = String>,
) {
    let snap = dirty
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .mark_dates(dates, true);
    if let Some((path, state)) = snap {
        persist_rollup_state(&path, &state);
    }
}

pub(super) fn mark_events_dirty(dirty: &std::sync::Mutex<RollupDirtyState>, events: &[UsageEvent]) {
    if events.is_empty() {
        return;
    }
    let mut dates = BTreeSet::new();
    for ev in events {
        push_dates_from_ts(&mut dates, ev.ts.as_deref());
    }
    let snap = dirty
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .mark_dates(dates, false);
    if let Some((path, state)) = snap {
        persist_rollup_state(&path, &state);
    }
}

fn format_date_in_list(dates: &[String]) -> String {
    let mut out = String::with_capacity(dates.len().saturating_mul(22));
    for (i, d) in dates.iter().enumerate() {
        if i > 0 {
            out.push_str(", ");
        }
        out.push_str("toDate('");
        out.push_str(d);
        out.push_str("')");
    }
    out
}

fn rollup_delete_sql(in_list: &str) -> String {
    format!(
        "ALTER TABLE usage_rollup_daily DELETE WHERE event_date IN ({in_list}) SETTINGS mutations_sync = 2"
    )
}

fn rollup_insert_sql(in_list: &str) -> String {
    format!(
        "INSERT INTO usage_rollup_daily \
         SELECT event_date, workspace_id, session_id, provider, model, \
                count() AS events, \
                sum(input_tokens) AS input_tokens, \
                sum(output_tokens) AS output_tokens, \
                sum(cache_read_tokens) AS cache_read_tokens, \
                sum(cache_write_tokens) AS cache_write_tokens, \
                sum(cost_usd) AS cost_usd, \
                sum(duration_ms) AS duration_ms, \
                max(ts) AS last_ts \
         FROM usage_accounted \
         WHERE event_date IN ({in_list}) \
         GROUP BY event_date, workspace_id, session_id, provider, model"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[allow(clippy::disallowed_methods)]
    fn rollup_dirty_state_persists_across_restart_and_preserves_concurrent_writes() {
        let dir = tempfile::tempdir().unwrap();
        let mut st = RollupDirtyState::load(dir.path());
        assert!(!st.state_file_exists);
        assert!(!st.backfilled_persisted);

        // Simulate an interrupted first backfill: marked started with two days,
        // only the first cleared before restart.
        let (p, s) = st.mark_backfill_started(&["2026-10-01".into(), "2026-10-02".into()]);
        persist_rollup_state(&p, &s);
        let (snap1, _, _) = st.snapshot_dirty();
        assert_eq!(snap1.len(), 2);
        if let Some((p, s)) = st.clear_chunk(&snap1[..1]) {
            persist_rollup_state(&p, &s);
        }

        // Verify atomic persist leaves no leftover `.tmp` files.
        let leftover_tmps: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
            .collect();
        assert!(
            leftover_tmps.is_empty(),
            "leftover tmp files: {leftover_tmps:?}"
        );

        let reloaded = RollupDirtyState::load(dir.path());
        assert!(reloaded.state_file_exists);
        assert!(
            !reloaded.backfilled_persisted,
            "interrupted backfill must reload with backfilled=false"
        );
        assert!(reloaded.dirty_dates.contains_key("2026-10-02"));
        assert!(!reloaded.dirty_dates.contains_key("2026-10-01"));

        // Complete backfill, then mark a late event from 5 days ago dirty;
        // reload must retain the dirty date and backfilled=true.
        let mut st2 = reloaded;
        if let Some((p, s)) = st2.clear_chunk(&[("2026-10-02".into(), 1)]) {
            persist_rollup_state(&p, &s);
        }
        let (p, s) = st2.mark_backfill_complete();
        persist_rollup_state(&p, &s);
        if let Some((p, s)) = st2.mark_dates(["2026-11-28".into()], false) {
            persist_rollup_state(&p, &s);
        }
        assert!(
            st2.confirmed_present.contains("2026-11-28"),
            "live write marks date confirmed present in memory"
        );

        let mut st3 = RollupDirtyState::load(dir.path());
        assert!(st3.backfilled_persisted);
        assert!(st3.dirty_dates.contains_key("2026-11-28"));
        assert!(
            !st3.confirmed_present.contains("2026-11-28"),
            "reloaded dirty dates stay unconfirmed until probed"
        );

        // Snapshot before a concurrent re-dirty of the same date: clearing the
        // older snapshot must NOT drop the newer concurrent write!
        let (snap_before, _, _) = st3.snapshot_dirty();
        let _ = st3.mark_dates(["2026-11-28".into()], false);
        let _ = st3.clear_chunk(&snap_before);
        assert!(
            st3.dirty_dates.contains_key("2026-11-28"),
            "concurrent write during refresh must keep date dirty"
        );
    }

    #[test]
    fn event_date_matches_embedded_host_zone_at_midnight() {
        let east = chrono::FixedOffset::east_opt(2 * 3600).unwrap();
        let west = chrono::FixedOffset::west_opt(5 * 3600).unwrap();
        let ts = Some("2026-11-15T23:30:00.000Z");
        assert_eq!(event_date_in(ts, &east), "2026-11-16");
        assert_eq!(event_date_in(ts, &west), "2026-11-15");
        assert_eq!(
            event_date_in(Some("2026-11-16T01:30:00+03:00"), &west),
            "2026-11-15"
        );
        let mut dates = BTreeSet::new();
        push_dates_from_ts(&mut dates, ts);
        assert_eq!(dates, [event_date_from_ts(ts)].into());
    }

    #[test]
    fn cutoff_day_is_insert_only_and_near_cutoff_reverifies_raw() {
        use chrono::NaiveDate;
        let cutoff = NaiveDate::from_ymd_opt(2026, 6, 1).unwrap();
        let none = BTreeSet::new();
        let confirmed: BTreeSet<String> = ["2026-05-31", "2026-06-01", "2026-06-02", "2026-06-10"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        let purged: BTreeSet<String> = ["2026-06-20".to_string()].into();
        let c = |d: &str| classify_rollup_date(d, &purged, &confirmed, cutoff);
        // The cutoff day itself is NOT within TTL: never DELETE+rebuild it.
        assert_eq!(c("2026-06-01"), RollupDateClass::InsertOnly);
        assert_eq!(c("2026-05-31"), RollupDateClass::InsertOnly);
        // Day after the cutoff: confirmed or not, raw presence is re-checked.
        assert_eq!(c("2026-06-02"), RollupDateClass::VerifyRaw);
        assert_eq!(
            classify_rollup_date("2026-06-02", &purged, &none, cutoff),
            RollupDateClass::VerifyRaw
        );
        // Well inside TTL: confirmed skips the scan, unconfirmed verifies.
        assert_eq!(c("2026-06-10"), RollupDateClass::Replace);
        assert_eq!(c("2026-06-11"), RollupDateClass::VerifyRaw);
        assert_eq!(c("2026-06-20"), RollupDateClass::Replace);
        assert_eq!(c("garbage"), RollupDateClass::Skip);
    }

    #[test]
    fn extract_dates_from_ndjson_handles_multibyte_utf8_at_byte_10_without_panicking() {
        let payload = "{\"event_date\":\"2026-06-1🔥\",\"ts\":\"2026-06-15T12:00:00Z\"}\n";
        let dates = extract_dates_from_ndjson(payload);
        assert_eq!(dates.len(), 1);
    }

    #[test]
    fn raw_ttl_cutoff_date_clamps_extreme_retention_days_without_panicking() {
        use chrono::NaiveDate;
        let today = NaiveDate::from_ymd_opt(2026, 6, 15).unwrap();
        assert_eq!(
            raw_ttl_cutoff_date(today, 0),
            NaiveDate::from_ymd_opt(2026, 6, 14).unwrap()
        );
        assert_eq!(
            raw_ttl_cutoff_date(today, u32::MAX),
            today - chrono::Duration::days(36_500)
        );
    }
}
