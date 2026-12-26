//! Managed **persistent** ClickHouse server + a thin HTTP query client.
//!
//! Earlier this shelled out to a fresh `clickhouse local --path` process per
//! query. Each spawn had to re-attach the whole on-disk dataset, and — fatally —
//! an ephemeral process runs no durable background-merge scheduler, so the usage
//! table accumulated tens of thousands of tiny never-merged parts (1.4 GB of
//! metadata for ~12 MB of data) and a ~30 s cold load.
//!
//! Now we run ONE long-lived `clickhouse server` per daemon, bound to a loopback
//! HTTP port, and query it over HTTP. The data dir is attached ONCE at start,
//! caches stay warm, background merges + TTL run continuously (parts stay low,
//! expired rows get dropped), so queries are ~tens of ms and disk stays small.
//!
//! Tested against ClickHouse 26.3/26.6. A `clickhouse local` data dir is adopted
//! in place by synthesizing the `metadata/default.sql` that `local` mode omits.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Mutex;
use std::time::Duration;

use otto_core::{Error, Result};
use tokio::process::{Child, Command};

mod server_log;
use server_log::ServerLog;

/// Per-request cap on one `/ping` probe. The shared client has no global
/// timeout, and a server stuck mid-boot (memory pressure) can accept the
/// connection and never answer — `wait_ping` then hung past its own deadline
/// while the engine's `reinit_lock` was held.
const PING_TIMEOUT: Duration = Duration::from_secs(2);

/// HTTP settings appended to every query — match the old CLI flags exactly:
/// emit 64-bit ints as numbers (not strings), and resolve bare identifiers to
/// columns rather than same-named SELECT aliases (avoids ILLEGAL_AGGREGATION on
/// `sum(a+b) AS total` next to `sum(a) AS a`). Verified equivalent over HTTP.
const QUERY_SETTINGS: &str =
    "output_format_json_quote_64bit_integers=0&prefer_column_name_to_alias=1";

/// Handle to a persistent ClickHouse server backing an on-disk `--path` dataset.
///
/// **Idle-stop (R1d).** The server is ~70 threads / ~135 MB RSS even when
/// nothing reads or writes a few MB of usage data. [`Self::maybe_park`] stops
/// it (SIGTERM → clean flush) once no request has run for an idle window and
/// none is in flight; the next query / insert / DDL transparently restarts it
/// (`begin` → `unpark`, ~0.5 s on a small dir) on a fresh port. Callers
/// never see the difference: the usage writer and the metrics batch keep
/// buffering in memory while the request that woke the server waits.
///
/// Only FOREGROUND requests (queries, usage-event inserts, DDL) count as
/// activity. Background writes ([`Self::insert_ndjson_background`] — the
/// system-metrics batch) neither wake a parked server nor reset the idle
/// clock, or a live session's 5-minute metrics flush would keep the server
/// up forever (perf3 N1/G2).
pub struct ClickHouse {
    bin: PathBuf,
    data_dir: PathBuf,
    http: reqwest::Client,
    /// The CURRENT server process — the port changes across idle restarts.
    proc: Mutex<Proc>,
    /// Serializes park / unpark so two waking requests start one server.
    life: tokio::sync::Mutex<()>,
    /// How many idle-stops / lazy restarts happened (status + perf tests).
    parks: std::sync::atomic::AtomicU64,
    restarts: std::sync::atomic::AtomicU64,
    /// Statements sent + rows they read (from `X-ClickHouse-Summary`) — the
    /// per-summary / per-report query budget guards (R6) read these.
    queries: std::sync::atomic::AtomicU64,
    rows_read: std::sync::atomic::AtomicU64,
    /// Signalled after every successful lazy restart, so the engine can
    /// write the background rows it held back while the server was parked.
    wake_hook: std::sync::OnceLock<std::sync::Arc<tokio::sync::Notify>>,
}

/// Process state behind [`ClickHouse::proc`]. `inflight` lives here (not in
/// an atomic) so "check idle + park" is atomic with "a request begins".
struct Proc {
    /// The server child process. Killed on `shutdown()`/`Drop`.
    child: Option<Child>,
    base_url: String,
    /// Deliberately stopped for idleness — restarts on the next request, and
    /// counts as alive for the self-heal check (it did not crash).
    parked: bool,
    /// Permanently shut down — refuses any subsequent respawn/unpark.
    shut_down: bool,
    inflight: usize,
    last_use: std::time::Instant,
}

/// RAII marker for one in-flight request: blocks parking while it runs and,
/// for a foreground request (`stamp`), resets the idle clock when it ends.
struct Busy<'a> {
    ch: &'a ClickHouse,
    stamp: bool,
}

impl Drop for Busy<'_> {
    fn drop(&mut self) {
        let mut p = self.ch.lock_proc();
        p.inflight = p.inflight.saturating_sub(1);
        if self.stamp {
            p.last_use = std::time::Instant::now();
        }
    }
}

/// The wake log's name for a request: its statement on one line, cut to 100
/// characters (enough to tell the usage summary from a budget gate or the
/// flusher's insert, never a whole query). Streams up to 100 chars (`O(100)`).
fn wake_cause(what: &str) -> String {
    const MAX: usize = 100;
    let mut out = String::with_capacity(MAX + 4);
    let mut chars = 0usize;
    let mut first_word = true;
    for word in what.split_whitespace() {
        if !first_word {
            if chars == MAX {
                out.push('…');
                return out;
            }
            out.push(' ');
            chars += 1;
        }
        first_word = false;
        for ch in word.chars() {
            if chars == MAX {
                out.push('…');
                return out;
            }
            out.push(ch);
            chars += 1;
        }
    }
    out
}

/// An explicit lifetime lease for a sibling service using the HTTP endpoint.
/// Shares the request counter with parking, so acquisition and parking are atomic.
///
/// A BACKGROUND lease ([`ClickHouse::try_keep_awake_background`]) only blocks
/// parking while held: it never wakes a parked server and does not reset the
/// idle clock on release, so a periodic exporter cannot keep the server up.
pub struct ClickHouseLease {
    ch: std::sync::Arc<ClickHouse>,
    pub endpoint: String,
    stamp: bool,
}
impl Drop for ClickHouseLease {
    fn drop(&mut self) {
        let mut p = self.ch.lock_proc();
        p.inflight = p.inflight.saturating_sub(1);
        if self.stamp {
            p.last_use = std::time::Instant::now();
        }
    }
}

impl ClickHouse {
    fn lock_proc(&self) -> std::sync::MutexGuard<'_, Proc> {
        self.proc.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Background WAKE: restarts a parked server for one bounded export but,
    /// unlike a foreground lease, never resets the idle clock — once the lease
    /// drops, the next idle check may park the server again right away.
    pub async fn wake_background(self: &std::sync::Arc<Self>) -> Result<ClickHouseLease> {
        let parked = {
            let mut p = self.lock_proc();
            if p.shut_down {
                return Err(Error::Internal(
                    "clickhouse server has been shut down".into(),
                ));
            }
            p.inflight += 1;
            p.parked
        };
        let mut lease = ClickHouseLease {
            ch: self.clone(),
            endpoint: String::new(),
            stamp: false,
        };
        if parked {
            self.unpark("a background export lease").await?;
        }
        lease.endpoint = self.lock_proc().base_url.clone();
        Ok(lease)
    }

    /// Background lease: `None` while the server is parked (or has no child),
    /// otherwise holds parking off until dropped WITHOUT resetting the idle
    /// clock. The in-flight mark is taken under the same lock `maybe_park`
    /// decides under, so the server cannot stop under a held lease.
    pub fn try_keep_awake_background(self: &std::sync::Arc<Self>) -> Option<ClickHouseLease> {
        let mut p = self.lock_proc();
        if p.shut_down || p.parked || p.child.is_none() {
            return None;
        }
        p.inflight += 1;
        Some(ClickHouseLease {
            ch: self.clone(),
            endpoint: p.base_url.clone(),
            stamp: false,
        })
    }

    /// Resolve the `clickhouse` binary in priority order: an explicit configured
    /// path, then `PATH`, then well-known install locations. Returns an absolute
    /// path so the daemon can run it regardless of the working directory.
    #[allow(clippy::disallowed_methods)] // sync by contract: async callers run it via spawn_blocking (S9-11)
    pub fn locate(configured: Option<&str>) -> Option<PathBuf> {
        if let Some(p) = configured.map(str::trim).filter(|s| !s.is_empty()) {
            let pb = PathBuf::from(p);
            if pb.is_file() {
                return Some(pb);
            }
        }
        if let Ok(out) = std::process::Command::new("which")
            .arg("clickhouse")
            .stdin(std::process::Stdio::null())
            .output()
        {
            if out.status.success() {
                let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
                if !s.is_empty() && Path::new(&s).is_file() {
                    return Some(PathBuf::from(s));
                }
            }
        }
        let mut candidates = vec![
            PathBuf::from("/usr/local/bin/clickhouse"),
            PathBuf::from("/opt/homebrew/bin/clickhouse"),
        ];
        if let Some(home) = dirs::home_dir() {
            candidates.push(home.join("clickhouse"));
            candidates.push(home.join(".local/bin/clickhouse"));
            candidates.push(home.join("Library/Application Support/Otto/bin/clickhouse"));
        }
        candidates.into_iter().find(|p| p.is_file())
    }

    pub fn binary(&self) -> &Path {
        &self.bin
    }

