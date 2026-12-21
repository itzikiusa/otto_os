//! Managed, pinned upstream Collector; no external OTLP destinations.
use crate::TelemetryConfig;
use anyhow::{bail, Context, Result};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::{
    path::{Path, PathBuf},
    process::Stdio,
    sync::{Arc, OnceLock},
    time::{Duration, Instant},
};
use sysinfo::{
    Pid, Process, ProcessRefreshKind, ProcessStatus, ProcessesToUpdate, Signal, System, Uid,
    UpdateKind,
};
use tokio::{
    io::AsyncWriteExt,
    process::{Child, Command},
};
pub const VERSION: &str = "0.162.0";
/// The collector's own stderr (export failures, rejected batches). Rotated
/// at each start (bounded across many short flush runs) and, while the
/// collector lives, every [`LOG_CHECK_EVERY`] by copy-truncate.
const LOG_LIMIT: u64 = 1024 * 1024;
/// How often a running collector's log is checked against [`LOG_LIMIT`]. The
/// collector lives as long as the daemon (days), and an exporter failing in a
/// loop logs every batch — a check only at spawn left that growth unbounded.
const LOG_CHECK_EVERY: Duration = Duration::from_secs(600);
/// Upper bound on extracting the downloaded collector archive.
const TAR_EXTRACT_TIMEOUT: Duration = Duration::from_secs(120);
/// Go heap soft limit, kept below the memory_limiter hard limit (192 MiB) so
/// the runtime collects before the limiter starts refusing data.
const GOMEMLIMIT: &str = "160MiB";
pub(crate) struct OwnerLock(std::fs::File);

impl Drop for OwnerLock {
    fn drop(&mut self) {
        // Explicit `LOCK_UN` releases the BSD `flock` immediately even if a
        // concurrent thread's `fork`/`posix_spawn` briefly bumped the kernel
        // `fileglob` refcount on this `O_CLOEXEC` descriptor before `execve`.
        let _ = self.0.unlock();
    }
}

/// Pooled loopback-only HTTP client for local collector readiness probes
/// (`127.0.0.1`, `no_proxy`, 1s timeout). Isolated from the external archive
/// download client.
fn readiness_client() -> Result<&'static reqwest::Client> {
    static CLIENT: OnceLock<std::result::Result<reqwest::Client, String>> = OnceLock::new();
    CLIENT
        .get_or_init(|| {
            reqwest::Client::builder()
                .no_proxy()
                .timeout(Duration::from_secs(1))
                .build()
                .map_err(|e| format!("build collector readiness client: {e}"))
        })
        .as_ref()
        .map_err(|e| anyhow::anyhow!("{e}"))
}

/// Pooled external HTTP client for downloading pinned collector release
/// archives (300s timeout). Kept strictly separate from the loopback readiness
/// client.
fn download_client() -> Result<&'static reqwest::Client> {
    static CLIENT: OnceLock<std::result::Result<reqwest::Client, String>> = OnceLock::new();
    CLIENT
        .get_or_init(|| {
            reqwest::Client::builder()
                .timeout(Duration::from_secs(300))
                .build()
                .map_err(|e| format!("build collector download client: {e}"))
        })
        .as_ref()
        .map_err(|e| anyhow::anyhow!("{e}"))
}