    pub fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    /// Start (or re-claim then start) a persistent server over `data_dir` and
    /// return a client once it answers `/ping`. Adopts an existing
    /// `clickhouse local` dir in place. Retries on a transient port race.
    pub async fn start(bin: PathBuf, data_dir: PathBuf) -> Result<Self> {
        tokio::fs::create_dir_all(&data_dir)
            .await
            .map_err(|e| Error::Internal(format!("create clickhouse dir: {e}")))?;
        // Reclaim the dir from any orphaned server (crash / unclean shutdown).
        reclaim_dir(&data_dir).await;
        // `clickhouse local` omits metadata/default.sql; `server` requires it.
        ensure_default_metadata(&data_dir)?;

        // No global timeout — each request sets its own (queries are fast; DDL /
        // OPTIMIZE FINAL can take many minutes), so a slow merge isn't killed by a
        // short client cap.
        //
        // No idle keep-alive pool: on SIGTERM the server waits for every open
        // client connection ("Waiting for 1 outstanding connections") before
        // exiting, so one pooled idle socket turned each shutdown/restart into
        // a ~5-10 s stall (measured 10.1 s vs 0.1 s). A fresh loopback connect
        // per request costs well under a millisecond.
        let http = reqwest::Client::builder()
            .pool_max_idle_per_host(0)
            .pool_idle_timeout(Duration::from_secs(2))
            .build()
            .map_err(|e| Error::Internal(format!("http client: {e}")))?;

        let (child, base_url) = spawn_server(&bin, &data_dir, &http).await?;
        Ok(Self {
            bin,
            data_dir,
            http,
            proc: Mutex::new(Proc {
                child: Some(child),
                base_url,
                parked: false,
                shut_down: false,
                inflight: 0,
                last_use: std::time::Instant::now(),
            }),
            life: tokio::sync::Mutex::new(()),
            parks: Default::default(),
            restarts: Default::default(),
            queries: Default::default(),
            rows_read: Default::default(),
            wake_hook: std::sync::OnceLock::new(),
        })
    }

    /// Register the `Notify` signalled after each lazy restart (first call
    /// wins). A permit is kept when nobody waits, so a wake is never missed.
    pub fn set_wake_hook(&self, hook: std::sync::Arc<tokio::sync::Notify>) {
        let _ = self.wake_hook.set(hook);
    }

    /// Whether the spawned `clickhouse server` child is still running. `false`
    /// once it exited (crashed, or killed — e.g. by another process reclaiming
    /// the data dir). This is the engine's self-heal signal: a dead child with
    /// failing inserts means "restart the server", not "keep warning forever".
    /// An idle-PARKED server counts as alive: it stopped on purpose and the
    /// next request restarts it (a failed restart clears `parked`, so a server
    /// that cannot come back still trips the heal).
    pub fn server_alive(&self) -> bool {
        let mut p = self.lock_proc();
        if p.shut_down {
            return false;
        }
        if p.parked {
            return true;
        }
        match p.child.as_mut() {
            Some(c) => matches!(c.try_wait(), Ok(None)),
            None => false,
        }
    }

    /// Whether the server is currently idle-stopped (no process running).
    pub fn is_parked(&self) -> bool {
        self.lock_proc().parked
    }

    /// `(idle-stops, lazy restarts)` since this handle was created.
    pub fn park_stats(&self) -> (u64, u64) {
        use std::sync::atomic::Ordering::Relaxed;
        (self.parks.load(Relaxed), self.restarts.load(Relaxed))
    }

    /// `(statements sent, rows read)` since this handle was created. Rows come
    /// from each response's `X-ClickHouse-Summary` header.
    pub fn query_stats(&self) -> (u64, u64) {
        use std::sync::atomic::Ordering::Relaxed;
        (self.queries.load(Relaxed), self.rows_read.load(Relaxed))
    }

    /// The server's OS pid, when one is running (perf probes).
    pub fn server_pid(&self) -> Option<u32> {
        self.lock_proc().child.as_ref().and_then(|c| c.id())
    }

    /// Mark one request in flight and return the server URL to send it to,
    /// restarting a parked server first. The in-flight mark is taken BEFORE
    /// the parked check (under the same lock `maybe_park` decides under), so a
    /// request can never race onto a server that is being stopped.
    ///
    /// `what` (the statement, or `INSERT INTO <table>`) names the caller in
    /// the wake log line when this request is the one that restarts it.
    async fn begin(&self, what: &str) -> Result<(Busy<'_>, String)> {
        let parked = {
            let mut p = self.lock_proc();
            if p.shut_down {
                return Err(Error::Internal(
                    "clickhouse server has been shut down".into(),
                ));
            }
            p.inflight += 1;
            p.parked
        };
        let busy = Busy {
            ch: self,
            stamp: true,
        };
        if parked {
            self.unpark(&wake_cause(what)).await?;
        }
        let url = self.lock_proc().base_url.clone();
        Ok((busy, url))
    }

    /// Restart a parked server (serialized; a no-op if another request
    /// already did). Refuses to respawn after [`Self::shutdown`]. A failed
    /// restart leaves `parked = false` with no child, so [`Self::server_alive`]
    /// reports dead and the engine's heal reinits.
    /// `cause` says who woke it (2026-11-12: 58 starts and 33 parks in a day
    /// and nothing said which caller kept waking it).
    async fn unpark(&self, cause: &str) -> Result<()> {
        let _g = self.life.lock().await;
        {
            let p = self.lock_proc();
            if p.shut_down {
                return Err(Error::Internal(
                    "clickhouse server has been shut down".into(),
                ));
            }
            if !p.parked {
                return Ok(());
            }
        }
        let started = std::time::Instant::now();
        let res = spawn_server(&self.bin, &self.data_dir, &self.http).await;
        let stale_child = {
            let mut p = self.lock_proc();
            p.parked = false;
            if p.shut_down {
                p.child = None;
                res.ok().map(|(child, _)| child)
            } else {
                match res {
                    Ok((child, base_url)) => {
                        p.child = Some(child);
                        p.base_url = base_url;
                        self.restarts
                            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        tracing::info!(
                            "usage: clickhouse woke from idle-stop in {} ms (woken by: {cause})",
                            started.elapsed().as_millis()
                        );
                        if let Some(hook) = self.wake_hook.get() {
                            hook.notify_one();
                        }
                        return Ok(());
                    }
                    Err(e) => {
                        p.child = None;
                        return Err(e);
                    }
                }
            }
        };
        if let Some(child) = stale_child {
            stop_child(child).await;
        }
        Err(Error::Internal(
            "clickhouse server has been shut down".into(),
        ))
    }

    /// Keep the server's console log bounded while it runs (blocking file IO:
    /// call from a blocking-pool thread). Errors only skip this tick.
    pub fn rotate_console_log(&self) {
        if let Err(e) = ServerLog::new(&self.data_dir).rotate() {
            tracing::debug!("usage: clickhouse console log rotation failed: {e}");
        }
    }

    /// Idle-stop the server when nothing is in flight and the last request
    /// ended at least `idle_after` ago. Returns whether it parked. The SIGTERM
    /// path flushes cleanly; the data dir lock is released, so the lazy
    /// restart re-attaches the same dataset.
    pub async fn maybe_park(&self, idle_after: Duration) -> bool {
        let _g = self.life.lock().await;
        let child = {
            let mut p = self.lock_proc();
            if p.shut_down || p.parked || p.child.is_none() || p.inflight > 0 {
                return false;
            }
            if p.last_use.elapsed() < idle_after {
                return false;
            }
            p.parked = true;
            p.child.take()
        };
        if let Some(child) = child {
            stop_child(child).await;
        }
        self.parks
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        tracing::info!(
            "usage: clickhouse idle for {}s — stopped until the next query",
            idle_after.as_secs()
        );
        true
    }

    /// POST `sql` (with `settings`) and return the raw response bytes, erroring
    /// on a non-2xx (ClickHouse returns a readable message in the body).
    /// `timeout` bounds the request — short for queries, long for DDL/OPTIMIZE.
    async fn post_bytes(
        &self,
        sql: String,
        settings: &str,
        timeout: Duration,
    ) -> Result<impl AsRef<[u8]>> {
        let (busy, base_url) = self.begin(&sql).await?;
        self.post_bytes_on(busy, &base_url, sql, settings, timeout)
            .await
    }

    /// [`Self::post_bytes`] on an already-marked in-flight request; `_busy` is
    /// held until the reply is in. Returns raw response bytes directly so
    /// `JSONEachRow` parsers deserialize from `&[u8]` with no extra UTF-8 copy.
    async fn post_bytes_on(
        &self,
        _busy: Busy<'_>,
        base_url: &str,
        sql: String,
        settings: &str,
        timeout: Duration,
    ) -> Result<impl AsRef<[u8]>> {
        let url = if settings.is_empty() {
            format!("{base_url}/")
        } else {
            format!("{base_url}/?{settings}")
        };
        self.send_query(self.http.post(&url).timeout(timeout).body(sql))
            .await
    }

    async fn send_query(&self, request: reqwest::RequestBuilder) -> Result<impl AsRef<[u8]>> {
        let resp = request
            .send()
            .await
            .map_err(|e| Error::Internal(format!("clickhouse http: {e}")))?;
        self.queries
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        if let Some(n) = resp
            .headers()
            .get("x-clickhouse-summary")
            .and_then(|v| v.to_str().ok())
            .and_then(summary_read_rows)
        {
            self.rows_read
                .fetch_add(n, std::sync::atomic::Ordering::Relaxed);
        }
        let ok = resp.status().is_success();
        let body = resp
            .bytes()
            .await
            .map_err(|e| Error::Internal(format!("clickhouse response body: {e}")))?;
        if ok {
            Ok(body)
        } else {
            let msg = String::from_utf8_lossy(&body);
            Err(Error::Internal(format!(
                "clickhouse query failed: {}",
                msg.trim()
            )))
        }
    }

    /// `clickhouse server`'s version via `SELECT version()`, falling back to the
    /// binary's `--version` if the server isn't reachable.
    pub async fn version(&self) -> Result<String> {
        if let Ok(rows) = self.query_rows("SELECT version() AS v").await {
            if let Some(v) = rows
                .first()
                .and_then(|r| r.get("v"))
                .and_then(|v| v.as_str())
            {
                return Ok(format!("ClickHouse server version {v}"));
            }
        }
        let out = Command::new(&self.bin)
            .arg("local")
            .arg("--version")
            .stdin(std::process::Stdio::null())
            .kill_on_drop(true)
            .output()
            .await
            .map_err(|e| Error::Internal(format!("clickhouse --version: {e}")))?;
        Ok(String::from_utf8_lossy(&out.stdout)
            .lines()
            .next()
            .unwrap_or("")
            .trim()
            .to_string())
    }

    /// Run one or more `;`-separated statements that produce no rows (DDL,
    /// `ALTER`, …). Each statement is sent as its own HTTP request (our DDL never
    /// embeds `;` inside string literals, so a top-level split is safe).
    pub async fn exec(&self, sql: &str) -> Result<()> {
        // DDL/ALTER are fast, but OPTIMIZE … FINAL can take many minutes — allow up
        // to 30m per statement (the engine also wraps OPTIMIZE in its own timeout).
        for stmt in split_statements(sql) {
            // Buffer the (normally empty) result until execution finishes. A
            // streamed HTTP 200 can otherwise precede a server-side failure.
            self.post_bytes(stmt, "wait_end_of_query=1", Duration::from_secs(1800))
                .await?;
        }
        Ok(())
    }

    /// Run a `SELECT` and return each row as a JSON object.
    pub async fn query_rows(&self, sql: &str) -> Result<Vec<serde_json::Value>> {
        self.query_typed(sql).await
    }

    /// Run a `SELECT` and deserialize each `JSONEachRow` line directly into `T`
    /// without allocating an intermediate `serde_json::Value` DOM or extra UTF-8 copy.
    pub async fn query_typed<T: serde::de::DeserializeOwned>(&self, sql: &str) -> Result<Vec<T>> {
        let post = self.post_bytes(
            format!("{sql}\nFORMAT JSONEachRow"),
            QUERY_SETTINGS,
            Duration::from_secs(120),
        );
        // A request's ClickHouse read (incl. an unpark): its own span, no SQL.
        let body = otto_telemetry::context::measure_result("clickhouse.query", post).await?;
        parse_typed_rows(body.as_ref())
    }

    /// Long-lived workspaces can have tens of thousands of historical
    /// sessions. Supply the allow-list as a per-request external table so the
    /// query size and AST stay constant. No shared table, no unscoped retry.
    pub(crate) async fn query_scoped<T: serde::de::DeserializeOwned>(
        &self,
        sql: &str,
        ids: Option<&[String]>,
    ) -> Result<Vec<T>> {
        let Some(ids) = ids else {
            return self.query_typed(sql).await;
        };
        let (_busy, base) = self.begin(sql).await?;
        let mut body = Vec::with_capacity(ids.len().saturating_mul(31));
        for id in ids {
            serde_json::to_writer(&mut body, &[id])
                .map_err(|e| Error::Internal(format!("serialize usage scope: {e}")))?;
            body.push(b'\n');
        }
        let form = reqwest::multipart::Form::new()
            .text("query", format!("{sql}\nFORMAT JSONEachRow"))
            .part(
                "owned_sessions",
                reqwest::multipart::Part::bytes(body).file_name("sessions.jsonl"),
            );
        let post = self
            .http
            .post(format!("{base}/?{QUERY_SETTINGS}"))
            .query(&[
                ("owned_sessions_format", "JSONCompactEachRow"),
                ("owned_sessions_structure", "id String"),
            ])
            .timeout(Duration::from_secs(120))
            .multipart(form);
        let data =
            otto_telemetry::context::measure_result("clickhouse.query", self.send_query(post))
                .await?;
        parse_typed_rows(data.as_ref())
    }

    /// [`Self::query_rows`] for BACKGROUND readers (S9-303: the budget
    /// sampler, budget gates, swarm per-turn totals): never resets the idle
    /// clock, so a periodic reader cannot keep the server up. A parked server
    /// is left parked (`Ok(None)`) unless `wake`, which restarts it for this
    /// one query without stamping — the next idle check may park it again.
    pub async fn query_rows_background(
        &self,
        sql: &str,
        wake: bool,
    ) -> Result<Option<Vec<serde_json::Value>>> {
        let (parked, base_url) = {
            let mut p = self.lock_proc();
            if p.shut_down {
                return Err(Error::Internal(
                    "clickhouse server has been shut down".into(),
                ));
            }
            if p.parked && !wake {
                return Ok(None);
            }
            p.inflight += 1;
            (p.parked, p.base_url.clone())
        };
        let busy = Busy {
            ch: self,
            stamp: false,
        };
        let base_url = if parked {
            self.unpark(&format!("a background read: {}", wake_cause(sql)))
                .await?;
            self.lock_proc().base_url.clone()
        } else {
            base_url
        };
        let body = self
            .post_bytes_on(
                busy,
                &base_url,
                format!("{sql}\nFORMAT JSONEachRow"),
                QUERY_SETTINGS,
                Duration::from_secs(120),
            )
            .await?;
        parse_rows(body.as_ref()).map(Some)
    }

    /// Run several queries and return their row sets in order — CONCURRENT
    /// `query_rows` against the persistent server (a summary's five rollups
    /// cost one round trip of latency, not five). ALL-OR-NOTHING: any failure
    /// errors the whole batch, and callers propagate it (a failed read must
    /// surface as an error, never as an all-zero dashboard).
    pub async fn query_batch(&self, queries: &[String]) -> Result<Vec<Vec<serde_json::Value>>> {
        futures_util::future::try_join_all(queries.iter().map(|q| self.query_rows(q))).await
    }

    /// Bulk insert into `table` from newline-delimited JSON (one object per line).
    /// A blank payload is a no-op. `date_time_input_format=best_effort` lets
    /// rows carry RFC3339 timestamps (e.g. `UsageEvent.ts`) in `DateTime64`
    /// columns; rows that omit them still get the column DEFAULTs.
    ///
    /// Synchronous (`async_insert=0`, which ClickHouse 26 no longer defaults
    /// to): each table has one writer, so the server's async buffer merged
    /// nothing, yet every insert waited out its `>= 50 ms` busy timeout — and
    /// a usage read waits for the flush it requests (P1-037: 63 ms → 4 ms).
    pub async fn insert_ndjson(&self, table: &str, ndjson: &str) -> Result<()> {
        if ndjson.trim().is_empty() {
            return Ok(());
        }
        let (busy, base_url) = self.begin(&format!("INSERT INTO {table}")).await?;
        self.send_insert(busy, &base_url, table, ndjson).await
    }

    /// [`Self::insert_ndjson`] for BACKGROUND rows (system metrics): never
    /// wakes a parked server and never resets the idle clock. Returns
    /// `Ok(false)` without sending when the server is parked — the caller
    /// keeps the rows and writes them after the next foreground wake. The
    /// parked check and the in-flight mark share the lock `maybe_park`
    /// decides under, so the server cannot stop mid-insert.
    pub async fn insert_ndjson_background(&self, table: &str, ndjson: &str) -> Result<bool> {
        if ndjson.trim().is_empty() {
            return Ok(true);
        }
        let base_url = {
            let mut p = self.lock_proc();
            if p.shut_down {
                return Err(Error::Internal(
                    "clickhouse server has been shut down".into(),
                ));
            }
            if p.parked {
                return Ok(false);
            }
            p.inflight += 1;
            p.base_url.clone()
        };
        let busy = Busy {
            ch: self,
            stamp: false,
        };
        self.send_insert(busy, &base_url, table, ndjson)
            .await
            .map(|()| true)
    }

    /// POST one `JSONEachRow` insert; `_busy` is held until the reply is in.
    async fn send_insert(
        &self,
        _busy: Busy<'_>,
        base_url: &str,
        table: &str,
        ndjson: &str,
    ) -> Result<()> {
        let q = urlencode(&format!("INSERT INTO {table} FORMAT JSONEachRow"));
        let url =
            format!("{base_url}/?query={q}&date_time_input_format=best_effort{INSERT_SETTINGS}");
        let resp = self
            .http
            .post(&url)
            .timeout(Duration::from_secs(120))
            .body(ndjson.to_string())
            .send()
            .await
            .map_err(|e| Error::Internal(format!("clickhouse insert http: {e}")))?;
        let ok = resp.status().is_success();
        let body = resp.bytes().await.unwrap_or_default();
        if ok {
            Ok(())
        } else {
            let msg = String::from_utf8_lossy(&body);
            Err(Error::Internal(format!(
                "clickhouse insert failed: {}",
                msg.trim()
            )))
        }
    }