pub(crate) struct Collector {
    child: Child,
    sampled: Option<crate::resource::CollectorRegistration>,
    _owner_lock: Option<Arc<OwnerLock>>,
    /// Periodic copy-truncate of `collector.log`; aborted when dropped.
    _log_rotator: Option<LogRotator>,
    pub endpoint: String,
    pub health: String,
    /// Loopback Prometheus endpoint for the collector's own metrics.
    pub metrics: String,
}
/// Exporter health scraped from the collector's internal metrics.
#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub(crate) struct ExporterStats {
    /// Records the exporters gave up on (after retries) since this start.
    pub send_failed: u64,
    /// Records still waiting in the exporters' sending queues.
    pub queue_size: u64,
    /// Spans, log records, and metric points the exporters wrote / gave up on
    /// (S9-307): a batch a consumer took off the queue and is still retrying
    /// is in NEITHER the queue nor these counters, so only `sent + failed >=
    /// accepted` proves every accepted record was settled.
    pub sent_spans: u64,
    pub failed_spans: u64,
    pub sent_logs: u64,
    pub failed_logs: u64,
    pub sent_metrics: u64,
    pub failed_metrics: u64,
}
/// Sum the exporter counters out of a Prometheus text exposition. Unknown
/// lines and malformed values are ignored, never treated as zero failures.
pub(crate) fn parse_exporter_stats(text: &str) -> Option<ExporterStats> {
    let mut stats = ExporterStats::default();
    let mut seen = false;
    for line in text.lines() {
        if line.starts_with('#') {
            continue;
        }
        let name = line.split(['{', ' ']).next().unwrap_or_default();
        let Some(value) = line
            .rsplit(' ')
            .next()
            .and_then(|v| v.parse::<f64>().ok())
            .filter(|v| v.is_finite() && *v >= 0.0)
        else {
            continue;
        };
        if name.starts_with("otelcol_exporter_send_failed_") {
            stats.send_failed += value as u64;
            if name.starts_with("otelcol_exporter_send_failed_spans") {
                stats.failed_spans += value as u64;
            } else if name.starts_with("otelcol_exporter_send_failed_log_records") {
                stats.failed_logs += value as u64;
            } else if name.starts_with("otelcol_exporter_send_failed_metric_points") {
                stats.failed_metrics += value as u64;
            }
            seen = true;
        } else if name.starts_with("otelcol_exporter_sent_spans") {
            stats.sent_spans += value as u64;
            seen = true;
        } else if name.starts_with("otelcol_exporter_sent_log_records") {
            stats.sent_logs += value as u64;
            seen = true;
        } else if name.starts_with("otelcol_exporter_sent_metric_points") {
            stats.sent_metrics += value as u64;
            seen = true;
        } else if name == "otelcol_exporter_queue_size" {
            stats.queue_size += value as u64;
            seen = true;
        }
    }
    seen.then_some(stats)
}
impl Collector {
    pub fn alive(&mut self) -> bool {
        let alive = matches!(self.child.try_wait(), Ok(None));
        if !alive {
            self.sampled.take();
        }
        alive
    }
    /// `None` when the metrics endpoint is unreachable or exposes no exporter
    /// series yet (they appear after the first export attempt).
    pub async fn exporter_stats(&self, client: &reqwest::Client) -> Option<ExporterStats> {
        const MAX_METRICS_BYTES: usize = 4 * 1024 * 1024;
        let mut resp = client
            .get(&self.metrics)
            .send()
            .await
            .ok()?
            .error_for_status()
            .ok()?;
        if resp
            .content_length()
            .is_some_and(|n| n > MAX_METRICS_BYTES as u64)
        {
            return None;
        }
        let mut buf = Vec::with_capacity(
            resp.content_length()
                .map(|n| n.min(256 * 1024) as usize)
                .unwrap_or(0),
        );
        while let Some(chunk) = resp.chunk().await.ok()? {
            if buf.len().saturating_add(chunk.len()) > MAX_METRICS_BYTES {
                return None;
            }
            buf.extend_from_slice(&chunk);
        }
        let text = String::from_utf8_lossy(&buf);
        parse_exporter_stats(&text)
    }
    /// SIGTERM first so the collector drains its sending queue into
    /// ClickHouse, then SIGKILL after a bounded wait. The child is not yet
    /// reaped, so its pid cannot have been reused.
    pub async fn stop(&mut self) {
        if let Some(pid) = self.child.id().filter(|_| self.alive()) {
            let pid = Pid::from_u32(pid);
            // No process table (sysinfo 0.40 `System::new` is fallible): skip
            // the graceful SIGTERM, the kill below still stops the child.
            let termed = System::new().is_ok_and(|mut system| {
                system.refresh_processes_specifics(
                    ProcessesToUpdate::Some(&[pid]),
                    true,
                    ProcessRefreshKind::nothing(),
                );
                system
                    .process(pid)
                    .and_then(|p| p.kill_with(Signal::Term))
                    .unwrap_or(false)
            });
            if termed {
                let _ = tokio::time::timeout(Duration::from_secs(5), self.child.wait()).await;
            }
        }
        let _ = self.child.kill().await;
        let _ = self.child.wait().await;
        self.sampled.take();
        self._owner_lock.take();
    }
    /// `recover`: run the orphan/live-owner process scans (4 whole-machine
    /// `sysinfo` scans). The service passes it only until one recovery has
    /// succeeded (S9-04): afterwards every collector it starts is its own
    /// `kill_on_drop` child, and the owner lock already excludes a concurrent
    /// owner for as long as its collector runs.
    pub async fn start(
        dir: &Path,
        clickhouse: &str,
        config: &TelemetryConfig,
        recover: bool,
        create_schema: bool,
        sampled_process: crate::resource::CollectorProcess,
    ) -> Result<Self> {
        // A previous daemon may have died without running Child::drop. Never
        // rewrite a live owner's config or start a second exporter beside it.
        tokio::fs::create_dir_all(dir).await?;
        // OTTO_DATA_DIR may be relative. Every persisted/spawned path must use
        // the same absolute identity so a subsequent daemon can recover it.
        let absolute_dir = tokio::fs::canonicalize(dir)
            .await
            .context("resolve telemetry directory")?;
        let dir = absolute_dir.as_path();
        let owner_lock = acquire_owner_lock(dir).await?;
        if recover {
            recover_unlocked(dir, owner_lock.clone()).await?;
        }
        // Reserve disk headroom for otto.db WAL and drafts before downloading
        // or starting the collector sidecar (OT-38.03).
        let headroom_dir = dir.to_path_buf();
        tokio::task::spawn_blocking(move || {
            crate::headroom::DiskHeadroomGuard::for_critical_state(headroom_dir)
                .check(crate::headroom::FLUSH_WRITE_BYTES)
        })
        .await
        .context("disk headroom check worker panicked")??;
        let bin = install(dir).await?;
        if recover {
            recover_unlocked(dir, owner_lock.clone()).await?;
        }
        let (health_port, metrics_port, port) = three_ports()?;
        let endpoint = format!("http://127.0.0.1:{port}");
        let mut exporters = serde_json::Map::new();
        for (signal, days) in [
            ("traces", config.traces_days),
            ("logs", config.logs_days),
            // Raw metric tables only feed the 1-minute rollup (`resource_minutes`),
            // which retains `config.metrics_days`; cap raw gauge retention at 1 day.
            ("metrics", 1),
        ] {
            exporters.insert(format!("clickhouse/{signal}"),json!({
                "endpoint":clickhouse,"database":"otto_telemetry","create_schema":create_schema,
                // The daemon hands over minutes of buffered records at once;
                // server-side async inserts + compact flush timeout keep drain fast.
                "ttl":format!("{}h",days*24),"async_insert":true,"compress":"none","timeout":"5s",
                "connection_params":{"max_open_conns":"2","max_idle_conns":"1"},
                "sending_queue":{"enabled":true,"num_consumers":1,"queue_size":16384,"sizer":"items","batch":{"min_size":512,"max_size":8192,"flush_timeout":"1s","sizer":"items"}},
                // Retries must give up well before the daemon's drain deadline (S9-03):
                // batch flush (1 s) + retries (≤ 6 s) + one 5 s attempt = 12 s,
                // leaving DRAIN_DEADLINE (25 s) ample margin for the final
                // failure to reach the counters the drain polls (S9-307);
                // anything left is reported, not lost silently.
                "retry_on_failure":{"enabled":true,"initial_interval":"1s","max_interval":"4s","max_elapsed_time":"6s"}
            }));
        }
        let config = json!({
            "receivers":{"otlp":{"protocols":{"http":{"endpoint":format!("127.0.0.1:{port}"),"max_request_body_size":1048576}}}},
            "processors":{"memory_limiter":{"check_interval":"1s","limit_mib":192,"spike_limit_mib":32}},
            "exporters":exporters,
            "extensions":{"health_check":{"endpoint":format!("127.0.0.1:{health_port}")}},
            "service":{"extensions":["health_check"],"telemetry":{"logs":{"level":"warn","encoding":"json"},"metrics":{"level":"normal","readers":[{"pull":{"exporter":{"prometheus":{"host":"127.0.0.1","port":metrics_port}}}}]}},"pipelines":{
                "traces":{"receivers":["otlp"],"processors":["memory_limiter"],"exporters":["clickhouse/traces"]},
                "logs":{"receivers":["otlp"],"processors":["memory_limiter"],"exporters":["clickhouse/logs"]},
                "metrics":{"receivers":["otlp"],"processors":["memory_limiter"],"exporters":["clickhouse/metrics"]}
            }}
        });
        let path = dir.join("collector.json");
        let bytes = serde_json::to_vec(&config)?;
        write_atomic_async(&path, &bytes).await?;
        let log = open_log(dir).await?;
        let child = Command::new(bin)
            .arg("--config")
            .arg(path)
            .env("GOMAXPROCS", "2")
            .env("GOMEMLIMIT", GOMEMLIMIT)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(log)
            .kill_on_drop(true)
            .spawn()
            .context("start telemetry collector")?;
        let sampled = crate::resource::CollectorRegistration::new(sampled_process, child.id());
        let mut collector = Self {
            child,
            sampled: Some(sampled),
            _owner_lock: Some(owner_lock),
            _log_rotator: Some(LogRotator::spawn(dir.join("collector.log"), LOG_LIMIT)),
            endpoint,
            health: format!("http://127.0.0.1:{health_port}"),
            metrics: format!("http://127.0.0.1:{metrics_port}/metrics"),
        };
        let client = readiness_client()?;
        for _ in 0..60 {
            if !collector.alive() {
                bail!("collector exited before readiness; verify the local ClickHouse engine is available");
            }
            if client
                .get(&collector.health)
                .send()
                .await
                .is_ok_and(|r| r.status().is_success())
            {
                return Ok(collector);
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
        collector.stop().await;
        bail!("collector readiness timed out")
    }
}
/// Write `bytes` atomically to `path` via a unique sibling temp file opened
/// with `create_new(true)` + mode `0o600` (symlink-safe, zero `0o666` race
/// window), `sync_all`, and `rename`, executed in a single `spawn_blocking` hop.
pub(crate) async fn write_atomic_async(path: &Path, bytes: &[u8]) -> Result<()> {
    let path = path.to_path_buf();
    let owned = bytes.to_vec();
    tokio::task::spawn_blocking(move || write_atomic_sync(&path, &owned))
        .await
        .context("atomic write worker panicked")?
}

fn write_atomic_sync(path: &Path, bytes: &[u8]) -> Result<()> {
    use std::io::Write;
    use std::sync::atomic::{AtomicU64, Ordering};

    static SEQ: AtomicU64 = AtomicU64::new(0);
    let parent = path
        .parent()
        .ok_or_else(|| anyhow::anyhow!("atomic write: {} has no parent dir", path.display()))?;
    let name = path
        .file_name()
        .ok_or_else(|| anyhow::anyhow!("atomic write: {} has no file name", path.display()))?
        .to_string_lossy();
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = parent.join(format!(".{name}.otto-tmp-{}-{seq}", std::process::id()));

    let open_tmp = |p: &Path| -> std::io::Result<std::fs::File> {
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        opts.open(p)
    };

    let mut file = match open_tmp(&tmp) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)
                    .with_context(|| format!("create dir {}", parent.display()))?;
            }
            open_tmp(&tmp).with_context(|| format!("create temp file {}", tmp.display()))?
        }
        Err(e) => return Err(e).with_context(|| format!("create temp file {}", tmp.display())),
    };

    let write_res = (|| -> std::io::Result<()> {
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        std::fs::rename(&tmp, path)
    })();
    if let Err(e) = write_res {
        let _ = std::fs::remove_file(&tmp);
        return Err(e).with_context(|| format!("commit {} -> {}", tmp.display(), path.display()));
    }
    Ok(())
}