    /// A handle with no server child, pointed at `base_url` — writer tests.
    /// `parked` makes it look idle-stopped; its (empty) binary path makes a
    /// wake fail fast instead of spawning anything.
    #[cfg(test)]
    pub(crate) fn for_tests(base_url: &str, parked: bool) -> Self {
        Self::for_tests_with_bin(PathBuf::new(), base_url, parked)
    }

    /// [`Self::for_tests`] with an explicit binary path (e.g. a sentinel script
    /// to assert that shutdown never attempts to spawn/wake a parked server).
    #[cfg(test)]
    pub(crate) fn for_tests_with_bin(bin: PathBuf, base_url: &str, parked: bool) -> Self {
        Self {
            bin,
            data_dir: test_data_dir(),
            http: reqwest::Client::new(),
            proc: Mutex::new(Proc {
                child: None,
                base_url: base_url.to_string(),
                parked,
                shut_down: false,
                inflight: 0,
                last_use: std::time::Instant::now(),
            }),
            life: tokio::sync::Mutex::new(()),
            parks: Default::default(),
            restarts: Default::default(),
            queries: Default::default(),
            rows_read: Default::default(),
            wake_hook: std::sync::OnceLock::new(),
        }
    }

    /// Stop the server: SIGTERM (clean flush), bounded wait, SIGKILL fallback.
    /// Final — sets `shut_down = true` so a shut-down handle is never restarted
    /// by later requests or racing `unpark` calls.
    pub async fn shutdown(&self) {
        let initial_child = {
            let mut g = self.lock_proc();
            g.shut_down = true;
            g.parked = false;
            g.child.take()
        };
        if let Some(child) = initial_child {
            stop_child(child).await;
        }
        // Serialize with any in-flight `unpark` / `maybe_park` so no child can
        // remain live after `shutdown()` returns.
        let _g = self.life.lock().await;
        let leftover = self.lock_proc().child.take();
        if let Some(child) = leftover {
            stop_child(child).await;
        }
    }
}

#[cfg(unix)]
const SIGTERM: i32 = 15;
#[cfg(unix)]
const SIGKILL: i32 = 9;

#[cfg(unix)]
fn send_signal(pid: u32, sig: i32) -> std::io::Result<()> {
    let Ok(pid) = i32::try_from(pid) else {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "pid out of range",
        ));
    };
    // Guard against signalling PID 0 (process group), 1 (init/launchd), or negative.
    if pid <= 1 {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "refusing to signal pid <= 1",
        ));
    }
    extern "C" {
        fn kill(pid: i32, sig: i32) -> i32;
    }
    // SAFETY: `pid > 1` is validated above and `sig` is a standard POSIX signal (0/SIGTERM/SIGKILL).
    let rc = unsafe { kill(pid, sig) };
    if rc == 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    }
}

#[cfg(unix)]
fn pid_is_alive(pid: u32) -> bool {
    match send_signal(pid, 0) {
        Ok(()) => true,
        Err(e) => e.kind() == std::io::ErrorKind::PermissionDenied,
    }
}

/// SIGTERM (clean flush of in-flight inserts + merges), bounded wait, SIGKILL.
async fn stop_child(mut child: Child) {
    #[cfg(unix)]
    if let Some(pid) = child.id() {
        let _ = send_signal(pid, SIGTERM);
    }
    match tokio::time::timeout(Duration::from_secs(6), child.wait()).await {
        Ok(_) => {}
        Err(_) => {
            let _ = child.start_kill();
            let _ = child.wait().await;
        }
    }
}

/// Spawn `clickhouse server` over `data_dir` on a fresh loopback port and wait
/// for `/ping`; retries a transient port race. Returns the child + its URL.
async fn spawn_server(
    bin: &Path,
    data_dir: &Path,
    http: &reqwest::Client,
) -> Result<(Child, String)> {
    let mut last_err = String::new();
    let log = ServerLog::new(data_dir);
    let mut log_from = None;
    for attempt in 0..3 {
        let port = free_loopback_port().map_err(|e| Error::Internal(format!("pick port: {e}")))?;
        // The API client's allow-local mode must not reach the usage store
        // (Otto's own client above is a plain loopback client, not the guard).
        otto_netguard::register_daemon_port(port);
        let dir = data_dir.to_path_buf();
        let cfg = tokio::task::spawn_blocking(move || write_server_config(&dir, port))
            .await
            .map_err(|e| Error::Internal(format!("write config task: {e}")))??;
        let base_url = format!("http://127.0.0.1:{port}");
        tracing::info!(
            "usage: starting clickhouse server (binary {}, data {}, port {})",
            bin.display(),
            data_dir.display(),
            port
        );
        let (stdout, stderr, from) = log.open();
        log_from.get_or_insert(from);
        let mut child = Command::new(bin)
            .arg("server")
            .arg(format!("--config-file={}", cfg.display()))
            // No watchdog parent (a second 32 MB process whose only job is
            // restarting a crashed server): the engine's self-heal already
            // restarts a dead child, and the child we hold IS the server.
            .env("CLICKHOUSE_WATCHDOG_ENABLE", "0")
            // Promptly return freed jemalloc dirty/muzzy pages to the OS so idle
            // RSS settles fast after query/merge bursts.
            .env("MALLOC_CONF", "dirty_decay_ms:5000,muzzy_decay_ms:5000")
            .stdin(Stdio::null())
            .stdout(stdout)
            .stderr(stderr)
            .kill_on_drop(true)
            .spawn()
            .map_err(|e| Error::Internal(format!("spawn clickhouse server: {e}")))?;

        if wait_ping(http, &base_url, &mut child, Duration::from_secs(45)).await {
            return Ok((child, base_url));
        }
        last_err = format!(
            "server did not answer /ping on port {port} (attempt {})",
            attempt + 1
        );
        tracing::warn!("usage: {last_err} — retrying");
        stop_child(child).await; // kill the failed child before retrying
    }
    // What the server said while failing (memory limit, lock, bad config).
    let said = log.tail_since(log_from.unwrap_or(0));
    let said = if said.is_empty() {
        String::new()
    } else {
        format!("; server output: {said}")
    };
    Err(Error::Internal(format!(
        "clickhouse server failed to start: {last_err}{said}"
    )))
}

/// `read_rows` from an `X-ClickHouse-Summary` header (`{"read_rows":"12",…}`).
fn summary_read_rows(h: &str) -> Option<u64> {
    let v: serde_json::Value = serde_json::from_str(h).ok()?;
    let r = v.get("read_rows")?;
    r.as_u64().or_else(|| r.as_str()?.parse().ok())
}

/// Poll `/ping` until "Ok." or `timeout`; gives up early if the child exits.
async fn wait_ping(
    http: &reqwest::Client,
    base_url: &str,
    child: &mut Child,
    timeout: Duration,
) -> bool {
    let deadline = std::time::Instant::now() + timeout;
    let url = format!("{base_url}/ping");
    // Fast first polls: a small dir answers in ~0.3-0.6 s, and a lazy
    // restart (idle-stop wake) has a request waiting on it.
    let mut delay = Duration::from_millis(50);
    while std::time::Instant::now() < deadline {
        // Never past the deadline: one probe gets at most PING_TIMEOUT and
        // never more than what is left of the overall wait.
        let left = deadline.saturating_duration_since(std::time::Instant::now());
        let probe = http.get(&url).timeout(PING_TIMEOUT.min(left)).send();
        if let Ok(resp) = probe.await {
            if resp.status().is_success() {
                if let Ok(body) = resp.text().await {
                    if body.trim() == "Ok." {
                        return true;
                    }
                }
            }
        }
        if !matches!(child.try_wait(), Ok(None)) {
            return false;
        }
        tokio::time::sleep(delay).await;
        delay = (delay * 2).min(Duration::from_millis(300));
    }
    false
}

impl Drop for ClickHouse {
    fn drop(&mut self) {
        // Safety net if `shutdown()` wasn't called (e.g. a panic). `kill_on_drop`
        // already arms SIGKILL; this makes it explicit while the runtime is alive.
        if let Some(mut child) = self.lock_proc().child.take() {
            let _ = child.start_kill();
        }
    }
}

// ---------------------------------------------------------------------------
// Free helpers (unit-tested where pure)
// ---------------------------------------------------------------------------

/// Split a `;`-separated SQL script into trimmed, non-empty statements. Strips
/// `--` line comments FIRST so a `;` inside a comment (our schema has one) doesn't
/// split a statement mid-way. Safe for our controlled DDL (no `--` or `;` inside
/// string literals).
/// URL settings appended to every insert (see [`ClickHouse::insert_ndjson`]).
const INSERT_SETTINGS: &str = "&async_insert=0";

fn split_statements(sql: &str) -> Vec<String> {
    let no_comments: String = sql
        .lines()
        .map(|l| match l.find("--") {
            Some(i) => &l[..i],
            None => l,
        })
        .collect::<Vec<_>>()
        .join("\n");
    no_comments
        .split(';')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string())
        .collect()
}

/// Minimal percent-encoding for the few chars that appear in our INSERT query
/// strings (space + the reserved ones). Avoids a urlencoding dep.
fn urlencode(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 8);
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// Escape XML special chars for safe inclusion in the generated config.
fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