/// `telemetry/collector.log`, rotated to `collector.log.1` once it exceeds
/// [`LOG_LIMIT`]; at most two bounded files ever exist.
async fn open_log(dir: &Path) -> Result<std::fs::File> {
    let path = dir.join("collector.log");
    if tokio::fs::metadata(&path)
        .await
        .is_ok_and(|m| m.len() > LOG_LIMIT)
    {
        tokio::fs::rename(&path, dir.join("collector.log.1")).await?;
    }
    tokio::task::spawn_blocking(move || {
        let mut options = std::fs::OpenOptions::new();
        options.create(true).append(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        options.open(path).context("open collector log")
    })
    .await?
}
/// Copy-truncate `path` once it passes `cap`: its contents replace
/// `<name>.1` and the live file is cut to zero IN PLACE. The child holds an
/// `O_APPEND` fd, so its next write lands at the new end (a rename would leave
/// it writing to the unlinked old file forever). Lines written between the
/// copy and the truncate can be lost — a bounded log is worth that. Returns
/// whether it rotated.
pub(crate) fn copy_truncate_if_over(path: &Path, cap: u64) -> std::io::Result<bool> {
    let len = match std::fs::metadata(path) {
        Ok(m) => m.len(),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(e),
    };
    if len <= cap {
        return Ok(false);
    }
    let mut rotated = path.as_os_str().to_owned();
    rotated.push(".1");
    std::fs::copy(path, PathBuf::from(rotated))?;
    std::fs::OpenOptions::new()
        .write(true)
        .open(path)?
        .set_len(0)?;
    Ok(true)
}

/// A background task that copy-truncates a running sidecar's log every
/// [`LOG_CHECK_EVERY`]. Aborted on drop, so it never outlives its collector.
pub(crate) struct LogRotator(tokio::task::JoinHandle<()>);
impl LogRotator {
    fn spawn(path: PathBuf, cap: u64) -> Self {
        Self(tokio::spawn(async move {
            let mut tick = tokio::time::interval(LOG_CHECK_EVERY);
            tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            tick.tick().await; // immediate: open_log just checked at spawn
            loop {
                tick.tick().await;
                let path = path.clone();
                // Best effort: a failed check retries on the next tick.
                let _ =
                    tokio::task::spawn_blocking(move || copy_truncate_if_over(&path, cap)).await;
            }
        }))
    }
}
impl Drop for LogRotator {
    fn drop(&mut self) {
        self.0.abort();
    }
}

fn three_ports() -> Result<(u16, u16, u16)> {
    let l1 = std::net::TcpListener::bind("127.0.0.1:0")?;
    let l2 = std::net::TcpListener::bind("127.0.0.1:0")?;
    let l3 = std::net::TcpListener::bind("127.0.0.1:0")?;
    Ok((
        l1.local_addr()?.port(),
        l2.local_addr()?.port(),
        l3.local_addr()?.port(),
    ))
}
fn distribution() -> Result<(&'static str, &'static str)> {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("macos", "aarch64") => Ok((
            "darwin_arm64",
            "d5e11974d2e4adac3cc001a25137aad52f6e77ec3034ba7735cac7c219a5f97a",
        )),
        ("macos", "x86_64") => Ok((
            "darwin_amd64",
            "91a6e7a0f5e1981986c897db4535de5ba8d7fc45d4205809aecb9ebebf68c71c",
        )),
        ("linux", "x86_64") => Ok((
            "linux_amd64",
            "fcc063749f730f8c21fe29f2d340ff174f5f1c5885bd3156fb6c985a3036fcc3",
        )),
        ("linux", "aarch64") => Ok((
            "linux_arm64",
            "ecf6a917e2b53beb1703b19a84bc4e112a2fcaba549639cf6b0ba58446bfd7d2",
        )),
        _ => bail!("managed collector is unavailable on this platform"),
    }
}
/// Hashes are pinned from the matching release's per-archive SHA256 assets.
async fn install(dir: &Path) -> Result<std::path::PathBuf> {
    let (platform, checksum) = distribution()?;
    let install_dir = dir.join(format!("collector-{VERSION}"));
    tokio::fs::create_dir_all(&install_dir).await?;
    let bin = install_dir.join("otelcol-contrib");
    let stamp = install_dir.join("binary.sha256");
    if bin.is_file() && stamp.is_file() {
        let stamped = tokio::fs::read_to_string(&stamp).await?;
        // Re-hashing the 363 MB binary cost ~0.5 s per flush (S9-04): reuse
        // a digest verified in this process while the file's identity
        // (device, inode, size, mtime, ctime) is unchanged.
        let key = file_key(&bin).await;
        if key.is_some() && verified_digest(key) == Some(stamped.clone()) {
            return Ok(bin);
        }
        let path = bin.clone();
        let digest = tokio::task::spawn_blocking(move || hash_file(&path)).await??;
        if stamped == digest {
            remember_digest(key, digest);
            return Ok(bin);
        }
    }
    // Pre-check disk headroom before starting a large (~400 MiB) collector
    // archive download + extraction (OT-38.03).
    let install_guard_dir = install_dir.clone();
    tokio::task::spawn_blocking(move || {
        crate::headroom::DiskHeadroomGuard::for_critical_state(install_guard_dir)
            .check(crate::headroom::COLLECTOR_INSTALL_WRITE_BYTES)
    })
    .await
    .context("collector install disk headroom check panicked")??;
    let archive = install_dir.join("download.tar.gz");
    let client = download_client()?;
    let url = format!("https://github.com/open-telemetry/opentelemetry-collector-releases/releases/download/v{VERSION}/otelcol-contrib_{VERSION}_{platform}.tar.gz");
    download_and_extract_archive(
        client,
        &url,
        &install_dir,
        &archive,
        checksum,
        &bin,
        &stamp,
        400 * 1024 * 1024,
    )
    .await?;
    Ok(bin)
}