/// A free loopback TCP port, of those set aside for Otto's own services: the
/// server has no password and gets a new port at every wake, so commands of
/// other computers are kept away from all of them.
fn free_loopback_port() -> std::io::Result<u16> {
    otto_netguard::free_service_port()
}

/// Parse a `JSONEachRow` byte slice directly into typed rows with zero
/// intermediate `serde_json::Value` DOM or extra UTF-8 `String` allocation.
fn parse_typed_rows<T: serde::de::DeserializeOwned>(body: &[u8]) -> Result<Vec<T>> {
    let mut rows = Vec::new();
    for line in body.split(|&b| b == b'\n') {
        let line = line.trim_ascii();
        if line.is_empty() {
            continue;
        }
        let row: T = serde_json::from_slice(line)
            .map_err(|e| Error::Internal(format!("parse clickhouse row: {e}")))?;
        rows.push(row);
    }
    Ok(rows)
}

/// Parse a `JSONEachRow` byte slice into one JSON object per non-blank line.
fn parse_rows(body: &[u8]) -> Result<Vec<serde_json::Value>> {
    parse_typed_rows(body)
}

/// Adaptive ClickHouse server memory ceilings by on-disk store size.
/// A 1.5 GB shared store (K8s tables + telemetry + usage_events_durable) with a
/// 512 MiB cap hit Code 241 MEMORY_LIMIT_EXCEEDED on every usage/budget query.
const CH_MEM_FLOOR: u64 = 1_073_741_824; // 1 GiB
const CH_MEM_MEDIUM: u64 = 1_610_612_736; // 1.5 GiB
const CH_MEM_LARGE: u64 = 2_147_483_648; // 2 GiB
const CH_STORE_MEDIUM_THRESHOLD: u64 = 256 * 1024 * 1024; // 256 MiB
const CH_STORE_LARGE_THRESHOLD: u64 = 1024 * 1024 * 1024; // 1 GiB
const CH_STORE_SCAN_MAX_DEPTH: usize = 6;
const CH_STORE_SCAN_MAX_ENTRIES: usize = 50_000;

fn adaptive_max_server_memory_usage(store_bytes: u64) -> u64 {
    if store_bytes > CH_STORE_LARGE_THRESHOLD {
        CH_MEM_LARGE
    } else if store_bytes > CH_STORE_MEDIUM_THRESHOLD {
        CH_MEM_MEDIUM
    } else {
        CH_MEM_FLOOR
    }
}

/// Fast bounded estimate of the ClickHouse store size on disk (bytes).
/// Walks `store/` (or `data/` if `store/` is absent), never follows symlinks,
/// bounds depth and entry count, and short-circuits once past 1 GiB.
#[allow(clippy::disallowed_methods)] // sync by contract: async callers invoke write_server_config via spawn_blocking
fn store_disk_bytes_bounded(data_dir: &Path) -> u64 {
    let root = {
        let store = data_dir.join("store");
        if store.is_dir() {
            store
        } else {
            let legacy = data_dir.join("data");
            if legacy.is_dir() {
                legacy
            } else {
                return 0;
            }
        }
    };
    let mut stack = vec![(root, 0usize)];
    let mut total: u64 = 0;
    let mut visited: usize = 0;
    while let Some((dir, depth)) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in rd.flatten() {
            visited += 1;
            if visited > CH_STORE_SCAN_MAX_ENTRIES {
                return total;
            }
            let path = entry.path();
            let Ok(meta) = std::fs::symlink_metadata(&path) else {
                continue;
            };
            let ft = meta.file_type();
            if ft.is_symlink() {
                continue;
            }
            if ft.is_dir() {
                if depth < CH_STORE_SCAN_MAX_DEPTH {
                    stack.push((path, depth + 1));
                }
            } else if ft.is_file() {
                total = total.saturating_add(meta.len());
                if total > CH_STORE_LARGE_THRESHOLD {
                    return total;
                }
            }
        }
    }
    total
}

/// Generate the minimal server config and return its path. Loopback-only, empty
/// default user (machine-local trust boundary, same as the old `local` mode),
/// memory-capped to stay desktop-light.
///
/// Footprint (SE-15: 808 threads / ~450 MB RSS idle for ~19 MB of data): the
/// global pool no longer parks up to 1000 idle threads, the schedule pools
/// (engines Otto doesn't use: Kafka, Distributed, Buffer) are shrunk, the mark
/// cache is 64 MB, and async metrics refresh every 60 s instead of 1 s.
/// `background_pool_size` is only lowered TOGETHER with MergeTree's
/// `number_of_free_entries_in_pool_*` settings (see R1c below) — it validates
/// them against the pool and refuses to attach tables when the pool is
/// smaller. Deliberately NOT touched: `max_thread_pool_size` (a hard cap makes
/// queries fail with "no free thread" instead of waiting).
///
/// Round 3 (r3-08-04 / r3-12-03; measured on a scratch data dir with the
/// bundled 26.7 build: attach, lightweight DELETE, mutation, OPTIMIZE FINAL and
/// a restart re-attach all pass):
/// - pools Otto has no use for are cut to the minimum: the schedule pool
///   16 → 4, `Common` 8 → 2, `Move` (multi-disk TTL moves) 8 → 1, `Fetch`
///   (replication) 16 → 1, and at most 4 idle global-pool threads parked;
/// - the jemalloc `MemoryWorker` refreshes once a second instead of the
///   build's default cadence, and the expression-JIT cache is 16 MB;
/// - `max_server_memory_usage` is a hard 1 GiB (the 0.3 ratio alone allowed
///   ~15 GB on this machine for ~20 MB of data);
/// - `memory_worker_use_cgroup` is OFF (S12-304): on Linux the MemoryWorker
///   otherwise corrects its tracker from the enclosing cgroup's usage — on a
///   CI runner that is the whole job (5.2 GiB), so every query tripped the
///   1 GiB cap while the server itself used ~150 MB. A no-op on macOS. The
///   setting exists in both the local 26.6 and CI's pinned 26.8 builds (and
///   an unknown server-config element would be ignored, not fatal);
/// - NO system log section (`query_log`, `trace_log`, `metric_log`,
///   `asynchronous_metric_log`, `part_log`, `text_log`, …) is declared, and with
///   a standalone config the server creates none (verified: `system.tables`
///   has no `*_log`). Never add one, not even `<x remove="1"/>`: without a base
///   config to merge into, an empty section would ENABLE that log.
///
/// Net (idle, scratch dir): threads 125 + a 3-thread watchdog → 80, the 32 MB
/// watchdog process gone (see `CLICKHOUSE_WATCHDOG_ENABLE` at spawn), CPU
/// 0.7–0.8 % → 0.5–0.6 %.
///
/// Perf wave (U7a): the `MemoryWorker` wakes every 10 s instead of 1 s (it
/// only refreshes the jemalloc RSS figure the 1 GiB cap reads), the IO /
/// parts-loading / parts-cleaning / table-loader pools are capped at a couple
/// of threads (a few MB of data never needs more), and the merge selector
/// sleeps 30 s backing off to 5 min instead of polling every few seconds —
/// with ~1 insert per 15 s there is never a merge to pick sooner.
///
/// Perf wave 2 (R1c): `background_pool_size` 16 → 4 (merges + mutations;
/// × the concurrency ratio 2 = 8 slots), PAIRED with the MergeTree
/// `number_of_free_entries_in_pool_*` thresholds lowered to 2 — the defaults
/// (8 / 20 / 25) exceed a 4-thread pool and MergeTree would refuse to attach
/// the tables. Measured on a scratch dir with the bundled build (attach,
/// `ALTER … DELETE` mutation, `OPTIMIZE FINAL`, restart re-attach all pass):
/// idle threads 70 → 58, idle CPU 0.47 % → 0.40 %, restart to `/ping` ~0.5 s.
/// Idle-stop ([`ClickHouse::maybe_park`]) takes it to 0 when nothing reads.
fn write_server_config(data_dir: &Path, port: u16) -> Result<PathBuf> {
    let store_bytes = store_disk_bytes_bounded(data_dir);
    write_server_config_with_store_bytes(data_dir, port, store_bytes)
}

fn write_server_config_with_store_bytes(
    data_dir: &Path,
    port: u16,
    store_bytes: u64,
) -> Result<PathBuf> {
    // A relative (or empty) dir resolves against the test process's cwd —
    // the crate directory — and leaked `server/config.xml` into the source
    // tree on every run. Every fixture must own a temp dir.
    #[cfg(test)]
    assert!(
        data_dir.is_absolute(),
        "test fixture resolved a relative ClickHouse data dir: {data_dir:?}"
    );
    let server_dir = data_dir.join("server");
    std::fs::create_dir_all(&server_dir)
        .map_err(|e| Error::Internal(format!("create server dir: {e}")))?;
    std::fs::create_dir_all(data_dir.join("tmp"))
        .map_err(|e| Error::Internal(format!("create tmp dir: {e}")))?;
    let path = xml_escape(&format!("{}/", data_dir.to_string_lossy()));
    let tmp = xml_escape(&format!("{}/tmp/", data_dir.to_string_lossy()));
    let max_server_memory_usage = adaptive_max_server_memory_usage(store_bytes);
    // Console-only logging: Poco's FileChannel never recovers from ENOSPC —
    // once the disk filled, every log call threw from
    // RotateBySizeStrategy::mustRotate and the two AsyncLogger threads spun at
    // ~2 cores until restart, even after space was freed. The console goes to
    // a capped file the daemon owns (`server_log`), so a failed start can say
    // why; server failures still surface to the daemon as query errors.
    //
    // `disable_internal_dns_cache`: a loopback-only single node never resolves a
    // peer, yet with the cache on the server resolves its OWN hostname at boot
    // and again from a 15 s updater task that shutdown waits on. When the Mac's
    // `<name>.local` doesn't resolve (mDNS off/blocked, sandboxes) each lookup
    // sits out a 5 s timeout: measured 5.5 s to the first /ping and 4.9 s to
    // exit on SIGTERM, vs 0.6 s / 0.2 s with the cache off.
    let xml = format!(
        "<clickhouse>\n\
         <logger><level>error</level><console>1</console></logger>\n\
         <http_port>{port}</http_port>\n\
         <listen_host>127.0.0.1</listen_host>\n\
         <disable_internal_dns_cache>1</disable_internal_dns_cache>\n\
         <path>{path}</path>\n\
         <tmp_path>{tmp}</tmp_path>\n\
         <mark_cache_size>16777216</mark_cache_size>\n\
         <uncompressed_cache_size>16777216</uncompressed_cache_size>\n\
         <max_server_memory_usage_to_ram_ratio>0.3</max_server_memory_usage_to_ram_ratio>\n\
         <max_server_memory_usage>{max_server_memory_usage}</max_server_memory_usage>\n\
         <max_thread_pool_free_size>4</max_thread_pool_free_size>\n\
         <background_schedule_pool_size>4</background_schedule_pool_size>\n\
         <background_common_pool_size>2</background_common_pool_size>\n\
         <background_move_pool_size>1</background_move_pool_size>\n\
         <background_fetches_pool_size>1</background_fetches_pool_size>\n\
         <memory_worker_period_ms>10000</memory_worker_period_ms>\n\
         <memory_worker_use_cgroup>0</memory_worker_use_cgroup>\n\
         <max_io_thread_pool_size>8</max_io_thread_pool_size>\n\
         <max_io_thread_pool_free_size>0</max_io_thread_pool_free_size>\n\
         <max_active_parts_loading_thread_pool_size>2</max_active_parts_loading_thread_pool_size>\n\
         <max_outdated_parts_loading_thread_pool_size>2</max_outdated_parts_loading_thread_pool_size>\n\
         <max_parts_cleaning_thread_pool_size>2</max_parts_cleaning_thread_pool_size>\n\
         <tables_loader_foreground_pool_size>2</tables_loader_foreground_pool_size>\n\
         <tables_loader_background_pool_size>2</tables_loader_background_pool_size>\n\
         <background_pool_size>4</background_pool_size>\n\
         <background_merges_mutations_concurrency_ratio>2</background_merges_mutations_concurrency_ratio>\n\
         <merge_tree><primary_key_lazy_load>1</primary_key_lazy_load>\
<max_bytes_to_merge_at_max_space_in_pool>134217728</max_bytes_to_merge_at_max_space_in_pool>\
<merge_selecting_sleep_ms>30000</merge_selecting_sleep_ms>\
<max_merge_selecting_sleep_ms>300000</max_merge_selecting_sleep_ms>\
<number_of_free_entries_in_pool_to_execute_mutation>2</number_of_free_entries_in_pool_to_execute_mutation>\
<number_of_free_entries_in_pool_to_lower_max_size_of_merge>2</number_of_free_entries_in_pool_to_lower_max_size_of_merge>\
<number_of_free_entries_in_pool_to_execute_optimize_entire_partition>2</number_of_free_entries_in_pool_to_execute_optimize_entire_partition>\
</merge_tree>\n\
         <compiled_expression_cache_size>1048576</compiled_expression_cache_size>\n\
         <background_message_broker_schedule_pool_size>2</background_message_broker_schedule_pool_size>\n\
         <background_distributed_schedule_pool_size>2</background_distributed_schedule_pool_size>\n\
         <background_buffer_flush_schedule_pool_size>2</background_buffer_flush_schedule_pool_size>\n\
         <asynchronous_metrics_update_period_s>60</asynchronous_metrics_update_period_s>\n\
         <users><default><password/><networks><ip>127.0.0.1</ip></networks>\
         <profile>default</profile><quota>default</quota></default></users>\n\
         <profiles><default><compile_expressions>0</compile_expressions><max_threads>2</max_threads>\
<max_final_threads>2</max_final_threads>\
<do_not_merge_across_partitions_select_final>1</do_not_merge_across_partitions_select_final>\
<optimize_aggregation_in_order>1</optimize_aggregation_in_order>\
<max_bytes_before_external_group_by>134217728</max_bytes_before_external_group_by>\
<max_bytes_before_external_sort>134217728</max_bytes_before_external_sort>\
<max_memory_usage>536870912</max_memory_usage></default></profiles><quotas><default/></quotas>\n\
         </clickhouse>\n"
    );
    let cfg = server_dir.join("config.xml");
    std::fs::write(&cfg, xml).map_err(|e| Error::Internal(format!("write config: {e}")))?;
    Ok(cfg)
}

/// A fresh, absolute, process-temp data dir for a fixture handle (a wake
/// writes `server/config.xml` under it before the empty binary fails).
#[cfg(test)]
pub(crate) fn test_data_dir() -> PathBuf {
    tempfile::Builder::new()
        .prefix("otto-ch-fixture-")
        .tempdir()
        .expect("fixture temp dir")
        .keep()
}

/// `clickhouse local` creates the default database as a symlink under
/// `metadata/default` but writes no `metadata/default.sql`; `clickhouse server`
/// requires that ATTACH file (else "Data directory for default database exists,
/// but metadata file does not", Code 48). Synthesize it from the symlink's UUID.
/// No-op for a fresh dir (server creates the default DB itself) or an
/// already-adopted dir.
fn ensure_default_metadata(data_dir: &Path) -> Result<()> {
    let meta = data_dir.join("metadata");
    let link = meta.join("default");
    let sql = meta.join("default.sql");
    if sql.exists() {
        return Ok(());
    }
    // Only act when there's a symlinked default DB to adopt.
    let Ok(target) = std::fs::read_link(&link) else {
        return Ok(());
    };
    let uuid = target
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("")
        .to_string();
    if uuid.len() != 36 {
        // Not a UUID-named store dir — leave it to ClickHouse.
        tracing::warn!(
            "usage: default db link target not a uuid ({uuid:?}); skipping metadata synth"
        );
        return Ok(());
    }
    let body = format!("ATTACH DATABASE _ UUID '{uuid}'\nENGINE = Atomic\n");
    std::fs::write(&sql, body).map_err(|e| Error::Internal(format!("write default.sql: {e}")))?;
    tracing::info!(
        "usage: synthesized metadata/default.sql for in-place server adoption (uuid {uuid})"
    );
    Ok(())
}