/// RAII cleanup that deletes `download.tar.gz` on any error or cancellation so
/// partial/corrupt archives are never left behind on disk.
struct ArchiveCleanup(Option<PathBuf>);
impl ArchiveCleanup {
    fn new(path: PathBuf) -> Self {
        Self(Some(path))
    }
    fn disarm(&mut self) {
        self.0 = None;
    }
}
impl Drop for ArchiveCleanup {
    fn drop(&mut self) {
        if let Some(path) = self.0.take() {
            let _ = std::fs::remove_file(path);
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn download_and_extract_archive(
    client: &reqwest::Client,
    url: &str,
    install_dir: &Path,
    archive: &Path,
    checksum: &str,
    bin: &Path,
    stamp: &Path,
    max_bytes: usize,
) -> Result<()> {
    let mut response = client.get(url).send().await?.error_for_status()?;
    let mut cleanup = ArchiveCleanup::new(archive.to_path_buf());
    let mut file = tokio::fs::File::create(archive).await?;
    let mut digest = Sha256::new();
    let mut bytes = 0usize;
    while let Some(chunk) = response.chunk().await? {
        bytes += chunk.len();
        if bytes > max_bytes {
            drop(file);
            bail!("collector archive exceeds download limit");
        }
        digest.update(&chunk);
        file.write_all(&chunk).await?;
    }
    file.flush().await?;
    drop(file);
    if hex::encode(digest.finalize()) != checksum {
        bail!("collector checksum mismatch; refusing to execute download");
    }
    // Extract exactly the signed distribution binary, never arbitrary archive paths.
    // Bounded + reaped: a wedged `tar` must neither hang the install forever
    // nor outlive a cancelled install future.
    let status = tokio::time::timeout(
        TAR_EXTRACT_TIMEOUT,
        Command::new("tar")
            .arg("-xzf")
            .arg(archive)
            .arg("-C")
            .arg(install_dir)
            .arg("otelcol-contrib")
            .stdin(Stdio::null())
            .kill_on_drop(true)
            .status(),
    )
    .await
    .context("collector archive extraction timed out")??;
    if !status.success() {
        bail!("collector archive extraction failed");
    }
    let path = bin.to_path_buf();
    let digest = tokio::task::spawn_blocking(move || hash_file(&path)).await??;
    write_atomic_async(stamp, digest.as_bytes()).await?;
    tokio::fs::remove_file(archive).await?;
    cleanup.disarm();
    Ok(())
}
/// Identity of an on-disk file for the verified-digest cache. `ctime` cannot
/// be set by user code, so an in-place rewrite never matches a stale entry.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct FileKey([i64; 7]);
#[cfg(unix)]
pub(crate) async fn file_key(path: &Path) -> Option<FileKey> {
    use std::os::unix::fs::MetadataExt;
    let m = tokio::fs::metadata(path).await.ok()?;
    Some(FileKey([
        m.dev() as i64,
        m.ino() as i64,
        m.size() as i64,
        m.mtime(),
        m.mtime_nsec(),
        m.ctime(),
        m.ctime_nsec(),
    ]))
}
#[cfg(not(unix))]
pub(crate) async fn file_key(_path: &Path) -> Option<FileKey> {
    None
}
static VERIFIED: std::sync::Mutex<Option<(FileKey, String)>> = std::sync::Mutex::new(None);
/// The digest last verified for exactly this file identity, if any.
pub(crate) fn verified_digest(key: Option<FileKey>) -> Option<String> {
    let key = key?;
    VERIFIED
        .lock()
        .ok()?
        .as_ref()
        .filter(|(k, _)| *k == key)
        .map(|(_, d)| d.clone())
}
pub(crate) fn remember_digest(key: Option<FileKey>, digest: String) {
    if let (Some(key), Ok(mut slot)) = (key, VERIFIED.lock()) {
        *slot = Some((key, digest));
    }
}
fn hash_file(path: &Path) -> Result<String> {
    use std::io::Read;
    let mut file = std::fs::File::open(path)?;
    let mut digest = Sha256::new();
    let mut buf = [0u8; 65536];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        digest.update(&buf[..n]);
    }
    Ok(hex::encode(digest.finalize()))
}

/// Reconcile only this directory's exact managed executable/config pair. The
/// scan and bounded waits run off the async executor, including when collection
/// is disabled after a crash. No PID file is needed between spawn and shutdown.
pub(crate) async fn recover_orphans(dir: &Path) -> Result<()> {
    if !dir
        .join(format!("collector-{VERSION}"))
        .join("otelcol-contrib")
        .exists()
    {
        return Ok(());
    }
    let absolute_dir = tokio::fs::canonicalize(dir)
        .await
        .context("resolve telemetry directory")?;
    let owner_lock = acquire_owner_lock(&absolute_dir).await?;
    recover_unlocked(&absolute_dir, owner_lock).await
}
async fn recover_unlocked(dir: &Path, owner_lock: Arc<OwnerLock>) -> Result<()> {
    let dir = dir.to_owned();
    // spawn_blocking cannot be canceled once running. Its closure owns the
    // lock until all identity checks/signals finish, even if this future drops.
    tokio::task::spawn_blocking(move || {
        let _owner_lock = owner_lock;
        recover_orphans_blocking(&dir)
    })
    .await?
}
async fn acquire_owner_lock(dir: &Path) -> Result<Arc<OwnerLock>> {
    let path = dir.join("collector-owner.lock");
    tokio::task::spawn_blocking(move || {
        let mut options = std::fs::OpenOptions::new();
        options.read(true).write(true).create(true).truncate(false);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let file = options
            .open(path)
            .context("open collector ownership lock")?;
        file.try_lock().map_err(|_| {
            anyhow::anyhow!("managed collector belongs to a live owner; refusing duplicate startup")
        })?;
        Ok(Arc::new(OwnerLock(file)))
    })
    .await?
}

#[derive(Clone)]
struct ManagedIdentity {
    executable: PathBuf,
    config: PathBuf,
    uid: Uid,
}
#[derive(Clone, Copy)]
struct Candidate {
    pid: Pid,
    start_time: u64,
}
#[derive(Debug, PartialEq)]
enum Ownership {
    Unrelated,
    Managed,
    Ambiguous,
}

fn refresh_kind() -> ProcessRefreshKind {
    ProcessRefreshKind::nothing()
        .with_exe(UpdateKind::Always)
        .with_cmd(UpdateKind::Always)
        .with_user(UpdateKind::Always)
        .without_tasks()
}
fn canonical_argument(path: &Path) -> Option<PathBuf> {
    // Config can have been removed after a crash. Resolve its parent then
    // append exactly one filename, never a relative path from another process.
    if !path.is_absolute() {
        return None;
    }
    path.canonicalize()
        .ok()
        .or_else(|| Some(path.parent()?.canonicalize().ok()?.join(path.file_name()?)))
}
fn ownership(process: &Process, identity: &ManagedIdentity) -> Ownership {
    if matches!(process.status(), ProcessStatus::Zombie) {
        return Ownership::Unrelated;
    }
    let expected_name = identity.executable.file_name();
    let Some(executable) = process
        .exe()
        .filter(|path| path.file_name() == expected_name)
        .and_then(|path| path.canonicalize().ok())
    else {
        return Ownership::Unrelated;
    };
    if executable != identity.executable {
        return Ownership::Unrelated;
    }
    let Some(uid) = process.user_id() else {
        return Ownership::Ambiguous;
    };
    if uid != &identity.uid {
        return Ownership::Unrelated;
    }
    let args = process.cmd();
    if args.len() != 3 || args[1] != "--config" {
        return Ownership::Ambiguous;
    }
    match canonical_argument(Path::new(&args[2])) {
        Some(config) if config == identity.config => Ownership::Managed,
        Some(_) => Ownership::Unrelated,
        None => Ownership::Ambiguous,
    }
}
fn orphaned(process: &Process, _system: &System) -> bool {
    // Both supported Unix platforms reparent an orphan to init/launchd. A
    // missing parent in a process scan alone can also mean denied inspection;
    // never treat that ambiguity (or an unknown subreaper) as permission to kill.
    process.parent().is_some_and(|parent| parent.as_u32() == 1)
}

fn managed_identity(dir: &Path) -> Result<Option<ManagedIdentity>> {
    let executable = dir
        .join(format!("collector-{VERSION}"))
        .join("otelcol-contrib");
    if !executable.exists() {
        return Ok(None);
    }
    let managed_dir = dir
        .canonicalize()
        .context("resolve managed telemetry directory")?;
    let executable = executable
        .canonicalize()
        .context("resolve managed collector executable")?;
    if !executable.starts_with(&managed_dir) {
        bail!("managed collector executable escapes its telemetry directory");
    }
    let config = managed_dir.join("collector.json");
    let config = canonical_argument(&config).context("resolve managed collector configuration")?;
    let mut system = System::new().context("open the process table")?;
    let me = Pid::from_u32(std::process::id());
    system.refresh_processes_specifics(ProcessesToUpdate::Some(&[me]), true, refresh_kind());
    let uid = system
        .process(me)
        .and_then(|process| process.user_id())
        .cloned()
        .context("cannot verify collector process ownership")?;
    Ok(Some(ManagedIdentity {
        executable,
        config,
        uid,
    }))
}
fn snapshot(identity: &ManagedIdentity) -> Result<Vec<Candidate>> {
    let mut system = System::new().context("open the process table")?;
    // Inspect command arguments only after UID and executable match. Unrelated
    // agent processes may carry prompts or credentials in their arguments.
    system.refresh_processes_specifics(
        ProcessesToUpdate::All,
        true,
        ProcessRefreshKind::nothing()
            .with_exe(UpdateKind::Always)
            .with_user(UpdateKind::Always)
            .without_tasks(),
    );
    let expected_name = identity.executable.file_name();
    let possible: Vec<_> = system
        .processes()
        .iter()
        .filter_map(|(pid, process)| {
            ((process.user_id().is_none() || process.user_id() == Some(&identity.uid))
                && process
                    .exe()
                    .filter(|path| path.file_name() == expected_name)
                    .and_then(|path| path.canonicalize().ok())
                    .is_some_and(|path| path == identity.executable))
            .then_some(*pid)
        })
        .collect();
    if possible.is_empty() {
        return Ok(Vec::new());
    }
    system.refresh_processes_specifics(ProcessesToUpdate::Some(&possible), true, refresh_kind());
    let mut candidates = Vec::new();
    for pid in possible {
        let Some(process) = system.process(pid) else {
            continue;
        };
        match ownership(process, identity) {
            Ownership::Unrelated => {}
            Ownership::Ambiguous => {
                bail!("managed collector ownership is ambiguous; refusing automatic recovery")
            }
            Ownership::Managed => {
                if !orphaned(process, &system) {
                    bail!("managed collector belongs to a live owner; refusing duplicate startup");
                }
                if candidates.len() >= 8 {
                    bail!("too many orphaned collectors for bounded automatic recovery");
                }
                candidates.push(Candidate {
                    pid,
                    start_time: process.start_time(),
                });
            }
        }
    }
    Ok(candidates)
}
/// Return true only when this exact process incarnation was still an orphan
/// immediately before the signal. A reused PID or changed command is untouched.
fn revalidate_and_signal(
    identity: &ManagedIdentity,
    candidate: Candidate,
    signal: Option<Signal>,
) -> Result<bool> {
    let mut system = System::new().context("open the process table")?;
    system.refresh_processes_specifics(
        ProcessesToUpdate::Some(&[candidate.pid]),
        true,
        refresh_kind(),
    );
    let Some(process) = system.process(candidate.pid) else {
        return Ok(false);
    };
    if process.start_time() != candidate.start_time
        || ownership(process, identity) != Ownership::Managed
    {
        return Ok(false);
    }
    if !orphaned(process, &system) {
        bail!("collector ownership changed during recovery; no signal sent");
    }
    if let Some(signal) = signal {
        if process.kill_with(signal) != Some(true) {
            bail!("could not stop orphaned managed collector");
        }
    }
    Ok(true)
}
fn recover_orphans_blocking(dir: &Path) -> Result<()> {
    let Some(identity) = managed_identity(dir)? else {
        return Ok(());
    };
    // Validate every candidate before touching any process. A live owner makes
    // the entire startup ambiguous, even if another orphan also exists.
    let candidates = snapshot(&identity)?;
    if candidates.is_empty() {
        return Ok(());
    }
    for candidate in candidates {
        if !revalidate_and_signal(&identity, candidate, Some(Signal::Term))? {
            continue;
        }
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline && revalidate_and_signal(&identity, candidate, None)? {
            std::thread::sleep(Duration::from_millis(50));
        }
        if revalidate_and_signal(&identity, candidate, Some(Signal::Kill))? {
            let deadline = Instant::now() + Duration::from_secs(1);
            while Instant::now() < deadline && revalidate_and_signal(&identity, candidate, None)? {
                std::thread::sleep(Duration::from_millis(50));
            }
            if revalidate_and_signal(&identity, candidate, None)? {
                bail!("orphaned collector did not exit within recovery deadline");
            }
        }
    }
    // Detect another active daemon starting while the cleanup was in progress.
    if !snapshot(&identity)?.is_empty() {
        bail!("collector appeared during recovery; retry startup");
    }
    Ok(())
}

#[cfg(test)]
#[path = "collector_recovery_tests.rs"]
mod recovery_tests;

#[cfg(test)]
mod archive_cleanup_tests {
    use super::*;

    async fn serve_once(payload: Vec<u8>) -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            if let Ok((mut stream, _)) = listener.accept().await {
                let mut buf = [0u8; 1024];
                let _ = tokio::io::AsyncReadExt::read(&mut stream, &mut buf).await;
                let header = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    payload.len()
                );
                let _ = stream.write_all(header.as_bytes()).await;
                let _ = stream.write_all(&payload).await;
                let _ = stream.shutdown().await;
            }
        });
        format!("http://{addr}/download.tar.gz")
    }

    #[tokio::test]
    async fn partial_archive_is_removed_on_limit_checksum_and_extract_errors() {
        let tmp = tempfile::tempdir().unwrap();
        let install_dir = tmp.path();
        let archive = install_dir.join("download.tar.gz");
        let bin = install_dir.join("otelcol-contrib");
        let stamp = install_dir.join("binary.sha256");
        let client = reqwest::Client::builder().no_proxy().build().unwrap();

        // 1. Download limit exceeded
        let url = serve_once(vec![b'x'; 256]).await;
        let err = download_and_extract_archive(
            &client,
            &url,
            install_dir,
            &archive,
            "unused",
            &bin,
            &stamp,
            64,
        )
        .await
        .unwrap_err();
        assert!(err.to_string().contains("download limit"), "{err}");
        assert!(
            !archive.exists(),
            "partial archive must be removed on size limit"
        );

        // 2. Checksum mismatch
        let url = serve_once(b"not a valid archive".to_vec()).await;
        let err = download_and_extract_archive(
            &client,
            &url,
            install_dir,
            &archive,
            "0000000000000000000000000000000000000000000000000000000000000000",
            &bin,
            &stamp,
            1024,
        )
        .await
        .unwrap_err();
        assert!(err.to_string().contains("checksum mismatch"), "{err}");
        assert!(
            !archive.exists(),
            "archive must be removed on checksum mismatch"
        );

        // 3. Valid checksum of non-tar payload → tar extraction fails and cleans up archive
        let bad_tar = b"definitely not a gzip tar archive".to_vec();
        let good_sum = hex::encode(Sha256::digest(&bad_tar));
        let url = serve_once(bad_tar).await;
        let err = download_and_extract_archive(
            &client,
            &url,
            install_dir,
            &archive,
            &good_sum,
            &bin,
            &stamp,
            1024,
        )
        .await
        .unwrap_err();
        assert!(err.to_string().contains("extraction failed"), "{err}");
        assert!(
            !archive.exists(),
            "archive must be removed on extract error"
        );
    }

    #[test]
    fn three_ports_returns_distinct_nonzero_ports() {
        let (p1, p2, p3) = three_ports().expect("bind 3 ephemeral ports");
        assert!(p1 != 0 && p2 != 0 && p3 != 0);
        assert!(p1 != p2 && p2 != p3 && p1 != p3);
    }

    #[test]
    fn pooled_readiness_client_reuses_and_beats_per_call_build() {
        let first = readiness_client().expect("warm readiness client");
        let second = readiness_client().expect("reuse readiness client");
        assert!(std::ptr::eq(first, second));
        const ITERS: usize = 64;
        let t_uncached = Instant::now();
        for _ in 0..ITERS {
            let c = reqwest::Client::builder()
                .no_proxy()
                .timeout(Duration::from_secs(1))
                .build()
                .unwrap();
            std::hint::black_box(c);
        }
        let uncached_ns = t_uncached.elapsed().as_nanos().max(1);

        let t_pooled = Instant::now();
        for _ in 0..ITERS {
            let c = readiness_client().unwrap().clone();
            std::hint::black_box(c);
        }
        let pooled_ns = t_pooled.elapsed().as_nanos().max(1);
        let speedup = uncached_ns / pooled_ns;
        eprintln!(
            "otto-telemetry-collector readiness_client benchmark ({ITERS} iters): uncached={uncached_ns}ns pooled={pooled_ns}ns speedup={speedup}x"
        );
        if std::env::var_os("OTTO_STRICT_BENCH").is_some() {
            assert!(
                pooled_ns < uncached_ns,
                "pooled client ({pooled_ns}ns) should be dramatically faster than uncached ({uncached_ns}ns)"
            );
        }
    }

    #[tokio::test]
    async fn write_atomic_async_sets_0600_and_cleans_up_temp_on_error() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("nested").join("collector.json");
        write_atomic_async(&target, b"{\"ok\":true}").await.unwrap();
        assert_eq!(std::fs::read(&target).unwrap(), b"{\"ok\":true}");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&target).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }
        // Renaming onto a directory must fail and remove the staging temp file.
        let occupied = dir.path().join("occupied");
        std::fs::create_dir_all(&occupied).unwrap();
        assert!(write_atomic_async(&occupied, b"x").await.is_err());
        let mut rd = tokio::fs::read_dir(dir.path()).await.unwrap();
        let mut leftover = false;
        while let Some(e) = rd.next_entry().await.unwrap() {
            if e.file_name().to_string_lossy().contains(".otto-tmp-") {
                leftover = true;
            }
        }
        assert!(!leftover, "staging temp file must be cleaned up on error");
    }
}