/// If a stale ClickHouse server still holds `data_dir` (unclean shutdown), stop
/// it so we can start ours. Reads the `status` file's `PID:` line and verifies
/// the process is actually a clickhouse pointed at this dir (PID-reuse-safe)
/// before signalling.
async fn reclaim_dir(data_dir: &Path) {
    let status = data_dir.join("status");
    let Ok(text) = std::fs::read_to_string(&status) else {
        return;
    };
    let Some(pid) = parse_status_pid(&text) else {
        return;
    };
    // Verify the PID is a clickhouse process referencing OUR data dir.
    let out = match Command::new("ps")
        .arg("-p")
        .arg(pid.to_string())
        .arg("-o")
        .arg("command=")
        .stdin(std::process::Stdio::null())
        .kill_on_drop(true)
        .output()
        .await
    {
        Ok(o) => o,
        Err(_) => return,
    };
    let cmd = String::from_utf8_lossy(&out.stdout);
    if !cmd_matches_data_dir(&cmd, data_dir) {
        return; // stale status file / PID reused by an unrelated process
    }
    tracing::warn!("usage: reclaiming clickhouse data dir from stale server pid {pid}");
    #[cfg(unix)]
    {
        let _ = send_signal(pid, SIGTERM);
        // Wait up to 5s for it to exit, then SIGKILL.
        for _ in 0..50 {
            if !pid_is_alive(pid) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        let _ = send_signal(pid, SIGKILL);
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

/// Verify that a `ps -o command=` line belongs to a ClickHouse server targeting
/// `data_dir` at an exact path boundary (checking both raw and canonical paths
/// so symlinks like `/var` → `/private/var` match while sibling prefixes like
/// `/tmp/ch2/server.xml` never match `/tmp/ch`).
fn cmd_matches_data_dir(cmd: &str, data_dir: &Path) -> bool {
    if !cmd.contains("clickhouse") {
        return false;
    }
    let mut candidates = Vec::new();
    let raw = data_dir.to_string_lossy().trim_end_matches('/').to_string();
    if !raw.is_empty() {
        candidates.push(raw);
    }
    if let Ok(canon) = std::fs::canonicalize(data_dir) {
        let s = canon.to_string_lossy().trim_end_matches('/').to_string();
        if !s.is_empty() && !candidates.contains(&s) {
            candidates.push(s);
        }
    }
    candidates
        .iter()
        .any(|dir| has_path_boundary_match(cmd, dir))
}

fn has_path_boundary_match(cmd: &str, dir: &str) -> bool {
    let bytes = cmd.as_bytes();
    let mut offset = 0;
    while let Some(rel) = cmd[offset..].find(dir) {
        let start = offset + rel;
        let end = start + dir.len();
        let before_ok =
            start == 0 || matches!(bytes[start - 1], b' ' | b'\t' | b'\n' | b'=' | b'"' | b'\'');
        let after_ok =
            end == bytes.len() || matches!(bytes[end], b'/' | b' ' | b'\t' | b'\n' | b'"' | b'\'');
        if before_ok && after_ok {
            return true;
        }
        offset = start + 1;
    }
    false
}

/// Parse the PID from a ClickHouse `status` file (first `PID: <n>` line).
fn parse_status_pid(text: &str) -> Option<u32> {
    for line in text.lines() {
        if let Some(rest) = line.trim().strip_prefix("PID:") {
            if let Ok(pid) = rest.trim().parse::<u32>() {
                return Some(pid);
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_wake_log_names_the_statement_on_one_short_line() {
        assert_eq!(
            wake_cause("SELECT sum(tokens)\n  FROM usage_events\n\tWHERE ts > now()"),
            "SELECT sum(tokens) FROM usage_events WHERE ts > now()"
        );
        let long = format!("SELECT {}", "x, ".repeat(200));
        let cause = wake_cause(&long);
        assert_eq!(cause.chars().count(), 101, "100 characters and an ellipsis");
        assert!(cause.ends_with('…'));
        // Multi-byte text is cut on a character boundary.
        assert_eq!(wake_cause(&"é".repeat(150)).chars().count(), 101);
        assert_eq!(
            wake_cause("INSERT INTO usage_events"),
            "INSERT INTO usage_events"
        );
    }

    #[tokio::test]
    async fn exec_rejects_truncated_success_response() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut request = vec![0; 4096];
            let n = socket.read(&mut request).await.unwrap();
            socket
                .write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\nConnection: close\r\n\r\nshort",
                )
                .await
                .unwrap();
            String::from_utf8_lossy(&request[..n]).into_owned()
        });
        let ch = ClickHouse {
            bin: PathBuf::new(),
            data_dir: test_data_dir(),
            http: reqwest::Client::new(),
            proc: Mutex::new(Proc {
                child: None,
                base_url: format!("http://{addr}"),
                parked: false,
                shut_down: false,
                inflight: 0,
                last_use: std::time::Instant::now(),
            }),
            life: tokio::sync::Mutex::new(()),
            parks: Default::default(),
            restarts: Default::default(),
            queries: Default::default(),
            rows_read: Default::default(),
            wake_hook: std::sync::OnceLock::new(),
        };
        let result = ch
            .exec("CREATE TABLE example (n UInt64) ENGINE=Memory")
            .await;
        let request = server.await.unwrap();
        assert!(
            result.is_err(),
            "a lost response body must not acknowledge a migration step"
        );
        assert!(
            request.contains("wait_end_of_query=1"),
            "exec must wait for query completion before HTTP success"
        );
    }

    #[test]
    fn server_config_logs_to_console_not_files() {
        // A file log wedges the server after ENOSPC (Poco rotation throws per
        // log call and the logger threads spin), so no <log>/<errorlog> file.
        let dir = tempfile::tempdir().unwrap();
        let cfg = write_server_config(dir.path(), 18123).unwrap();
        let xml = std::fs::read_to_string(cfg).unwrap();
        assert!(xml.contains("<console>1</console>"), "{xml}");
        assert!(
            !xml.contains("<log>") && !xml.contains("<errorlog>"),
            "{xml}"
        );
    }

    #[test]
    fn split_statements_basic() {
        let s = split_statements("CREATE TABLE a (x Int);\n  ALTER TABLE a ADD COLUMN y Int; \n");
        assert_eq!(s.len(), 2);
        assert!(s[0].starts_with("CREATE TABLE a"));
        assert!(s[1].starts_with("ALTER TABLE a"));
        assert!(split_statements("  ;; \n ;").is_empty());
    }

    #[test]
    fn split_statements_ignores_semicolon_in_line_comment() {
        // The real schema has `-- … (B1); nullable …` — the `;` is INSIDE a comment
        // and must NOT split the CREATE TABLE.
        let sql = "CREATE TABLE t (\n  a Int,\n  -- note (B1); still one statement\n  b Int\n) ENGINE=MergeTree ORDER BY a;\nALTER TABLE t ADD COLUMN c Int;";
        let s = split_statements(sql);
        assert_eq!(s.len(), 2, "comment semicolon must not split: {s:?}");
        assert!(s[0].contains("CREATE TABLE t") && s[0].contains("b Int"));
        assert!(s[1].starts_with("ALTER TABLE t"));
    }

    #[test]
    fn urlencode_reserved() {
        assert_eq!(
            urlencode("INSERT INTO t FORMAT JSONEachRow"),
            "INSERT%20INTO%20t%20FORMAT%20JSONEachRow"
        );
        assert_eq!(urlencode("abc-_.~"), "abc-_.~");
    }

    #[test]
    fn xml_escape_specials() {
        assert_eq!(
            xml_escape("/a&b/<c>/\"d\"/'e'"),
            "/a&amp;b/&lt;c&gt;/&quot;d&quot;/&apos;e&apos;"
        );
        assert_eq!(
            xml_escape("/Users/me/Application Support/Otto"),
            "/Users/me/Application Support/Otto"
        );
    }

    #[test]
    fn parse_status_pid_works() {
        let s = "PID: 96987\nStarted at: 2026-06-26 23:42:34\nRevision: 54508\n";
        assert_eq!(parse_status_pid(s), Some(96987));
        assert_eq!(parse_status_pid("Started at: x\nRevision: 1"), None);
        assert_eq!(parse_status_pid("PID: notanumber"), None);
    }

    #[test]
    fn summary_header_read_rows() {
        assert_eq!(
            summary_read_rows(r#"{"read_rows":"244","read_bytes":"9"}"#),
            Some(244)
        );
        assert_eq!(summary_read_rows(r#"{"read_rows":7}"#), Some(7));
        assert_eq!(summary_read_rows("nope"), None);
    }

    #[test]
    fn config_xml_well_formed_and_escaped() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = write_server_config(dir.path(), 18999).unwrap();
        let xml = std::fs::read_to_string(&cfg).unwrap();
        assert!(xml.contains("<http_port>18999</http_port>"));
        assert!(xml.contains("<listen_host>127.0.0.1</listen_host>"));
        // No 5 s self-hostname DNS stall at boot / shutdown.
        assert!(xml.contains("<disable_internal_dns_cache>1</disable_internal_dns_cache>"));
        assert!(xml.contains("max_server_memory_usage_to_ram_ratio"));
        assert!(xml.contains("<max_server_memory_usage>1073741824</max_server_memory_usage>"));
        assert!(xml.contains("<mark_cache_size>16777216</mark_cache_size>"));
        assert!(xml.contains("<uncompressed_cache_size>16777216</uncompressed_cache_size>"));
        assert!(xml.contains("<primary_key_lazy_load>1</primary_key_lazy_load>"));
        assert!(xml.contains(
            "<max_bytes_to_merge_at_max_space_in_pool>134217728</max_bytes_to_merge_at_max_space_in_pool>"
        ));
        assert!(xml.contains("<compile_expressions>0</compile_expressions>"));
        assert!(xml.contains("<max_threads>2</max_threads>"));
        assert!(xml.contains("<max_final_threads>2</max_final_threads>"));
        assert!(xml.contains(
            "<do_not_merge_across_partitions_select_final>1</do_not_merge_across_partitions_select_final>"
        ));
        assert!(xml.contains("<optimize_aggregation_in_order>1</optimize_aggregation_in_order>"));
        assert!(xml.contains(
            "<max_bytes_before_external_group_by>134217728</max_bytes_before_external_group_by>"
        ));
        assert!(xml.contains(
            "<max_bytes_before_external_sort>134217728</max_bytes_before_external_sort>"
        ));
        assert!(xml.contains("<max_memory_usage>536870912</max_memory_usage>"));
        // S12-304: the server cap tracks the server's OWN RSS, not its cgroup's.
        assert!(xml.contains("<memory_worker_use_cgroup>0</memory_worker_use_cgroup>"));
        assert!(xml.contains("<background_schedule_pool_size>4</background_schedule_pool_size>"));
        // The merge pool is lowered ONLY with every MergeTree free-entry
        // threshold below it (else tables refuse to attach).
        assert!(xml.contains("<background_pool_size>4</background_pool_size>"));
        for t in [
            "number_of_free_entries_in_pool_to_execute_mutation",
            "number_of_free_entries_in_pool_to_lower_max_size_of_merge",
            "number_of_free_entries_in_pool_to_execute_optimize_entire_partition",
        ] {
            assert!(
                xml.contains(&format!("<{t}>2</{t}>")),
                "{t} must pair the pool"
            );
        }
        // No system log section at all: in a standalone config even an empty
        // (or `remove="1"`) one would enable that log.
        for tag in xml
            .split('<')
            .filter_map(|t| t.split(['>', ' ', '/']).next())
        {
            assert!(
                !tag.ends_with("_log"),
                "system log section <{tag}> must not be declared"
            );
        }
        // path is present + the server/tmp dirs were created
        assert!(dir.path().join("server").is_dir());
        assert!(dir.path().join("tmp").is_dir());
    }

    #[test]
    fn ensure_default_metadata_synthesizes_from_symlink() {
        let dir = tempfile::tempdir().unwrap();
        let meta = dir.path().join("metadata");
        let store = dir
            .path()
            .join("store/125/12529a29-611a-4836-91b1-4d7b8c8863fd");
        std::fs::create_dir_all(&store).unwrap();
        std::fs::create_dir_all(&meta).unwrap();
        std::os::unix::fs::symlink(&store, meta.join("default")).unwrap();
        ensure_default_metadata(dir.path()).unwrap();
        let sql = std::fs::read_to_string(meta.join("default.sql")).unwrap();
        assert!(sql.contains("ATTACH DATABASE _ UUID '12529a29-611a-4836-91b1-4d7b8c8863fd'"));
        assert!(sql.contains("ENGINE = Atomic"));
    }

    #[test]
    fn ensure_default_metadata_noop_for_fresh_dir() {
        let dir = tempfile::tempdir().unwrap();
        // no metadata/default symlink → no-op, no file written
        ensure_default_metadata(dir.path()).unwrap();
        assert!(!dir.path().join("metadata/default.sql").exists());
    }

    #[test]
    fn free_port_is_loopback() {
        let p = free_loopback_port().unwrap();
        assert!(p > 0);
    }

    /// A server that accepts `/ping` and never answers must not hold
    /// `wait_ping` past its deadline (it used to wait on the response forever
    /// while the engine's reinit lock was held).
    #[tokio::test]
    async fn wait_ping_gives_up_at_its_deadline_on_a_silent_server() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let _silent = tokio::spawn(async move {
            let mut held = Vec::new();
            while let Ok((socket, _)) = listener.accept().await {
                held.push(socket); // accept, read nothing, answer nothing
            }
        });
        let mut child = Command::new("sleep")
            .arg("30")
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let started = std::time::Instant::now();
        let ok = wait_ping(
            &reqwest::Client::new(),
            &format!("http://{addr}"),
            &mut child,
            Duration::from_millis(800),
        )
        .await;
        assert!(!ok);
        assert!(
            started.elapsed() < Duration::from_secs(3),
            "wait_ping overran its deadline: {:?}",
            started.elapsed()
        );
    }

    #[tokio::test]
    async fn shutdown_prevents_subsequent_unpark_or_requests() {
        let ch = std::sync::Arc::new(ClickHouse::for_tests("http://127.0.0.1:1", true));
        assert!(
            ch.server_alive(),
            "parked server counts as alive before shutdown"
        );
        ch.shutdown().await;
        assert!(!ch.server_alive(), "shut-down server must not report alive");
        assert!(
            ch.try_keep_awake_background().is_none(),
            "background lease must fail after shutdown"
        );
        let err = ch.unpark("test").await.unwrap_err();
        assert!(err.to_string().contains("shut down"), "{err}");
        let err = ch.wake_background().await.err().unwrap();
        assert!(err.to_string().contains("shut down"), "{err}");
        let err = ch.query_rows("SELECT 1").await.unwrap_err();
        assert!(err.to_string().contains("shut down"), "{err}");
        let err = ch
            .insert_ndjson_background("t", "{\"a\":1}\n")
            .await
            .unwrap_err();
        assert!(err.to_string().contains("shut down"), "{err}");
    }

    #[test]
    fn reclaim_dir_matches_exact_path_boundary_not_substring() {
        let dir = Path::new("/tmp/otto/ch");
        // Exact matches: --config-file=<dir>/server.xml and --path <dir>
        assert!(cmd_matches_data_dir(
            "/opt/homebrew/bin/clickhouse server --config-file=/tmp/otto/ch/server.xml",
            dir
        ));
        assert!(cmd_matches_data_dir(
            "clickhouse server --path /tmp/otto/ch",
            dir
        ));
        // Sibling prefix must NOT match (previously matched via substring .contains)
        assert!(!cmd_matches_data_dir(
            "/opt/homebrew/bin/clickhouse server --config-file=/tmp/otto/ch2/server.xml",
            dir
        ));
        assert!(!cmd_matches_data_dir(
            "/opt/homebrew/bin/clickhouse server --config-file=/tmp/otto/ch-backup/server.xml",
            dir
        ));
        // Suffix under another root must NOT match
        assert!(!cmd_matches_data_dir(
            "/opt/homebrew/bin/clickhouse server --config-file=/other/tmp/otto/ch/server.xml",
            dir
        ));
        // Non-clickhouse process must NOT match
        assert!(!cmd_matches_data_dir("python3 /tmp/otto/ch/script.py", dir));
    }

    #[test]
    fn adaptive_server_memory_config_scales_with_store_size() {
        let dir = tempfile::tempdir().unwrap();
        // Floor: empty / <= 256 MiB gets 1 GiB.
        assert_eq!(adaptive_max_server_memory_usage(0), CH_MEM_FLOOR);
        assert_eq!(
            adaptive_max_server_memory_usage(CH_STORE_MEDIUM_THRESHOLD),
            CH_MEM_FLOOR
        );
        // > 256 MiB gets 1.5 GiB.
        assert_eq!(
            adaptive_max_server_memory_usage(CH_STORE_MEDIUM_THRESHOLD + 1),
            CH_MEM_MEDIUM
        );
        assert_eq!(
            adaptive_max_server_memory_usage(CH_STORE_LARGE_THRESHOLD),
            CH_MEM_MEDIUM
        );
        // > 1 GiB (e.g. 1.5 GiB shared store) gets 2 GiB.
        assert_eq!(
            adaptive_max_server_memory_usage(CH_STORE_LARGE_THRESHOLD + 1),
            CH_MEM_LARGE
        );

        let cfg_med =
            write_server_config_with_store_bytes(dir.path(), 19001, 512 * 1024 * 1024).unwrap();
        let xml_med = std::fs::read_to_string(cfg_med).unwrap();
        assert!(xml_med.contains("<max_server_memory_usage>1610612736</max_server_memory_usage>"));
        assert!(xml_med.contains(
            "<max_server_memory_usage_to_ram_ratio>0.3</max_server_memory_usage_to_ram_ratio>"
        ));

        let cfg_large =
            write_server_config_with_store_bytes(dir.path(), 19002, 1_600_000_000).unwrap();
        let xml_large = std::fs::read_to_string(cfg_large).unwrap();
        assert!(xml_large.contains("<max_server_memory_usage>2147483648</max_server_memory_usage>"));
        assert!(xml_large.contains("<primary_key_lazy_load>1</primary_key_lazy_load>"));
        assert!(xml_large.contains(
            "<do_not_merge_across_partitions_select_final>1</do_not_merge_across_partitions_select_final>"
        ));
        assert!(xml_large.contains(
            "<max_bytes_before_external_group_by>134217728</max_bytes_before_external_group_by>"
        ));
        assert!(xml_large.contains(
            "<max_bytes_before_external_sort>134217728</max_bytes_before_external_sort>"
        ));
    }

    #[test]
    fn store_disk_bytes_bounded_counts_store_files_and_skips_symlinks() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(store_disk_bytes_bounded(dir.path()), 0);
        let part = dir.path().join("store/abc/table-uuid/part_1");
        std::fs::create_dir_all(&part).unwrap();
        std::fs::write(part.join("data.bin"), vec![0u8; 4096]).unwrap();
        std::fs::write(part.join("primary.idx"), vec![0u8; 1024]).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(part.join("data.bin"), part.join("link.bin")).unwrap();
        assert_eq!(store_disk_bytes_bounded(dir.path()), 5120);
    }

    #[test]
    fn parse_typed_rows_decodes_directly_from_bytes() {
        #[derive(Debug, PartialEq, serde::Deserialize)]
        struct Row {
            name: String,
            n: u64,
        }
        let body = b"\r\n{\"name\":\"alpha\",\"n\":1}\r\n  \n{\"name\":\"caf\xC3\xA9\",\"n\":2}\n";
        let rows: Vec<Row> = parse_typed_rows(body).unwrap();
        assert_eq!(
            rows,
            vec![
                Row {
                    name: "alpha".into(),
                    n: 1
                },
                Row {
                    name: "café".into(),
                    n: 2
                },
            ]
        );
    }

    #[test]
    fn clickhouse_proc_lock_recovers_after_poison_and_decrements_inflight() {
        let ch = std::sync::Arc::new(ClickHouse {
            bin: PathBuf::from("/bin/false"),
            data_dir: PathBuf::from("/tmp"),
            http: reqwest::Client::new(),
            proc: Mutex::new(Proc {
                child: None,
                base_url: "http://127.0.0.1:0".into(),
                parked: true,
                shut_down: false,
                inflight: 1,
                last_use: std::time::Instant::now(),
            }),
            life: tokio::sync::Mutex::new(()),
            parks: Default::default(),
            restarts: Default::default(),
            queries: Default::default(),
            rows_read: Default::default(),
            wake_hook: std::sync::OnceLock::new(),
        });
        let poison = ch.clone();
        let _ = std::thread::spawn(move || {
            let _guard = poison.proc.lock().unwrap();
            panic!("intentional poison");
        })
        .join();
        assert!(ch.is_parked());
        assert!(ch.server_alive());
        assert_eq!(ch.server_pid(), None);
        {
            let _busy = Busy {
                ch: &ch,
                stamp: false,
            };
        }
        assert_eq!(ch.lock_proc().inflight, 0);
    }
}
