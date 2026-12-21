//! Background usage tailer — mines *real* token usage from the agent CLIs'
//! on-disk transcript files and records it into the embedded ClickHouse usage
//! store via [`crate::UsageEngine`].
//!
//! Why a tailer (rather than instrumenting the PTY): the CLIs already write
//! exact, per-turn token counts (input/output/cache) and the model id to JSONL
//! transcripts. Tailing those files is the single source of truth and survives
//! resumes, channel sessions, and restarts.
//!
//! Claude transcripts are attributed by provider session ID (subagents use
//! their parent's ID); Codex uses the exact session_meta ID, never cwd.
//! Both providers retain event timestamps and Codex turn_context model changes.
//!
//! Source offsets, dedup state, held responses, cumulative baselines and owed
//! events commit atomically to usage-ingestion.sqlite3 before ClickHouse delivery.
//! Replay uses the original event IDs. Legacy cursor files are imported once;
//! legacy ClickHouse rows are neither purged nor rebuilt during adoption.
//! Only complete transcript lines are consumed. A failed journal commit stops
//! source advancement until retry succeeds; corrupt journals stop ingestion.

mod homes;
mod native;
mod oversized;
mod owner;
use owner::extract_claude_scratchpad_session_id;

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::{
    estimate_cost, parse_claude_line, parse_codex_line, parse_codex_session_meta, ClaudeLine,
    CodexCounterStore, CursorStore, HeldResponse, ResponseFolder, SeenKeys, UsageEngine,
    UsageEvent, EXTERNAL_WORKSPACE,
};
use otto_state::{DbPool, SessionsRepo};
use otto_transcript::roots::{RootKind, RootsEnv, TranscriptRoots};
use otto_transcript::usage::{parse_codex_model_line, parse_codex_record};
use tokio::sync::Notify;
use tokio::task::JoinHandle;

/// Poll interval without a watcher, and the wake-up cadence while a streamed
/// response is held (its release needs a quiet period).
const SCAN_INTERVAL: Duration = Duration::from_secs(20);

/// Full listing cadence while the FSEvents watcher runs — the safety net for
/// anything the event stream missed (and where dead cursors are evicted).
const RECONCILE_INTERVAL: Duration = Duration::from_secs(600);

/// Coalesce a burst of FSEvents (an agent writing many lines) into one pass.
const FS_DEBOUNCE: Duration = Duration::from_secs(5);

/// Age after which untouched Antigravity `.db` per-call ledger rows are
/// compacted away (retaining their `agy_files` fingerprint + high-water mark).
const AGY_COMPACT_AFTER_MS: i64 = 14 * 86_400 * 1_000;

/// Safety net only: the attribution index is rebuilt when the sessions write
/// generation moves (insert, provider-session id, delete — see
/// [`UsageTailer::attribution`]); this bounds staleness for a write that
/// bypassed the repo. It was 60 s, which re-read all ~4k session rows every
/// minute an agent streamed although nothing had changed.
const ATTRIBUTION_TTL: Duration = Duration::from_secs(3600);

/// A held response whose file stayed quiet this long is counted as final.
const HOLD_IDLE: Duration = Duration::from_secs(15);

/// Max bytes read (and held) per tail step; a big catch-up streams in windows.
const READ_WINDOW: u64 = 8 * 1024 * 1024;

/// Cap on the persisted claude response-key seen-set. Real transcripts produce
/// ~1.5k responses/day, so 100k keys ≈ two months of history — far beyond how
/// far back a resume replays — while keeping the JSON file a few MB.
const SEEN_KEYS_CAP: usize = 100_000;

/// Codex sessions are far less numerous than response ids; this covers years
/// of normal use while bounding the persisted cumulative-counter map.
const CODEX_COUNTERS_CAP: usize = 20_000;

/// Default model label for Codex turns when the rollout file carries no model.
/// `estimate_cost` prices this at the gpt tier (substring match on "codex").
const CODEX_FALLBACK_MODEL: &str = "codex";

/// Released claude responses remembered for late-line corrections (see
/// [`ResponseFolder`]). A response only straddles an idle release while it is
/// still streaming, so a few thousand recent keys is plenty.
const RECENT_RESPONSES_CAP: usize = 4_096;

// ---------------------------------------------------------------------------
// Public handle
// ---------------------------------------------------------------------------

/// Handle returned by [`UsageTailer::start`]. Keep it alive for the process
/// lifetime; dropping it sets the cancel flag and stops the loop.
pub struct UsageTailerHandle {
    cancel: Arc<AtomicBool>,
    wake: Arc<Notify>,
    _task: JoinHandle<()>,
}

impl Drop for UsageTailerHandle {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
        // `notify_one` stores a permit if the loop isn't parked yet, so the
        // next sleep returns immediately either way.
        self.wake.notify_one();
    }
}

// ---------------------------------------------------------------------------
// Tailer
// ---------------------------------------------------------------------------

pub struct UsageTailer {
    usage: Arc<UsageEngine>,
    pool: DbPool,
    /// Home directory — the root of `~/.claude*`, `~/.codex`, `~/.grok`.
    home: PathBuf,
    /// The daemon data dir (`provider-accounts/*`, the e2e fixture).
    data_dir: PathBuf,
    grok_root: PathBuf,
    /// Muse Code's data dir (`~/.local/share/muse`).
    muse_root: PathBuf,
    agy_extra_dir: Option<PathBuf>,
    /// Transcript-root inputs ([`otto_transcript::roots`]). Empty by default
    /// — the daemon injects the process environment, isolated tests do not.
    roots_env: RootsEnv,
    /// The Claude/Codex roots of the last full listing (labels + kinds).
    roots: TranscriptRoots,
    provider_families: homes::Families,
    cursors: CursorStore,
    /// Size of each transcript when it was last tailed (memory only). Change
    /// detection compares against THIS, not the cursor: the cursor stops at
    /// the last `\n`, so a file ending in a partial line would otherwise look
    /// "grown" — and re-trigger the attribution query + a read — every scan.
    last_size: HashMap<PathBuf, u64>,
    /// Parsed `session_meta` per codex rollout. The first line is written once
    /// at rollout creation and never changes, so it is read at most once per
    /// file per daemon lifetime (and only once the file has new bytes).
    codex_meta: HashMap<PathBuf, crate::CodexMeta>,
    codex_meta_dirty: HashSet<PathBuf>,
    codex_meta_removed: HashSet<PathBuf>,
    /// Derived from cached rollout headers. Never use a shared cwd for ownership.
    codex_parents: HashMap<String, String>,
    /// Transitive Antigravity conversation lineage (`child -> [parent, root]`)
    /// so subagents, grandchildren, and swarm workers of any depth resolve to
    /// their Otto root session.
    agy_parents: HashMap<String, Vec<String>>,
    /// Raw provider session IDs already checked for late external->workspace
    /// re-attribution in ClickHouse during this daemon lifetime.
    reattributed_ids: HashSet<(String, String, String)>,
    /// Response-level dedup for claude lines (see module docs).
    seen: SeenKeys,
    /// Folds a streamed response's lines into its FINAL usage.
    folder: ResponseFolder,
    /// The response currently held back per claude file (still streaming).
    held: HashMap<PathBuf, HeldResponse>,
    /// Attribution of each held response's file: (workspace_id, session_id).
    held_attr: HashMap<PathBuf, (String, String)>,
    // Additive checkpoint field: old held responses default to Claude.
    held_providers: HashMap<PathBuf, String>,
    held_dirty: bool,
    /// When each held response's file last grew; released after HOLD_IDLE.
    held_grew: HashMap<PathBuf, Instant>,
    /// Session-wide cumulative-token baselines for Codex rollout snapshots.
    codex_counters: CodexCounterStore,
    import_gaps: crate::ingestion::import_gaps::ImportGaps,
    codex_counters_dirty: bool,
    /// Attribution index, built on the first tail that actually has bytes
    /// (an idle pass never queries `sessions`) and REUSED across passes for
    /// ATTRIBUTION_TTL — event-driven passes run every ~2 s while an agent
    /// streams, and re-reading the whole table each time was the hot cost.
    attr: Option<Attribution>,
    /// When `attr` was built.
    attr_built: Option<Instant>,
    /// [`otto_state::sessions::attribution_generation`] read just BEFORE the
    /// build's query (a write racing the query re-arms the next miss).
    attr_gen: u64,
    /// `attr` was (re)built during the current pass — a miss never rebuilds
    /// twice in one pass.
    attr_fresh_this_pass: bool,
    /// Source of the sessions write generation (a test seam: the real one is
    /// process-global and parallel tests would bump it).
    generation: fn() -> u64,
    /// Work counters (perf guards in tests; cheap enough to keep always).
    stats: TailerStats,
    /// Events and source state are committed together before delivery.
    pending_events: Vec<UsageEvent>,
    native: native::NativeState,
    commit_failed: bool,
    checkpoint_initialized: bool,
    /// Young transcripts left unconsumed until their Otto session claims
    /// them, with the first miss (see [`owner`]); every pass retries them.
    owner_wait: HashMap<PathBuf, Instant>,
    /// [`owner::OWNER_GRACE`] (a test seam).
    owner_grace: Duration,
}

/// How much work the tailer did — the unchanged-tree guard asserts these stay
/// flat across idle passes.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
struct TailerStats {
    attribution_builds: u64,
    range_reads: u64,
    full_scans: u64,
}

/// Paths the FSEvents watcher saw change since the last pass.
#[derive(Default)]
struct DirtySet {
    paths: HashSet<PathBuf>,
    /// Kernel/user events were dropped (or the watcher errored): only a full
    /// listing can tell what changed.
    rescan: bool,
}

/// One Otto session, projected for attribution.
#[derive(Clone)]
struct SessionRef {
    otto_session_id: String,
    workspace_id: String,
    provider: String,
}

/// Attribution indexes, rebuilt from the `sessions` table on demand.
#[derive(Default)]
struct Attribution {
    /// Session ids are scoped to a CLI family. The owner retains the actual
    /// provider slug, including when several aliases share one directory.
    claude: HashMap<String, SessionRef>,
    codex: HashMap<String, SessionRef>,
    by_provider_identity: HashMap<(String, String), SessionRef>,
}

/// First and last delay of the tailer's startup retry (error-handling-3-05).
const STARTUP_RETRY_MIN: Duration = Duration::from_secs(5);
const STARTUP_RETRY_MAX: Duration = Duration::from_secs(300);

impl UsageTailer {
    /// Build the tailer. `data_dir` holds the persisted cursor file; `home` is
    /// the root for the `~/.claude` and `~/.codex` transcript trees.
    pub fn new(usage: Arc<UsageEngine>, pool: DbPool, data_dir: PathBuf, home: PathBuf) -> Self {
        let cursors = CursorStore::load(data_dir.join("usage_tailer.json"));
        let seen = SeenKeys::load(data_dir.join("usage_tailer_seen.json"), SEEN_KEYS_CAP);
        let codex_counters = CodexCounterStore::load(
            data_dir.join("usage_tailer_codex_totals.json"),
            CODEX_COUNTERS_CAP,
        );
        Self {
            usage,
            pool,
            // Filled by the first listing (`list_files`, before any watch).
            roots: TranscriptRoots::default(),
            provider_families: homes::Families::new(),
            roots_env: RootsEnv::default(),
            data_dir: data_dir.clone(),
            grok_root: home.join(".grok"),
            muse_root: otto_transcript::muse_usage::default_muse_root(&home),
            agy_extra_dir: None,
            home,
            cursors,
            last_size: HashMap::new(),
            codex_meta: HashMap::new(),
            codex_meta_dirty: HashSet::new(),
            codex_meta_removed: HashSet::new(),
            codex_parents: HashMap::new(),
            agy_parents: HashMap::new(),
            reattributed_ids: HashSet::new(),
            seen,
            folder: ResponseFolder::new(RECENT_RESPONSES_CAP),
            held: HashMap::new(),
            held_attr: HashMap::new(),
            held_providers: HashMap::new(),
            held_dirty: false,
            held_grew: HashMap::new(),
            codex_counters,
            import_gaps: Default::default(),
            codex_counters_dirty: false,
            attr: None,
            attr_built: None,
            attr_gen: 0,
            attr_fresh_this_pass: false,
            generation: otto_state::sessions::attribution_generation,
            stats: TailerStats::default(),
            pending_events: Vec::new(),
            native: native::NativeState::default(),
            commit_failed: false,
            checkpoint_initialized: false,
            owner_wait: HashMap::new(),
            owner_grace: owner::OWNER_GRACE,
        }
    }

    /// Provider-specific roots are supplied by the daemon, never discovered
    /// from process environment in isolated tests or fixture daemons.
    pub fn with_native_roots(
        mut self,
        grok_home: Option<PathBuf>,
        agy_data: Option<PathBuf>,
    ) -> Self {
        if let Some(root) = grok_home {
            self.grok_root = root;
        }
        self.agy_extra_dir = agy_data.map(|root| root.join("conversations"));
        self
    }

    /// The transcript-root environment (`OTTO_TRANSCRIPT_ROOTS`, the isolated
    /// e2e flag, `$CODEX_HOME`) — the daemon passes
    /// [`RootsEnv::from_process`]; without it only `home`'s defaults and the
    /// data dir's provider accounts are read.
    pub fn with_roots_env(mut self, env: RootsEnv) -> Self {
        self.roots_env = env;
        self
    }

    /// Where Grok writes `updates.jsonl` (watched like the transcript roots).
    fn grok_sessions_root(&self) -> PathBuf {
        self.grok_root.join("sessions")
    }

    /// Where Muse writes its `session.jsonl` logs.
    fn muse_sessions_root(&self) -> PathBuf {
        self.muse_root.join("sessions")
    }

    /// Every directory Antigravity conversation DBs are discovered in.
    fn agy_roots(&self) -> Vec<PathBuf> {
        self.agy_extra_dir
            .iter()
            .cloned()
            .chain(otto_transcript::agy::default_agy_conversation_dirs(
                &self.home,
            ))
            .chain(
                self.roots
                    .agy
                    .iter()
                    .filter(|r| r.kind == RootKind::Account)
                    .map(|r| r.dir.with_file_name("conversations")),
            )
            .collect()
    }

    /// Spawn the background loop. Returns immediately.
    ///
    /// Event-driven: an FSEvents watcher (notify) on the two transcript roots
    /// collects changed `*.jsonl` paths; the loop wakes on them (debounced),
    /// stats and tails only those. A full listing runs at boot, every
    /// RECONCILE_INTERVAL, and whenever the watcher reports dropped events.
    /// A 20 s timer checks for owner changes. With no watcher, fall back
    /// to a full scan on that interval.
    pub fn start(mut self) -> UsageTailerHandle {
        let cancel = Arc::new(AtomicBool::new(false));
        let cancel_task = Arc::clone(&cancel);
        let wake = Arc::new(Notify::new());
        let wake_task = Arc::clone(&wake);
        let task = tokio::spawn(async move {
            use crate::{TailerState, TailerStatus};
            // Only a CORRUPT checkpoint stops ingestion. An unavailable
            // journal (SQLITE_BUSY during a backup, a full disk at boot) or a
            // failed initial commit is transient: retry with a capped backoff
            // (5 s doubling to 5 min) and report `retrying` meanwhile, so the
            // Usage page says why its totals are stale.
            let mut backoff = STARTUP_RETRY_MIN;
            loop {
                if cancel_task.load(Ordering::Relaxed) {
                    return;
                }
                // One-time / idempotent compaction of legacy flattened native
                // leaves and >14d untouched AGY per-call detail rows before
                // restoring the checkpoint so `agy_files` marks load updated.
                self.compact_journal_on_startup().await;
                // Adopt legacy source checkpoints without rewriting historical rows.
                let failure = match self.read_tailer_checkpoint().await {
                    Ok(Some(state)) => {
                        if let Err(e) = self.restore_checkpoint(state) {
                            tracing::error!(
                                "usage tailer: invalid journal checkpoint; ingestion stopped: {e}"
                            );
                            self.usage.set_tailer_status(TailerStatus {
                                state: TailerState::Stopped,
                                cause: Some(format!(
                                    "the usage journal checkpoint is corrupt: {e}"
                                )),
                            });
                            return;
                        }
                        None
                    }
                    Ok(None) => None,
                    Err(e) => Some(format!("the usage journal is unavailable: {e}")),
                };
                let failure = match failure {
                    Some(f) => Some(f),
                    None => {
                        // Skip remaining pre-existing history (codex, and any
                        // claude file the rebuild couldn't touch) so old turns
                        // aren't replayed with a now() timestamp.
                        self.seed_existing_files().await;
                        self.persist()
                            .await
                            .err()
                            .map(|e| format!("could not commit the initial checkpoint: {e}"))
                    }
                };
                let Some(cause) = failure else { break };
                tracing::warn!("usage tailer: {cause}; retrying in {}s", backoff.as_secs());
                self.usage.set_tailer_status(TailerStatus {
                    state: TailerState::Retrying,
                    cause: Some(cause),
                });
                tokio::time::sleep(backoff).await;
                backoff = (backoff * 2).min(STARTUP_RETRY_MAX);
            }
            self.usage.set_tailer_status(TailerStatus {
                state: TailerState::Running,
                cause: None,
            });

            let fs_wake = Arc::new(Notify::new());
            let dirty: Arc<std::sync::Mutex<DirtySet>> = Arc::default();
            let mut watch = TranscriptWatch::new(Arc::clone(&dirty), Arc::clone(&fs_wake));
            let mut last_full: Option<Instant> = None;
            let generation = self.generation;
            let mut roots_gen = generation();
            loop {
                if cancel_task.load(Ordering::Relaxed) {
                    return;
                }
                // A new session can create a previously unwatched account or
                // shadow directory. Check the roots before choosing a path-only
                // pass, but never walk the transcript trees just for an id write.
                let current_gen = generation();
                let roots_changed = current_gen != roots_gen && self.refresh_roots().await;
                roots_gen = current_gen;
                let mut watch_added = false;
                if let Some(w) = watch.as_mut() {
                    let mut roots: Vec<_> = self.roots.all_dirs().map(Path::to_path_buf).collect();
                    // Native providers too: an event-driven pass only scans
                    // them when one of their files changed (see scan_paths).
                    roots.push(self.grok_sessions_root());
                    roots.push(self.muse_sessions_root());
                    roots.extend(self.agy_roots());
                    watch_added = w.ensure_roots(&roots);
                }
                let (paths, rescan) = {
                    let mut d = dirty.lock().unwrap_or_else(|e| e.into_inner());
                    (std::mem::take(&mut d.paths), std::mem::take(&mut d.rescan))
                };
                let full = watch.is_none()
                    || roots_changed
                    || watch_added
                    || rescan
                    || last_full.is_none_or(|t| t.elapsed() >= RECONCILE_INTERVAL);
                let res = if full {
                    last_full = Some(Instant::now());
                    self.scan_once().await
                } else {
                    self.scan_paths(paths).await
                };
                self.usage.note_transcript_scan(
                    full,
                    res.is_ok(),
                    self.held.len(),
                    self.owner_wait.len(),
                );
                if let Err(e) = res {
                    tracing::warn!("usage tailer: scan failed: {e}");
                }
                let timeout =
                    if watch.is_none() || !self.held.is_empty() || !self.owner_wait.is_empty() {
                        SCAN_INTERVAL
                    } else {
                        RECONCILE_INTERVAL
                            .saturating_sub(last_full.map(|t| t.elapsed()).unwrap_or_default())
                    };
                // The idle probe only reads one atomic. A new unwatched tree
                // cannot generate an FSEvent to wake us.
                tokio::select! {
                    _ = async {
                        let mut remaining = timeout;
                        while remaining > SCAN_INTERVAL {
                            tokio::time::sleep(SCAN_INTERVAL).await;
                            if generation() != roots_gen {
                                return;
                            }
                            remaining -= SCAN_INTERVAL;
                        }
                        tokio::time::sleep(remaining).await;
                    } => {}
                    _ = fs_wake.notified() => {
                        // Debounce: an agent writes a burst of lines; take
                        // them in one pass.
                        tokio::select! {
                            _ = tokio::time::sleep(FS_DEBOUNCE) => {}
                            _ = wake_task.notified() => {
                                self.release_held(|_| true);
                                if let Err(e) = self.persist().await { tracing::error!("usage tailer shutdown checkpoint: {e}"); }
                                return;
                            }
                        }
                    }
                    _ = wake_task.notified() => {
                        // Count what is still held; its key is persisted only
                        // if a later persist runs, so a lost flush is re-read.
                        self.release_held(|_| true);
                        if let Err(e) = self.persist().await { tracing::error!("usage tailer shutdown checkpoint: {e}"); }
                        return;
                    }
                }
            }
        });
        UsageTailerHandle {
            cancel,
            wake,
            _task: task,
        }
    }

    /// Seed the cursor for every transcript file that isn't already tracked,
    /// setting it to the file's current size so existing history is skipped.
    /// Codex also records each session's latest cumulative snapshot: otherwise
    /// the first append after upgrading would look like an all-history delta.
    async fn seed_existing_files(&mut self) {
        let mut seeded = 0usize;
        let (claude, codex) = self.list_files().await;
        for (f, size) in claude {
            if self.cursors.contains(&f) {
                continue;
            }
            // Preserve legacy default-root history on initial startup/migration
            // only. After a checkpoint has been restored (ordinary restart),
            // any untracked Claude transcript was created while Otto was down
            // and must backfill from byte 0 using its original event times.
            let legacy = !self.checkpoint_initialized
                && self
                    .roots
                    .claude_root_of(&f)
                    .is_some_and(|root| root.kind == RootKind::Default);
            let offset = if legacy { size } else { 0 };
            self.cursors.set(&f, offset);
            seeded += 1;
        }

        let mut codex_baselines = 0usize;
        let mut catchup_files = 0usize;
        let mut new_baseline_sessions = std::collections::HashSet::new();
        for (f, size) in codex {
            // Tracked rollout of a session with a baseline: nothing to seed,
            // so skip the 64 KiB head read (it ran for every rollout ever
            // written, every boot). The meta is read lazily once it grows.
            if self.cursors.contains(&f) && self.codex_counters.contains(&codex_thread_uuid(&f)) {
                continue;
            }
            // A newly supported root, or a rollout written while the daemon
            // was down, must start at byte zero. Never prime its counter with
            // the final snapshot (even on a second boot before the first scan).
            let catchup = self.checkpoint_initialized
                || self
                    .roots
                    .codex
                    .iter()
                    .any(|root| root.kind == RootKind::Extra && f.starts_with(&root.dir));
            if self.cursors.get(&f) == Some(0) || (!self.cursors.contains(&f) && catchup) {
                self.cursors.set_if_changed(&f, 0);
                catchup_files += 1;
                continue;
            }
            let mut meta = read_codex_meta(&f).await;
            if let Some(m) = &mut meta {
                if let Some(model) =
                    read_codex_model(&f, self.cursors.get(&f).unwrap_or(size)).await
                {
                    m.model = Some(model);
                }
            }
            let session_id = meta
                .as_ref()
                .and_then(|m| m.session_id.clone())
                .unwrap_or_else(|| codex_thread_uuid(&f));
            let needs_baseline = new_baseline_sessions.contains(&session_id)
                || !self.codex_counters.contains(&session_id);
            if !self.cursors.contains(&f) {
                if !needs_baseline {
                    // A resume can create a new rollout while ottod is down.
                    // Read it from byte 0 against the persisted session total.
                    self.cursors.set(&f, 0);
                    catchup_files += 1;
                } else {
                    // First adoption of an existing default or account tree:
                    // preserve the legacy no-historical-backfill policy.
                    self.cursors.set(&f, size);
                    seeded += 1;
                }
            }
            if needs_baseline {
                new_baseline_sessions.insert(session_id.clone());
            }
            if let Some(m) = &meta {
                self.remember_codex_meta(&f, m.clone());
            }
            let model = meta
                .and_then(|m| m.model)
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| CODEX_FALLBACK_MODEL.to_string());
            if new_baseline_sessions.contains(&session_id) {
                if let Some(total) = read_last_codex_usage(&f, &model).await {
                    self.codex_counters.seed(&session_id, &total);
                    self.codex_counters_dirty = true;
                    codex_baselines += 1;
                }
            }
        }
        // Persist all seeded state in the initial journal transaction. Legacy
        // checkpoint files remain unchanged and are never advanced first.
        tracing::info!(
            "usage tailer: seeded {seeded} pre-existing transcript file(s), \
             {codex_baselines} Codex cumulative baseline(s), \
             {catchup_files} resumed rollout(s) queued for catch-up"
        );
    }

    /// One full pass: list both trees (stat-first), tail what changed, evict
    /// cursors of deleted transcripts, persist.
    async fn scan_once(&mut self) -> Result<(), String> {
        if self.commit_failed {
            self.persist().await?;
        }
        self.stats.full_scans += 1;
        let (claude, codex) = self.list_files().await;
        self.tail_listed(&claude, &codex).await;
        self.evict_dead_cursors(&claude, &codex);
        self.scan_native().await?;
        self.persist().await
    }

    /// An event-driven pass over just the paths the watcher reported.
    async fn scan_paths(&mut self, mut paths: HashSet<PathBuf>) -> Result<(), String> {
        if self.commit_failed {
            self.persist().await?;
        }
        // Transcripts waiting for their owner are retried on every pass,
        // whether or not they wrote anything since.
        paths.extend(self.owner_wait.keys().cloned());
        // Grok / Antigravity / Muse are polled only when the watcher saw one of
        // their files change; the reconcile pass (scan_once) covers the rest.
        // An idle event-driven pass used to walk both trees every ≤20 s.
        let grok_root = self.grok_sessions_root();
        let agy_roots = self.agy_roots();
        let grok_dirty = paths.iter().any(|p| p.starts_with(&grok_root));
        let muse_root = self.muse_sessions_root();
        let muse_dirty = paths.iter().any(|p| p.starts_with(&muse_root));
        let agy_paths: Vec<PathBuf> = paths
            .iter()
            .filter(|p| agy_roots.iter().any(|root| p.starts_with(root)))
            .cloned()
            .collect();
        let roots = self.roots.clone();
        let (claude, codex) = tokio::task::spawn_blocking(move || {
            let mut claude = Vec::new();
            let mut codex = Vec::new();
            for p in paths {
                let is_claude = roots
                    .claude_dirs()
                    .any(|root| is_claude_transcript(root, &p));
                if !is_claude && !roots.codex_dirs().any(|root| is_codex_rollout(root, &p)) {
                    continue;
                }
                // Gone (deleted/renamed) → the reconcile pass evicts it.
                let Ok(md) = std::fs::metadata(&p) else {
                    continue;
                };
                if is_claude {
                    claude.push((p, md.len()));
                } else {
                    codex.push((p, md.len()));
                }
            }
            (claude, codex)
        })
        .await
        .unwrap_or_default();
        self.tail_listed(&claude, &codex).await;
        self.scan_native_parts(grok_dirty, Some(agy_paths), muse_dirty)
            .await?;
        self.persist().await
    }

    /// Tail every listed file whose size moved since it was last tailed, then
    /// release held responses that have been quiet for HOLD_IDLE.
    async fn tail_listed(&mut self, claude: &[(PathBuf, u64)], codex: &[(PathBuf, u64)]) {
        self.attr_fresh_this_pass = false;
        for (file, size) in claude {
            if self.commit_failed {
                return;
            }
            if self.last_size.get(file) == Some(size) {
                continue;
            }
            match self.tail_claude_file(file, *size).await {
                Ok(true) => {
                    if self.held.contains_key(file) {
                        self.held_grew.insert(file.clone(), Instant::now());
                    }
                }
                Ok(false) => {}
                Err(e) => {
                    // Not recorded in `last_size`: a transient read error is
                    // retried on the next pass that lists the file.
                    tracing::debug!("usage tailer: claude file {} skipped: {e}", file.display());
                    continue;
                }
            }
            self.last_size.insert(file.clone(), *size);
        }
        // A held response whose file wrote nothing for HOLD_IDLE is as final
        // as it will get — count it (a later line becomes a correction).
        let grew = std::mem::take(&mut self.held_grew);
        self.release_held(|f| grew.get(f).is_none_or(|t| t.elapsed() >= HOLD_IDLE));
        self.held_grew = grew;
        self.held_grew.retain(|f, _| self.held.contains_key(f));
        // A watcher batch is unordered. Index new parent headers before a
        // grandchild can be billed. Upgrade old checkpoints without replaying
        // tokens or resetting the latest model read from a turn_context.
        for (file, size) in codex {
            if *size == 0 || self.codex_meta.get(file).is_some_and(|m| m.lineage_checked) {
                continue;
            }
            if let Some(mut meta) = read_codex_meta(file).await {
                let cursor = self.cursors.get(file).unwrap_or(0);
                if let Some(model) = self.codex_meta.get(file).and_then(|m| m.model.clone()) {
                    meta.model = Some(model);
                } else if cursor > 0 && cursor != *size {
                    if let Some(model) = read_codex_model(file, cursor).await {
                        meta.model = Some(model);
                    }
                }
                self.remember_codex_meta(file, meta);
            }
        }
        for (file, size) in codex {
            if self.commit_failed {
                return;
            }
            if self.last_size.get(file) == Some(size) {
                continue;
            }
            if let Err(e) = self.tail_codex_file(file, *size).await {
                tracing::debug!("usage tailer: codex file {} skipped: {e}", file.display());
                continue;
            }
            // Left unread for its owner: the next pass must try it again.
            if self.owner_wait.contains_key(file) {
                continue;
            }
            self.last_size.insert(file.clone(), *size);
        }
    }

    /// The journal is authoritative after migration. The snapshot includes held
    /// responses and correction baselines, so cursors can safely point past a
    /// held response and late corrections remain exact after restart.
    ///
    /// Initial commit writes the full baseline; every subsequent commit writes
    /// ONLY dirty cursor paths, dirty 256-key `SeenKeys` chunks, dirty
    /// `ResponseFolder`/`CodexCounterStore`/`CodexMeta` entries, and dirty
    /// native records via [`crate::ingestion::CheckpointEdits`].
    fn checkpoint(&self) -> serde_json::Value {
        let mut state = serde_json::json!({
            "version": 1, "folder": self.folder, "held": self.held, "held_attr": self.held_attr,
            "codex_meta": self.codex_meta, "held_providers": self.held_providers,
        });
        state["cursors"] = self.cursors.checkpoint();
        state["seen"] = self.seen.checkpoint();
        state["codex"] = self.codex_counters.checkpoint();
        state["import_gaps"] = serde_json::json!(&self.import_gaps);
        state
    }

    fn build_commit_payload(&self) -> (serde_json::Value, crate::ingestion::CheckpointEdits) {
        if !self.checkpoint_initialized {
            return (self.checkpoint(), self.native.checkpoint_edits());
        }
        let mut cp = serde_json::Map::new();
        if self.import_gaps.dirty {
            cp.insert("import_gaps".into(), serde_json::json!(&self.import_gaps));
        }
        if self.held_dirty {
            cp.insert("held".into(), serde_json::json!(&self.held));
            cp.insert("held_attr".into(), serde_json::json!(&self.held_attr));
            cp.insert(
                "held_providers".into(),
                serde_json::json!(&self.held_providers),
            );
        }
        let mut edits = if self.native.dirty {
            self.native.checkpoint_edits()
        } else {
            crate::ingestion::CheckpointEdits::default()
        };
        if self.cursors.is_dirty() {
            let dirty = self.cursors.dirty_checkpoint_entries();
            if dirty.iter().any(|(_, v)| v.is_some()) {
                edits.exact_deletes.push(vec!["cursors".into()]);
            }
            for (k, off) in dirty {
                edits.entries.push((
                    vec!["cursors".into(), k.to_owned()],
                    off.map(|v| serde_json::json!(v)),
                ));
            }
            if self.cursors.is_empty() {
                edits
                    .entries
                    .push((vec!["cursors".into()], Some(serde_json::json!({}))));
            }
        }
        if self.seen.has_pending() {
            let (offset_opt, chunks) = self.seen.dirty_checkpoint_chunks();
            if let Some(off) = offset_opt {
                edits.entries.push((
                    vec!["seen".into(), "offset".into()],
                    Some(serde_json::json!(off)),
                ));
            }
            if chunks.iter().any(|(_, v)| v.is_some()) {
                edits
                    .exact_deletes
                    .push(vec!["seen".into(), "chunks".into()]);
            }
            for (chunk_id, keys_opt) in chunks {
                edits.entries.push((
                    vec!["seen".into(), "chunks".into(), chunk_id.to_string()],
                    keys_opt.map(|k| serde_json::json!(k)),
                ));
            }
            if self.seen.is_empty() {
                edits.entries.push((
                    vec!["seen".into(), "chunks".into()],
                    Some(serde_json::json!({})),
                ));
            }
        }
        if self.folder.is_dirty() {
            let (clear_legacy_order, dirty) = self.folder.dirty_checkpoint_entries();
            if clear_legacy_order {
                edits
                    .exact_deletes
                    .push(vec!["folder".into(), "order".into()]);
            }
            if dirty.iter().any(|(_, v)| v.is_some()) {
                edits
                    .exact_deletes
                    .push(vec!["folder".into(), "recent".into()]);
            }
            for (k, val_opt) in dirty {
                edits.entries.push((
                    vec!["folder".into(), "recent".into(), k.to_owned()],
                    val_opt,
                ));
            }
        }
        if self.codex_counters.is_dirty() || self.codex_counters_dirty {
            let (clear_legacy_order, dirty) = self.codex_counters.dirty_checkpoint_entries();
            if clear_legacy_order {
                edits
                    .exact_deletes
                    .push(vec!["codex".into(), "order".into()]);
            }
            if dirty.iter().any(|(_, v)| v.is_some()) {
                edits
                    .exact_deletes
                    .push(vec!["codex".into(), "counters".into()]);
            }
            for (k, val_opt) in dirty {
                let path = vec!["codex".into(), "counters".into(), k.to_owned()];
                edits.subtree_deletes.push(path.clone());
                if let Some(val) = val_opt {
                    edits.entries.push((path, Some(val)));
                }
            }
            if self.codex_counters.is_empty() {
                edits.entries.push((
                    vec!["codex".into(), "counters".into()],
                    Some(serde_json::json!({})),
                ));
            }
        }
        if !self.codex_meta_dirty.is_empty() || !self.codex_meta_removed.is_empty() {
            if !self.codex_meta_dirty.is_empty() {
                edits.exact_deletes.push(vec!["codex_meta".into()]);
            }
            for p in &self.codex_meta_dirty {
                let ks = p.to_string_lossy().into_owned();
                let path = vec!["codex_meta".into(), ks];
                edits.subtree_deletes.push(path.clone());
                if let Some(meta) = self.codex_meta.get(p) {
                    edits.entries.push((path, Some(serde_json::json!(meta))));
                }
            }
            for p in &self.codex_meta_removed {
                edits
                    .subtree_deletes
                    .push(vec!["codex_meta".into(), p.to_string_lossy().into_owned()]);
            }
            if self.codex_meta.is_empty() {
                edits
                    .entries
                    .push((vec!["codex_meta".into()], Some(serde_json::json!({}))));
            }
        }
        (serde_json::Value::Object(cp), edits)
    }

    async fn compact_journal_on_startup(&self) {
        let Ok(journal) = self.usage.ingestion().await else {
            return;
        };
        let now_ms = chrono::Utc::now().timestamp_millis();
        let cutoff_ms = now_ms.saturating_sub(AGY_COMPACT_AFTER_MS);
        match journal.compact_native_ledger(cutoff_ms).await {
            Ok(stats) if stats.pruned_rows > 0 || stats.folded_legacy_rows > 0 => {
                tracing::info!(
                    pruned_conversations = stats.pruned_conversations,
                    pruned_rows = stats.pruned_rows,
                    folded_legacy_keys = stats.folded_legacy_keys,
                    folded_legacy_rows = stats.folded_legacy_rows,
                    "usage tailer: compacted native ingestion journal"
                );
            }
            Ok(_) => {}
            Err(e) => {
                tracing::warn!("usage tailer: native journal compaction skipped: {e}");
            }
        }
    }

    async fn read_tailer_checkpoint(&self) -> Result<Option<serde_json::Value>, String> {
        self.usage
            .ingestion()
            .await
            .map_err(|e| e.to_string())?
            .tailer_checkpoint()
            .await
            .map_err(|e| e.to_string())
    }

    fn restore_checkpoint(&mut self, mut state: serde_json::Value) -> Result<(), String> {
        if state["version"] != 1 {
            return Err("unsupported usage checkpoint version".into());
        }
        self.cursors
            .restore_checkpoint(state["cursors"].take())
            .map_err(|e| e.to_string())?;
        self.seen
            .restore_checkpoint(state["seen"].take())
            .map_err(|e| e.to_string())?;
        self.codex_counters
            .restore_checkpoint(state["codex"].take())
            .map_err(|e| e.to_string())?;
        self.import_gaps = match state.get_mut("import_gaps") {
            Some(value) => serde_json::from_value(value.take()).map_err(|e| e.to_string())?,
            None => Default::default(),
        };
        self.folder = serde_json::from_value(state["folder"].take()).map_err(|e| e.to_string())?;
        self.held = serde_json::from_value(state["held"].take()).map_err(|e| e.to_string())?;
        self.held_attr =
            serde_json::from_value(state["held_attr"].take()).map_err(|e| e.to_string())?;
        self.codex_meta =
            serde_json::from_value(state["codex_meta"].take()).map_err(|e| e.to_string())?;
        self.index_codex_parents();
        self.held_providers = match state.get_mut("held_providers") {
            Some(value) => serde_json::from_value(value.take()).map_err(|e| e.to_string())?,
            None => HashMap::new(),
        };
        self.native = match state.get_mut("native") {
            Some(value) => serde_json::from_value(value.take()).map_err(|e| e.to_string())?,
            None => native::NativeState::default(),
        };
        self.held_dirty = false;
        self.codex_meta_dirty.clear();
        self.codex_meta_removed.clear();
        self.codex_counters_dirty = false;
        self.checkpoint_initialized = true;
        self.held_grew = self
            .held
            .keys()
            .map(|p| (p.clone(), Instant::now()))
            .collect();
        Ok(())
    }

    async fn persist(&mut self) -> Result<(), String> {
        if self.checkpoint_initialized
            && !self.commit_failed
            && !self.cursors.is_dirty()
            && !self.seen.has_pending()
            && !self.folder.is_dirty()
            && !self.held_dirty
            && !self.codex_counters.is_dirty()
            && !self.codex_counters_dirty
            && !self.import_gaps.dirty
            && self.codex_meta_dirty.is_empty()
            && self.codex_meta_removed.is_empty()
            && !self.native.dirty
            && self.pending_events.is_empty()
        {
            return Ok(());
        }
        // Snapshot work once, before durable delivery. A failed metadata read
        // keeps counters, outbox and offsets together for the next retry.
        self.commit_failed = true;
        UsageEvent::attach_work(&self.pool, &mut self.pending_events)
            .await
            .map_err(|e| e.to_string())?;
        if self.import_gaps.dirty {
            self.import_gaps.attach(&self.pending_events);
        }
        // Serialization of the dirty state runs off the runtime worker too.
        let (checkpoint, edits) = blocking_io(|| self.build_commit_payload());
        self.usage
            .commit_ingestion_with_edits(checkpoint, edits, &self.pending_events)
            .await
            .map_err(|e| e.to_string())?;
        self.pending_events.clear();
        self.cursors.checkpoint_committed();
        self.seen.checkpoint_committed();
        self.folder.checkpoint_committed();
        self.codex_counters.checkpoint_committed();
        self.import_gaps.dirty = false;
        self.codex_counters_dirty = false;
        self.held_dirty = false;
        self.codex_meta_dirty.clear();
        self.codex_meta_removed.clear();
        if self.native.dirty || !self.checkpoint_initialized {
            self.native.checkpoint_committed();
        }
        self.commit_failed = false;
        self.checkpoint_initialized = true;
        Ok(())
    }

    /// Drop cursors (and cached codex metas / sizes) for transcripts that no
    /// longer exist — Claude prunes transcripts after ~30 days, which left over
    /// half the cursor map pointing at deleted files. A key missing from this
    /// scan's listing is only dropped after an explicit existence check, so a
    /// transient `read_dir` failure can never reset a live file's cursor.
    fn evict_dead_cursors(&mut self, claude: &[(PathBuf, u64)], codex: &[(PathBuf, u64)]) {
        let listed: HashSet<String> = claude
            .iter()
            .chain(codex.iter())
            .map(|(f, _)| f.to_string_lossy().into_owned())
            .collect();
        let candidates: Vec<String> = self
            .cursors
            .keys()
            .filter(|k| !listed.contains(*k))
            .map(str::to_string)
            .collect();
        if !candidates.is_empty() {
            let dead: HashSet<String> = blocking_io(|| {
                candidates
                    .into_iter()
                    .filter(|k| !Path::new(k).exists())
                    .collect()
            });
            if !dead.is_empty() {
                let removed = self.cursors.retain(|k| !dead.contains(k));
                tracing::debug!("usage tailer: evicted {removed} cursor(s) of deleted transcripts");
                // A deleted Grok `updates.jsonl` takes its per-turn
                // baselines with it (other providers' keys never match).
                let grok_root = self.grok_sessions_root();
                self.native.forget_grok_files(
                    dead.iter().filter(|f| Path::new(f).starts_with(&grok_root)),
                );
            }
        }
        if self.codex_meta.len() > codex.len() {
            let live: HashSet<&PathBuf> = codex.iter().map(|(f, _)| f).collect();
            let mut dropped = Vec::new();
            self.codex_meta.retain(|f, _| {
                if live.contains(f) {
                    true
                } else {
                    dropped.push(f.clone());
                    false
                }
            });
            for p in dropped {
                self.codex_meta_dirty.remove(&p);
                self.codex_meta_removed.insert(p);
            }
            self.index_codex_parents();
        }
        if self.last_size.len() > claude.len() + codex.len() {
            let live: HashSet<&PathBuf> =
                claude.iter().chain(codex.iter()).map(|(f, _)| f).collect();
            self.last_size.retain(|f, _| live.contains(f));
        }
        self.forget_stale_owner_waits();
    }

    /// Read only settings and home paths. Refreshing an alias can change
    /// attribution without changing the physical roots (shared home).
    async fn refresh_roots(&mut self) -> bool {
        let (home, data, env) = (
            self.home.clone(),
            self.data_dir.clone(),
            self.roots_env.clone(),
        );
        let providers = match otto_state::SettingsRepo::new(self.pool.clone())
            .get("providers")
            .await
        {
            Ok(specs) => specs.unwrap_or_default(),
            Err(e) => {
                tracing::warn!("usage tailer: provider settings unavailable: {e}");
                if !self.roots.claude.is_empty() {
                    return false;
                }
                serde_json::Value::Null
            }
        };
        let Ok((roots, families)) =
            tokio::task::spawn_blocking(move || homes::discover(&env, &home, &data, providers))
                .await
        else {
            tracing::warn!("usage tailer: home discovery failed");
            return false;
        };
        if families != self.provider_families {
            self.provider_families = families;
            self.attr = None;
        }
        let changed = self.roots != roots;
        self.roots = roots;
        changed
    }

    /// List both transcript trees (with sizes) in ONE blocking task.
    async fn list_files(&mut self) -> (Vec<(PathBuf, u64)>, Vec<(PathBuf, u64)>) {
        self.refresh_roots().await;
        let roots = self.roots.clone();
        match tokio::task::spawn_blocking(move || {
            #[cfg(unix)]
            let mut seen_inodes: HashSet<(u64, u64)> = HashSet::new();
            let mut seen_paths: HashSet<PathBuf> = HashSet::new();
            let mut unique = |files: Vec<ScannedFile>, out: &mut Vec<(PathBuf, u64)>| {
                for (path, size, ino) in files {
                    #[cfg(unix)]
                    if let Some(dev_ino) = ino {
                        if seen_inodes.insert(dev_ino) {
                            out.push((path, size));
                        }
                        continue;
                    }
                    #[cfg(not(unix))]
                    let _ = ino;
                    let identity = std::fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
                    if seen_paths.insert(identity) {
                        out.push((path, size));
                    }
                }
            };
            let (mut claude, mut codex) = (Vec::new(), Vec::new());
            for root in roots.claude_dirs() {
                unique(list_claude_files_under_with_ino(root), &mut claude);
            }
            for root in roots.codex_dirs() {
                unique(list_codex_files_under_with_ino(root), &mut codex);
            }
            (claude, codex)
        })
        .await
        {
            Ok(files) => files,
            Err(error) => {
                tracing::warn!("usage tailer: source discovery failed: {error}");
                (Vec::new(), Vec::new())
            }
        }
    }

    fn claude_provider(&self, file: &Path) -> String {
        self.roots
            .claude_root_of(file)
            .map(|root| root.label.clone())
            .unwrap_or_else(|| "claude".into())
    }

    fn set_cursor(&mut self, file: &Path, offset: u64) {
        self.cursors.set_if_changed(file, offset);
    }

    /// The cached attribution, (re)querying `sessions` only when there is
    /// none yet, a sessions write moved the generation since it was built
    /// (at most once per pass), or it is older than the ATTRIBUTION_TTL
    /// safety net.
    async fn attribution(&mut self) -> &Attribution {
        let stale = self
            .attr_built
            .is_none_or(|t| t.elapsed() >= ATTRIBUTION_TTL);
        let moved = !self.attr_fresh_this_pass && (self.generation)() != self.attr_gen;
        if self.attr.is_none() || stale || moved {
            self.rebuild_attribution().await;
        }
        self.attr.get_or_insert_with(Attribution::default)
    }

    async fn rebuild_attribution(&mut self) {
        // Read the generation first: a session written while the query runs
        // leaves the generation ahead of `attr_gen`, so its first miss
        // rebuilds again instead of being cached as "external".
        let generation = (self.generation)();
        let a = self.build_attribution().await;
        self.attr = Some(a);
        self.attr_built = Some(Instant::now());
        self.attr_gen = generation;
        self.attr_fresh_this_pass = true;
    }

    /// A lookup missed the cached index. Rebuild (once per pass) only if a
    /// sessions write happened since the index was built — a brand-new
    /// session, or a provider-session id stamped after spawn. A transcript
    /// that is simply not Otto's (external) misses forever without ever
    /// re-querying. Returns whether the index was rebuilt.
    async fn refresh_after_miss(&mut self) -> bool {
        if self.attr_fresh_this_pass || (self.generation)() == self.attr_gen {
            return false;
        }
        self.rebuild_attribution().await;
        true
    }

    /// Claude attribution: transcript stem → Otto session (miss-refreshing).
    async fn lookup_claude(&mut self, stem: &str) -> Option<SessionRef> {
        if let Some(s) = self.attribution().await.claude.get(stem) {
            return Some(s.clone());
        }
        if !self.refresh_after_miss().await {
            return None;
        }
        self.attr.as_ref()?.claude.get(stem).cloned()
    }

    fn remember_codex_meta(&mut self, file: &Path, m: crate::CodexMeta) {
        if let (Some(child), Some(parent)) = (&m.session_id, &m.parent_thread_id) {
            self.codex_parents.insert(child.clone(), parent.clone());
        }
        let pb = file.to_path_buf();
        self.codex_meta_removed.remove(&pb);
        self.codex_meta_dirty.insert(pb.clone());
        self.codex_meta.insert(pb, m);
    }

    fn index_codex_parents(&mut self) {
        self.codex_parents = self
            .codex_meta
            .values()
            .filter_map(|m| Some((m.session_id.clone()?, m.parent_thread_id.clone()?)))
            .collect();
    }

    /// Prefer the nearest explicitly owned ancestor. The bound also stops
    /// malformed cycles. Counters remain keyed by the individual child.
    fn codex_owner(&self, session_id: &str) -> Option<SessionRef> {
        let attr = self.attr.as_ref()?;
        let mut id = session_id;
        for _ in 0..32 {
            if let Some(owner) = attr.codex.get(id) {
                return Some(owner.clone());
            }
            id = self.codex_parents.get(id)?;
        }
        None
    }

    async fn lookup_codex(&mut self, session_id: &str) -> Option<SessionRef> {
        self.attribution().await;
        let found = self.codex_owner(session_id);
        if found.is_some() || !self.refresh_after_miss().await {
            return found;
        }
        self.codex_owner(session_id)
    }

    async fn maybe_reattribute_external(&mut self, raw_session_id: &str, owner: &SessionRef) {
        let workspace_id = owner.workspace_id.as_str();
        if raw_session_id.is_empty()
            || workspace_id.is_empty()
            || workspace_id == EXTERNAL_WORKSPACE
        {
            return;
        }
        let index = (
            owner.provider.clone(),
            raw_session_id.to_owned(),
            owner.otto_session_id.clone(),
        );
        if self.reattributed_ids.contains(&index) {
            return;
        }
        let mut target = UsageEvent {
            session_id: owner.otto_session_id.clone(),
            workspace_id: owner.workspace_id.clone(),
            provider: owner.provider.clone(),
            ..Default::default()
        };
        if let Err(e) = UsageEvent::attach_work(&self.pool, std::slice::from_mut(&mut target)).await
        {
            tracing::warn!("usage relink deferred: {e}");
            return;
        }
        self.import_gaps.relink(raw_session_id, &target);
        if let Some(n) = self
            .usage
            .reattribute_external_workspace(raw_session_id, &target)
            .await
        {
            if self.reattributed_ids.len() >= 10_000 {
                self.reattributed_ids.clear();
            }
            self.reattributed_ids.insert(index);
            if n > 0 {
                tracing::info!(
                    session_id = raw_session_id,
                    workspace_id,
                    days = n,
                    "usage tailer: re-attributed late external rows to Otto workspace"
                );
            }
        }
    }

    /// Rebuild exact provider-session attribution from the current session rows.
    async fn build_attribution(&mut self) -> Attribution {
        self.stats.attribution_builds += 1;
        let repo = SessionsRepo::new(self.pool.clone());
        let rows = match repo.list_usage_attribution().await {
            Ok(rows) => rows,
            Err(e) => {
                tracing::warn!("usage tailer: attribution query failed: {e}");
                return Attribution::default();
            }
        };
        let mut attr = Attribution::default();
        let mut families = self.provider_families.clone();
        // Only rows with a provider-session id can be looked up; the rest
        // (most of a long install's history) build nothing, not even a ref.
        for r in rows {
            let Some(psid) = r.provider_session_id.filter(|p| !p.is_empty()) else {
                continue;
            };
            let sref = SessionRef {
                otto_session_id: r.id,
                workspace_id: r.workspace_id,
                provider: r.provider,
            };
            // Retained sessions can outlive their provider configuration.
            // Infer known slugs once per rebuild, including historical aliases.
            let family = if let Some(existing) = families.get(sref.provider.as_str()) {
                existing.clone()
            } else {
                let inferred = otto_core::provider::infer_model_family(None, "", &sref.provider)
                    .unwrap_or_default();
                families.insert(sref.provider.clone(), inferred.clone());
                inferred
            };
            match family.as_str() {
                "claude" => attr.claude.insert(psid, sref),
                "codex" => attr.codex.insert(psid, sref),
                "muse" | "agy" | "grok" => attr
                    .by_provider_identity
                    .insert((family.clone(), psid), sref),
                _ => None,
            };
        }
        attr
    }

    // ── Claude ────────────────────────────────────────────────────────────────

    /// Tail one claude transcript. Returns `Ok(true)` when it had new lines.
    /// Parsing runs on the blocking pool with the read; reads are capped at
    /// READ_WINDOW per call, so a large catch-up streams in windows.
    async fn tail_claude_file(&mut self, file: &Path, size: u64) -> Result<bool, String> {
        let mut any = false;
        loop {
            let Some((lines, new_offset, more)) = self
                .read_new_lines(
                    file,
                    size,
                    parse_claude_line,
                    Some(oversized::parse_claude_oversized),
                )
                .await?
            else {
                return Ok(any);
            };
            any = true;

            // Filename stem is the CLI's session uuid (= provider_session_id);
            // a subagent transcript bills to its parent session.
            let stem = claude_session_stem(file);
            let (ids, provider) = match self.lookup_claude(&stem).await {
                Some(s) => {
                    self.maybe_reattribute_external(&stem, &s).await;
                    ((s.workspace_id, s.otto_session_id), s.provider)
                }
                None => (
                    (EXTERNAL_WORKSPACE.to_string(), stem.clone()),
                    self.claude_provider(file),
                ),
            };

            // One API response = many lines (content blocks, streamed
            // partials, resume replays), billed once — the folder counts each
            // response once with its FINAL usage (see `ResponseFolder`).
            let had_held = self.held.contains_key(file);
            let mut held = self.held.remove(file);
            let mut out: Vec<ClaudeLine> = Vec::new();
            for (line_start, parsed) in lines {
                self.folder
                    .push(&mut held, parsed, line_start, &mut self.seen, &mut out);
            }
            if let Some(h) = held {
                self.held.insert(file.to_path_buf(), h);
                self.held_attr.insert(file.to_path_buf(), ids.clone());
                self.held_providers
                    .insert(file.to_path_buf(), provider.clone());
                self.held_dirty = true;
            } else {
                if had_held {
                    self.held_dirty = true;
                }
                self.held_attr.remove(file);
                self.held_providers.remove(file);
            }
            for line in out {
                self.record_claude(line, &ids, &provider, file);
            }
            self.set_cursor(file, new_offset);
            if !more {
                return Ok(true);
            }
            self.persist().await?;
        }
    }

    /// Count every held response whose file passes `which`.
    fn release_held(&mut self, which: impl Fn(&Path) -> bool) {
        let files: Vec<PathBuf> = self.held.keys().filter(|f| which(f)).cloned().collect();
        for f in files {
            let mut held = self.held.remove(&f);
            self.held_dirty = true;
            let ids = self
                .held_attr
                .remove(&f)
                .unwrap_or_else(|| (EXTERNAL_WORKSPACE.to_string(), claude_session_stem(&f)));
            let provider = self
                .held_providers
                .remove(&f)
                .unwrap_or_else(|| self.claude_provider(&f));
            let mut out = Vec::new();
            self.folder.release(&mut held, &mut self.seen, &mut out);
            // The persisted cursor floor moves on with the next save.
            self.cursors.mark_dirty(&f);
            for line in out {
                self.record_claude(line, &ids, &provider, &f);
            }
        }
    }

    /// Only account roots carry a login. A custom provider label or
    /// workspace path is never evidence of a particular subscription.
    fn account_for_file(&self, file: &Path) -> String {
        self.roots
            .claude
            .iter()
            .chain(&self.roots.codex)
            .find(|r| r.kind == RootKind::Account && file.starts_with(&r.dir))
            .and_then(|r| r.dir.parent()?.file_name()?.to_str())
            .unwrap_or_default()
            .to_owned()
    }

    fn record_claude(
        &mut self,
        line: ClaudeLine,
        ids: &(String, String),
        provider: &str,
        file: &Path,
    ) {
        let usage = line.usage;
        let cost = crate::estimate_cost_with_1h(
            &usage.model,
            usage.input,
            usage.output,
            usage.cache_read,
            usage.cache_write,
            line.cache_write_1h,
        );
        self.pending_events.push(UsageEvent {
            ts: line.timestamp,
            account_id: self.account_for_file(file),
            cache_write_1h_tokens: line.cache_write_1h,
            workspace_id: ids.0.clone(),
            session_id: ids.1.clone(),
            provider: provider.to_string(),
            model: usage.model,
            kind: "completion".to_string(),
            input_tokens: usage.input,
            output_tokens: usage.output,
            cache_read_tokens: usage.cache_read,
            cache_write_tokens: usage.cache_write,
            cost_usd: cost,
            duration_ms: 0,
            ..Default::default()
        });
    }

    // ── Codex ─────────────────────────────────────────────────────────────────

    async fn tail_codex_file(&mut self, file: &Path, size: u64) -> Result<(), String> {
        // Growth check FIRST: an unchanged rollout costs nothing — no head read,
        // no 18 KB session_meta parse.
        let cursor = self.cursors.get(file).unwrap_or(0);
        if cursor == size {
            return Ok(());
        }
        // The session_meta (id + cwd + model) lives on the first line and never
        // changes; read it once per file (just the head) and cache it.
        let meta = match self.codex_meta.get(file) {
            Some(m) => Some(m.clone()),
            None => {
                let mut m = read_codex_meta(file).await;
                if let Some(meta) = &mut m {
                    if let Some(model) = read_codex_model(file, cursor).await {
                        meta.model = Some(model);
                    }
                }
                if let Some(m) = &m {
                    self.remember_codex_meta(file, m.clone());
                }
                m
            }
        };
        let thread_uuid = codex_thread_uuid(file);
        let codex_session_id = meta
            .as_ref()
            .and_then(|m| m.session_id.clone())
            .unwrap_or_else(|| thread_uuid.clone());
        let mut model = meta
            .as_ref()
            .and_then(|m| m.model.clone())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| CODEX_FALLBACK_MODEL.to_string());

        let mut consumed = false;
        loop {
            let Some((totals, new_offset, more)) = self
                .read_new_lines(file, size, parse_codex_record, None)
                .await?
            else {
                return Ok(());
            };
            let mut sref = self.lookup_codex(&codex_session_id).await;
            if sref.is_none() {
                if let Some(claude_sid) = meta
                    .as_ref()
                    .and_then(|m| m.cwd.as_deref())
                    .and_then(extract_claude_scratchpad_session_id)
                {
                    if let Some(mut claude_owner) = self.lookup_claude(&claude_sid).await {
                        claude_owner.provider = "codex".into();
                        sref = Some(claude_owner);
                    }
                }
            }
            // The manager learns a codex id from this very rollout, after the
            // CLI wrote it: a young rollout nobody owns yet stays unread (no
            // baseline, cursor or event moves) and is retried next pass.
            if sref.is_none() && !consumed && self.wait_for_owner(file).await {
                self.pin_codex_for_owner(file, &codex_session_id);
                return Ok(());
            }
            self.owner_wait.remove(file);
            if let Some(ref s) = sref {
                self.maybe_reattribute_external(&thread_uuid, s).await;
                if codex_session_id != thread_uuid {
                    self.maybe_reattribute_external(&codex_session_id, s).await;
                }
            }
            let provider = sref
                .as_ref()
                .map(|s| s.provider.as_str())
                .or_else(|| {
                    self.roots
                        .codex
                        .iter()
                        .find(|r| file.starts_with(&r.dir))
                        .map(|r| r.label.as_str())
                })
                .unwrap_or("codex");
            for (_, record) in totals {
                if let Some(m) = record.model {
                    model = m;
                }
                let Some(mut total) = record.usage else {
                    continue;
                };
                total.model = model.clone();
                self.codex_counters_dirty = true;
                let snapshot = total
                    .input
                    .saturating_add(total.cache_read)
                    .saturating_add(total.output);
                let Some(parsed) = self.codex_counters.apply(&codex_session_id, &total) else {
                    if let Some(last) = record.last_tokens {
                        self.import_gaps
                            .observe(&codex_session_id, snapshot, last, None);
                    }
                    continue;
                };
                let (workspace_id, session_id) = match &sref {
                    Some(s) => (s.workspace_id.clone(), s.otto_session_id.clone()),
                    None => (EXTERNAL_WORKSPACE.to_string(), thread_uuid.clone()),
                };
                let cost = estimate_cost(
                    &parsed.model,
                    parsed.input,
                    parsed.output,
                    parsed.cache_read,
                    parsed.cache_write,
                );
                let event = UsageEvent {
                    ts: record.timestamp,
                    account_id: self.account_for_file(file),
                    workspace_id,
                    session_id,
                    provider: provider.to_string(),
                    model: parsed.model,
                    kind: "completion".to_string(),
                    input_tokens: parsed.input,
                    output_tokens: parsed.output,
                    cache_read_tokens: parsed.cache_read,
                    cache_write_tokens: parsed.cache_write,
                    cost_usd: cost,
                    duration_ms: 0,
                    ..Default::default()
                };
                if let Some(last) = record.last_tokens {
                    if self.usage.recording_enabled() {
                        self.import_gaps.observe(
                            &codex_session_id,
                            snapshot,
                            last,
                            Some((self.pending_events.len(), &event)),
                        );
                    }
                }
                self.pending_events.push(event);
            }
            let entry = self.codex_meta.entry(file.to_path_buf()).or_default();
            if entry.model.as_deref() != Some(model.as_str()) {
                entry.model = Some(model.clone());
                let pb = file.to_path_buf();
                self.codex_meta_removed.remove(&pb);
                self.codex_meta_dirty.insert(pb);
            }
            self.set_cursor(file, new_offset);
            consumed = true;
            if !more {
                return Ok(());
            }
            self.persist().await?;
        }
    }

    // ── Shared I/O ──────────────────────────────────────────────────────────

    /// Read (and `parse`, on the blocking pool) the complete lines of `file`
    /// from its cursor, at most READ_WINDOW bytes per call. Returns each
    /// parsed line with its start offset, the offset just past the last
    /// consumed newline, and whether more bytes remain past the window.
    /// `Ok(None)` when there's nothing new (or only a partial trailing line).
    /// Handles truncation/rotation by restarting from 0. `size` comes from the
    /// pass's stat.
    async fn read_new_lines<T: Send + 'static>(
        &mut self,
        file: &Path,
        size: u64,
        parse: impl Fn(&str) -> Option<T> + Send + 'static,
        oversized: Option<OversizedParse<T>>,
    ) -> Result<Option<(Vec<(u64, T)>, u64, bool)>, String> {
        let mut cursor = self.cursors.get(file).unwrap_or(0);
        if cursor > size {
            // Truncated / rotated under us — restart from the top.
            cursor = 0;
        }
        if size <= cursor {
            return Ok(None);
        }
        self.stats.range_reads += 1;
        let path = file.to_path_buf();
        tokio::task::spawn_blocking(move || {
            read_lines_window(&path, cursor, size, READ_WINDOW, parse, oversized)
        })
        .await
        .map_err(|e| format!("join: {e}"))?
    }
}

/// Reconstruct only when importing an old cursor or seeing a rollout for the
/// first time. Streaming keeps memory bounded even for a large transcript.
async fn read_codex_model(file: &Path, before: u64) -> Option<String> {
    let path = file.to_path_buf();
    tokio::task::spawn_blocking(move || {
        use std::io::{BufRead, BufReader, Read};
        let file = std::fs::File::open(path).ok()?;
        let mut model = None;
        for line in BufReader::new(file.take(before)).lines() {
            let Ok(line) = line else { break };
            if let Some(m) = parse_codex_model_line(&line) {
                model = Some(m);
            }
        }
        model
    })
    .await
    .ok()
    .flatten()
}

/// FSEvents (notify) watcher over the transcript roots, feeding a dirty set.
struct TranscriptWatch {
    watcher: notify::RecommendedWatcher,
    watched: HashSet<PathBuf>,
}

impl TranscriptWatch {
    /// `None` when the platform watcher can't be created (→ 20 s polling).
    fn new(dirty: Arc<std::sync::Mutex<DirtySet>>, wake: Arc<Notify>) -> Option<Self> {
        let watcher = notify::recommended_watcher(move |res: notify::Result<notify::Event>| {
            let mut d = dirty.lock().unwrap_or_else(|e| e.into_inner());
            match res {
                Ok(ev) => {
                    if matches!(ev.kind, notify::EventKind::Access(_)) {
                        return;
                    }
                    if ev.need_rescan() {
                        d.rescan = true;
                    }
                    let mut hit = ev.need_rescan();
                    for p in ev.paths {
                        // Transcripts / Grok updates, and Antigravity's
                        // SQLite DB + WAL.
                        if p.extension()
                            .is_some_and(|x| x == "jsonl" || x == "db" || x == "db-wal")
                        {
                            d.paths.insert(p);
                            hit = true;
                        }
                    }
                    if !hit {
                        return;
                    }
                }
                Err(_) => d.rescan = true,
            }
            drop(d);
            wake.notify_one();
        })
        .map_err(|e| tracing::warn!("usage tailer: no FSEvents watcher ({e}); polling every 20 s"))
        .ok()?;
        Some(Self {
            watcher,
            watched: HashSet::new(),
        })
    }

    /// Watch every root that exists and isn't watched yet (a missing
    /// `~/.codex/sessions` is picked up once the CLI creates it).
    /// Return true when a directory just became watchable. Its first write
    /// may already have happened before watch() registered the path.
    fn ensure_roots(&mut self, roots: &[PathBuf]) -> bool {
        use notify::Watcher;
        let mut added = false;
        let desired: HashSet<_> = roots.iter().collect();
        self.watched.retain(|path| {
            if desired.contains(path) {
                return true;
            }
            let _ = self.watcher.unwatch(path);
            false
        });
        for root in roots {
            if self.watched.contains(root) || !root.is_dir() {
                continue;
            }
            match self.watcher.watch(root, notify::RecursiveMode::Recursive) {
                Ok(()) => {
                    self.watched.insert(root.clone());
                    added = true;
                }
                Err(e) => tracing::warn!("usage tailer: cannot watch {}: {e}", root.display()),
            }
        }
        added
    }
}

/// `<claude_root>/<project>/<sid>.jsonl` or
/// `<claude_root>/<project>/<sid>/subagents/<agent>.jsonl`.
fn is_claude_transcript(root: &Path, p: &Path) -> bool {
    let Ok(rel) = p.strip_prefix(root) else {
        return false;
    };
    if rel.extension().is_none_or(|x| x != "jsonl") {
        return false;
    }
    let parts: Vec<_> = rel.components().collect();
    match parts.len() {
        2 => true,
        4 => parts[2].as_os_str() == "subagents",
        _ => false,
    }
}

/// `<codex_root>/YYYY/MM/DD/rollout-*.jsonl`.
fn is_codex_rollout(root: &Path, p: &Path) -> bool {
    let Ok(rel) = p.strip_prefix(root) else {
        return false;
    };
    rel.components().count() == 4
        && rel.extension().is_some_and(|x| x == "jsonl")
        && rel
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.starts_with("rollout-"))
}

/// Hard ceiling on buffering a single transcript line in memory before
/// falling back to bounded streaming skip-to-newline. Normal usage lines are
/// a few KB; giant tool-result lines (e.g. screenshots or raw dumps) carry no
/// token usage and must never balloon daemon RAM.
const MAX_LINE_BYTES: u64 = READ_WINDOW;

/// Streaming scan chunk size when skipping an oversized single line.
const OVERSIZED_SCAN_CHUNK: usize = 64 * 1024;

/// Streams a line longer than `MAX_LINE_BYTES` (the line's bytes only) into a
/// `T`, so its fields are not lost to the oversized-line skip.
type OversizedParse<T> = fn(&mut dyn std::io::Read) -> Option<T>;

/// One bounded window of `file[cursor..size]`: complete lines only, parsed.
/// Widens up to `MAX_LINE_BYTES` when a line exceeds `window`; a single line
/// longer than `MAX_LINE_BYTES` drops its buffer and streams forward in fixed
/// 64 KiB chunks to the next newline (advancing only once complete). Blocking.
#[allow(clippy::type_complexity)]
fn read_lines_window<T>(
    path: &Path,
    cursor: u64,
    size: u64,
    window: u64,
    parse: impl Fn(&str) -> Option<T>,
    oversized: Option<OversizedParse<T>>,
) -> Result<Option<(Vec<(u64, T)>, u64, bool)>, String> {
    read_lines_window_with_cap(
        path,
        cursor,
        size,
        window,
        MAX_LINE_BYTES.max(window),
        parse,
        oversized,
    )
}

#[allow(clippy::type_complexity)]
fn read_lines_window_with_cap<T>(
    path: &Path,
    cursor: u64,
    size: u64,
    mut window: u64,
    max_line: u64,
    parse: impl Fn(&str) -> Option<T>,
    oversized: Option<OversizedParse<T>>,
) -> Result<Option<(Vec<(u64, T)>, u64, bool)>, String> {
    use std::io::{Read, Seek, SeekFrom};
    if size <= cursor {
        return Ok(None);
    }
    let mut f = std::fs::File::open(path).map_err(|e| e.to_string())?;
    f.seek(SeekFrom::Start(cursor)).map_err(|e| e.to_string())?;
    let cap = max_line.max(window).max(1);
    let mut buf: Vec<u8> = Vec::new();
    let (last_nl, end) = loop {
        let end = size.min(cursor.saturating_add(window));
        let want = usize::try_from(end.saturating_sub(cursor)).unwrap_or(usize::MAX);
        let have = buf.len();
        buf.resize(want, 0);
        f.read_exact(&mut buf[have..]).map_err(|e| e.to_string())?;
        if let Some(pos) = buf.iter().rposition(|&b| b == b'\n') {
            break (pos, end);
        }
        if end >= size {
            return Ok(None); // no complete line yet
        }
        if window >= cap {
            // Single line exceeds `cap`: drop the large buffer immediately and
            // stream forward in bounded chunks until the terminating newline.
            drop(buf);
            let mut pos = end;
            let mut chunk = vec![0u8; OVERSIZED_SCAN_CHUNK];
            while pos < size {
                let to_read = usize::try_from(size.saturating_sub(pos))
                    .unwrap_or(chunk.len())
                    .min(chunk.len());
                f.read_exact(&mut chunk[..to_read])
                    .map_err(|e| e.to_string())?;
                if let Some(rel) = chunk[..to_read].iter().position(|&b| b == b'\n') {
                    let consumed = pos.saturating_add(rel as u64).saturating_add(1);
                    let more = consumed < size;
                    // The line is complete: stream-parse just the usage fields
                    // (bounded memory) instead of dropping the response.
                    let parsed = oversized.and_then(|p| {
                        let mut f = std::fs::File::open(path).ok()?;
                        f.seek(SeekFrom::Start(cursor)).ok()?;
                        let mut r = std::io::BufReader::with_capacity(
                            OVERSIZED_SCAN_CHUNK,
                            f.take(consumed.saturating_sub(cursor)),
                        );
                        p(&mut r)
                    });
                    tracing::debug!(
                        path = %path.display(),
                        bytes = consumed.saturating_sub(cursor),
                        parsed = parsed.is_some(),
                        "usage tailer: oversized transcript line"
                    );
                    let lines = parsed.map(|t| vec![(cursor, t)]).unwrap_or_default();
                    return Ok(Some((lines, consumed, more)));
                }
                pos = pos.saturating_add(to_read as u64);
            }
            return Ok(None); // oversized line still incomplete (no newline yet)
        }
        window = window.saturating_mul(2).min(cap);
    };
    buf.truncate(last_nl + 1);
    let consumed = cursor.saturating_add(buf.len() as u64);
    // More only when the window — not a trailing partial line — stopped us.
    let more = end < size;
    // One copy at most: valid UTF-8 (the norm) is reused in place.
    let text = match String::from_utf8(buf) {
        Ok(t) => t,
        Err(e) => String::from_utf8_lossy(e.as_bytes()).into_owned(),
    };
    let mut out = Vec::new();
    let mut offset = cursor;
    for line in text.split_inclusive('\n') {
        let start = offset;
        offset += line.len() as u64;
        if let Some(v) = parse(line) {
            out.push((start, v));
        }
    }
    Ok(Some((out, consumed, more)))
}

// ---------------------------------------------------------------------------
// Free helpers (filesystem, run on blocking threads to keep the loop snappy)
// ---------------------------------------------------------------------------

/// Run short synchronous file I/O (state-file saves, existence checks) without
/// parking a runtime worker: `block_in_place` hands the worker's other tasks
/// off on the multi-thread runtime; on a current-thread runtime (unit tests)
/// it just runs inline.
fn blocking_io<R>(f: impl FnOnce() -> R) -> R {
    match tokio::runtime::Handle::try_current() {
        Ok(h) if h.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread => {
            tokio::task::block_in_place(f)
        }
        _ => f(),
    }
}

/// All claude transcript files with their sizes:
/// `<home>/.claude/projects/*/*.jsonl` plus subagent transcripts
/// `<home>/.claude/projects/*/*/subagents/*.jsonl`. Blocking — call off the
/// runtime.
#[cfg(test)]
fn list_claude_files(home: &Path) -> Vec<(PathBuf, u64)> {
    list_claude_files_under_with_ino(&home.join(".claude/projects"))
        .into_iter()
        .map(|(p, sz, _)| (p, sz))
        .collect()
}

type ScannedFile = (PathBuf, u64, Option<(u64, u64)>);

fn list_claude_files_under_with_ino(root: &Path) -> Vec<ScannedFile> {
    let mut out = Vec::new();
    for project in read_subdirs(root) {
        out.extend(read_files_with_ext(&project, "jsonl", |_| true));
        for session in read_subdirs(&project) {
            out.extend(read_files_with_ext(
                &session.join("subagents"),
                "jsonl",
                |_| true,
            ));
        }
    }
    out
}

/// The claude session a transcript bills to: the file stem for a top-level
/// `<sid>.jsonl`, the parent `<sid>` for `<sid>/subagents/<agent>.jsonl`.
fn claude_session_stem(file: &Path) -> String {
    let parent = file.parent();
    if parent.and_then(|p| p.file_name()).and_then(|n| n.to_str()) == Some("subagents") {
        if let Some(sid) = parent.and_then(|p| p.parent()).and_then(|p| p.file_name()) {
            return sid.to_string_lossy().into_owned();
        }
    }
    file.file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default()
}

#[cfg(test)]
fn list_codex_files_under(root: &Path) -> Vec<(PathBuf, u64)> {
    list_codex_files_under_with_ino(root)
        .into_iter()
        .map(|(p, sz, _)| (p, sz))
        .collect()
}

/// All codex rollout files under one sessions root, with their sizes and unix
/// `(dev, ino)` identity: `<root>/*/*/*/rollout-*.jsonl`. Blocking — call off
/// the runtime.
fn list_codex_files_under_with_ino(root: &Path) -> Vec<ScannedFile> {
    let mut out = Vec::new();
    for y in read_subdirs(root) {
        for m in read_subdirs(&y) {
            for d in read_subdirs(&m) {
                out.extend(read_files_with_ext(&d, "jsonl", |n| {
                    n.starts_with("rollout-")
                }));
            }
        }
    }
    out
}

/// Immediate subdirectories of `dir` (empty on any error).
#[allow(clippy::disallowed_methods)] // sync helper: list_claude_files/list_codex_files only run inside spawn_blocking
fn read_subdirs(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter(|e| e.file_type().map(|t| t.is_dir()).unwrap_or(false))
        .map(|e| e.path())
        .collect()
}

/// Files in `dir` with the given extension whose name passes `name_ok`, with
/// their sizes (non-recursive; empty on any error; unstat-able files skipped).
#[allow(clippy::disallowed_methods)] // sync helper: list_claude_files/list_codex_files only run inside spawn_blocking
fn read_files_with_ext(dir: &Path, ext: &str, name_ok: impl Fn(&str) -> bool) -> Vec<ScannedFile> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter_map(|e| {
            let p = e.path();
            if p.extension().and_then(|x| x.to_str()) != Some(ext) {
                return None;
            }
            if !p
                .file_name()
                .and_then(|n| n.to_str())
                .map(&name_ok)
                .unwrap_or(false)
            {
                return None;
            }
            // `metadata` follows symlinks like the old `tokio::fs::metadata`,
            // and extracts `(dev, ino)` in the same syscall so `unique` skips a
            // second stat per file.
            let meta = std::fs::metadata(&p).ok()?;
            let len = meta.len();
            #[cfg(unix)]
            let ino = {
                use std::os::unix::fs::MetadataExt;
                Some((meta.dev(), meta.ino()))
            };
            #[cfg(not(unix))]
            let ino = None;
            Some((p, len, ino))
        })
        .collect()
}

/// Events handed from the rebuild scan to the inserter per batch.
#[cfg(test)]
const REBUILD_BATCH: usize = 5_000;

/// Stream `file`'s complete lines (up to its last `\n`) through `f(offset,
/// line)` with a bounded buffer. Returns the offset just past the last
/// newline (0 if none). Blocking.
#[cfg(test)]
fn for_each_complete_line(file: &Path, mut f: impl FnMut(u64, &str)) -> std::io::Result<u64> {
    for_each_complete_line_until(file, |off, line| {
        f(off, line);
        true
    })
}

/// [`for_each_complete_line`] that stops as soon as `f` returns `false`.
#[cfg(test)]
fn for_each_complete_line_until(
    file: &Path,
    mut f: impl FnMut(u64, &str) -> bool,
) -> std::io::Result<u64> {
    use std::io::BufRead;
    let file = std::fs::File::open(file)?;
    let mut r = std::io::BufReader::with_capacity(256 * 1024, file);
    let mut buf: Vec<u8> = Vec::with_capacity(64 * 1024);
    let mut offset = 0u64;
    loop {
        buf.clear();
        let n = r.read_until(b'\n', &mut buf)?;
        if n == 0 || buf.last() != Some(&b'\n') {
            // EOF, or a trailing partial line still being written.
            return Ok(offset);
        }
        let line = String::from_utf8_lossy(&buf);
        let more = f(offset, &line);
        offset += n as u64;
        if !more {
            return Ok(offset);
        }
        if buf.capacity() > 8 * 1024 * 1024 {
            buf = Vec::with_capacity(64 * 1024); // drop a one-off giant line
        }
    }
}

/// Rebuild pass 1: how many files hold usage lines, and the oldest event
/// date. Transcripts are append-only and chronological (a resumed session's
/// replayed history comes first), so each file is read only up to its FIRST
/// timestamped usage line — pass 1 is O(files × head) instead of a second
/// full parse of every transcript (R7).
#[cfg(test)]
fn rebuild_min_date(files: &[PathBuf]) -> (usize, Option<String>) {
    let mut n = 0usize;
    let mut min_date: Option<String> = None;
    for file in files {
        let mut has_usage = false;
        let _ = for_each_complete_line_until(file, |_, line| {
            let Some(parsed) = parse_claude_line(line) else {
                return true;
            };
            has_usage = true;
            let Some(date) = parsed.timestamp.as_deref().and_then(|t| t.get(..10)) else {
                return true; // keep looking for a dated line
            };
            if min_date.as_deref().is_none_or(|m| date < m) {
                min_date = Some(date.to_string());
            }
            false
        });
        n += usize::from(has_usage);
    }
    (n, min_date)
}

/// What rebuild pass 2 hands back to the tailer once every batch was sent.
#[derive(Default)]
#[cfg(test)]
struct RebuildOut {
    /// False when the inserter hung up (an insert failed) mid-scan.
    completed: bool,
    offsets: Vec<(PathBuf, u64)>,
    /// Every counted response key's hash, oldest first (for the seen set).
    keys: Vec<u128>,
    /// The newest counted responses (for late-line corrections).
    recent: std::collections::VecDeque<(String, ClaudeLine)>,
}

/// Rebuild pass 2: parse every file, fold each response's lines into its
/// FINAL (field-wise max) usage, count each response once across files, and
/// send the events in batches. Blocking.
///
/// A response's lines live in one file (replays into a resumed session carry
/// the same final usage), so open responses are folded per file and only a
/// 16-byte hash per counted key is kept across files.
#[cfg(test)]
fn rebuild_events(
    files: &[PathBuf],
    attr: &HashMap<String, (String, String)>,
    tx: tokio::sync::mpsc::Sender<Vec<UsageEvent>>,
) -> RebuildOut {
    let mut out = RebuildOut::default();
    let mut counted: HashSet<u128> = HashSet::new();
    let mut batch: Vec<UsageEvent> = Vec::with_capacity(REBUILD_BATCH);
    for file in files {
        let stem = claude_session_stem(file);
        let (workspace_id, session_id) = attr
            .get(&stem)
            .cloned()
            .unwrap_or_else(|| (EXTERNAL_WORKSPACE.to_string(), stem.clone()));
        // This file's responses in first-seen order; key hash → index.
        let mut lines: Vec<(Option<String>, ClaudeLine)> = Vec::new();
        let mut open: HashMap<u128, usize> = HashMap::new();
        let res = for_each_complete_line(file, |_, line| {
            let Some(parsed) = parse_claude_line(line) else {
                return;
            };
            match parsed.dedup_key.as_deref().map(crate::seen_key_hash) {
                Some(h) if counted.contains(&h) => {} // replay of an earlier file
                Some(h) => match open.get(&h) {
                    Some(&i) => crate::merge_max(&mut lines[i].1, &parsed),
                    None => {
                        open.insert(h, lines.len());
                        lines.push((parsed.dedup_key.clone(), parsed));
                    }
                },
                None => lines.push((None, parsed)),
            }
        });
        let end = match res {
            Ok(end) => end,
            Err(e) => {
                tracing::debug!("usage tailer: rebuild skipped {}: {e}", file.display());
                continue;
            }
        };
        out.offsets.push((file.clone(), end));
        for (key, line) in lines {
            if let Some(k) = &key {
                let h = crate::seen_key_hash(k);
                counted.insert(h);
                out.keys.push(h);
                out.recent.push_back((k.clone(), line.clone()));
                if out.recent.len() > RECENT_RESPONSES_CAP {
                    out.recent.pop_front();
                }
            }
            let u = &line.usage;
            batch.push(UsageEvent {
                ts: line.timestamp.clone(),
                cache_write_1h_tokens: line.cache_write_1h,
                workspace_id: workspace_id.clone(),
                session_id: session_id.clone(),
                provider: "claude".to_string(),
                model: u.model.clone(),
                kind: "completion".to_string(),
                input_tokens: u.input,
                output_tokens: u.output,
                cache_read_tokens: u.cache_read,
                cache_write_tokens: u.cache_write,
                cost_usd: crate::estimate_cost_with_1h(
                    &u.model,
                    u.input,
                    u.output,
                    u.cache_read,
                    u.cache_write,
                    line.cache_write_1h,
                ),
                duration_ms: 0,
                ..Default::default()
            });
            if batch.len() >= REBUILD_BATCH {
                let full = std::mem::replace(&mut batch, Vec::with_capacity(REBUILD_BATCH));
                if tx.blocking_send(full).is_err() {
                    return out; // inserter failed: completed stays false
                }
            }
        }
    }
    if !batch.is_empty() && tx.blocking_send(batch).is_err() {
        return out;
    }
    out.completed = true;
    out
}

/// Read just the first line of a codex rollout file and parse its session_meta.
/// Reads a bounded head (the meta line is small) to avoid loading large files.
async fn read_codex_meta(file: &Path) -> Option<crate::CodexMeta> {
    use std::io::{BufRead, BufReader, Read};
    let path = file.to_path_buf();
    // Base instructions can exceed 64 KiB. Grow only to the first line,
    // keep a hard ceiling, and decode large headers off the async runtime.
    tokio::task::spawn_blocking(move || {
        let f = std::fs::File::open(&path).ok()?;
        let mut head = String::new();
        BufReader::new(f.take(4 * 1024 * 1024))
            .read_line(&mut head)
            .ok()?;
        parse_codex_session_meta(&head)
    })
    .await
    .ok()?
}

/// Search backward through a bounded tail of a rollout for its newest
/// cumulative token snapshot. The first 512 KiB normally contains one; the
/// wider ceiling handles a large final tool result without loading multi-GB
/// rollouts in full.
async fn read_last_codex_usage(file: &Path, model: &str) -> Option<crate::ParsedUsage> {
    use std::io::{Read, Seek, SeekFrom};
    const CHUNK_BYTES: u64 = 512 * 1024;
    const MAX_BYTES: u64 = 16 * 1024 * 1024;
    const OVERLAP: u64 = 16 * 1024;
    let path = file.to_path_buf();
    let model = model.to_string();
    tokio::task::spawn_blocking(move || -> Option<crate::ParsedUsage> {
        let mut f = std::fs::File::open(&path).ok()?;
        let size = f.metadata().ok()?.len();
        let floor = size.saturating_sub(MAX_BYTES);
        let mut end = size;
        while end > floor {
            let start = end.saturating_sub(CHUNK_BYTES).max(floor);
            f.seek(SeekFrom::Start(start)).ok()?;
            let mut buf = vec![0u8; (end - start) as usize];
            f.read_exact(&mut buf).ok()?;
            let text = String::from_utf8_lossy(&buf);
            if let Some(total) = text
                .lines()
                .rev()
                .find_map(|line| parse_codex_line(line, &model))
            {
                return Some(total);
            }
            if start == floor {
                break;
            }
            end = start.saturating_add(OVERLAP);
        }
        None
    })
    .await
    .ok()
    .flatten()
}

/// Extract the thread uuid from a codex rollout filename:
/// `rollout-<ISO-ts>-<uuid>.jsonl`. The uuid is the tail after the timestamp;
/// since the ts itself contains `-`, we take the canonical 5-group uuid (last
/// 5 dash-separated segments of the stem). Falls back to the whole stem.
fn codex_thread_uuid(file: &Path) -> String {
    let stem = file
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let parts: Vec<&str> = stem.split('-').collect();
    if parts.len() >= 5 {
        // Last 5 segments form the uuid (8-4-4-4-12).
        parts[parts.len() - 5..].join("-")
    } else {
        stem
    }
}

#[cfg(test)]
#[allow(clippy::disallowed_methods)] // tests: plain sync fs is fine
mod tests {
    use super::*;

    #[tokio::test]
    async fn codex_parent_after_long_instructions_is_read_from_first_line_only() {
        let f = tempfile::NamedTempFile::new().unwrap();
        let meta = serde_json::json!({"type":"session_meta","payload":{"base_instructions":"x".repeat(72*1024),"id":"worker","source":{"subagent":{"thread_spawn":{"parent_thread_id":"owner"}}}}});
        std::fs::write(f.path(), format!("{meta}\nnot metadata\n")).unwrap();
        assert_eq!(
            read_codex_meta(f.path())
                .await
                .unwrap()
                .parent_thread_id
                .as_deref(),
            Some("owner")
        );
    }

    #[test]
    fn codex_thread_uuid_from_rollout_filename() {
        let f =
            Path::new("/x/rollout-2026-06-18T08-53-25-019ed94a-994a-7010-b01f-9b840c5b7068.jsonl");
        assert_eq!(codex_thread_uuid(f), "019ed94a-994a-7010-b01f-9b840c5b7068");
    }

    #[test]
    fn listings_carry_sizes_and_filter_names() {
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!("otto-usage-list-test-{nonce}"));
        let home = root.as_path();
        let day = home.join(".codex/sessions/2026/09/27");
        std::fs::create_dir_all(&day).unwrap();
        std::fs::write(day.join("rollout-a.jsonl"), b"12345").unwrap();
        std::fs::write(day.join("other.jsonl"), b"x").unwrap();
        std::fs::write(day.join("rollout-b.txt"), b"x").unwrap();
        let proj = home.join(".claude/projects/-p");
        std::fs::create_dir_all(&proj).unwrap();
        std::fs::write(proj.join("s.jsonl"), b"abc").unwrap();
        std::fs::write(proj.join("s.meta.json"), b"{}").unwrap();
        // r3-08-14: subagent transcripts live one level down; tool-results
        // and other session subdirs are not transcripts.
        let subs = proj.join("s/subagents");
        std::fs::create_dir_all(&subs).unwrap();
        std::fs::write(subs.join("agent-x.jsonl"), b"abcd").unwrap();
        std::fs::write(subs.join("agent-x.meta.json"), b"{}").unwrap();
        std::fs::create_dir_all(proj.join("s/tool-results")).unwrap();
        std::fs::write(proj.join("s/tool-results/t.jsonl"), b"z").unwrap();

        let codex = list_codex_files_under(&home.join(".codex/sessions"));
        assert_eq!(codex, vec![(day.join("rollout-a.jsonl"), 5)]);
        let mut claude = list_claude_files(home);
        claude.sort();
        assert_eq!(
            claude,
            // (Path order compares components: `s` sorts before `s.jsonl`.)
            vec![(subs.join("agent-x.jsonl"), 4), (proj.join("s.jsonl"), 3)]
        );
        // Missing trees are empty, not errors.
        assert!(list_codex_files_under(&home.join("nope")).is_empty());
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn subagent_transcripts_bill_to_their_parent_session() {
        assert_eq!(
            claude_session_stem(Path::new("/h/.claude/projects/-p/abc-123.jsonl")),
            "abc-123"
        );
        assert_eq!(
            claude_session_stem(Path::new(
                "/h/.claude/projects/-p/abc-123/subagents/agent-a1b2.jsonl"
            )),
            "abc-123"
        );
    }

    fn tmp_root(tag: &str) -> PathBuf {
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!("otto-usage-{tag}-{nonce}"));
        std::fs::create_dir_all(&root).unwrap();
        root
    }

    #[test]
    fn read_lines_window_streams_and_widens_for_a_giant_line() {
        let root = tmp_root("window");
        let f = root.join("t.jsonl");
        let giant = "x".repeat(50);
        std::fs::write(&f, format!("a\nbb\n{giant}\npartial")).unwrap();
        let size = std::fs::metadata(&f).unwrap().len();
        let parse = |l: &str| Some(l.trim_end().len());
        // Window 4: "a\nbb" → only "a\n" is complete; more remains.
        let (lines, off, more) = read_lines_window(&f, 0, size, 4, parse, None)
            .unwrap()
            .unwrap();
        assert_eq!((lines, off, more), (vec![(0, 1)], 2, true));
        // From 2 the window holds "bb\n" then the giant line forces widening.
        let (lines, off, more) = read_lines_window(&f, off, size, 4, parse, None)
            .unwrap()
            .unwrap();
        assert_eq!(lines, vec![(2, 2)]);
        let (lines, off2, _) = read_lines_window(&f, off, size, 4, parse, None)
            .unwrap()
            .unwrap();
        assert_eq!(lines, vec![(5, 50)]);
        assert_eq!(off2, 56);
        assert!(more);
        // Only a partial trailing line left → nothing to consume.
        assert!(read_lines_window(&f, off2, size, 4, parse, None)
            .unwrap()
            .is_none());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn read_lines_window_skips_oversized_line_with_bounded_memory() {
        let root = tmp_root("oversized");
        let f = root.join("t.jsonl");
        let oversized = "z".repeat(120);
        // Incomplete oversized line (no newline yet): must NOT advance cursor.
        std::fs::write(&f, &oversized).unwrap();
        let size_partial = std::fs::metadata(&f).unwrap().len();
        let parse = |l: &str| Some(l.trim_end().to_string());
        assert!(
            read_lines_window_with_cap(&f, 0, size_partial, 8, 16, parse, None)
                .unwrap()
                .is_none(),
            "incomplete oversized line must wait for terminating newline"
        );

        // Once complete with a trailing normal line: skips oversized line and
        // yields the next normal line on the following step.
        std::fs::write(&f, format!("{oversized}\nok\n")).unwrap();
        let size_full = std::fs::metadata(&f).unwrap().len();
        let (lines, off, more) = read_lines_window_with_cap(&f, 0, size_full, 8, 16, parse, None)
            .unwrap()
            .unwrap();
        assert!(lines.is_empty(), "oversized line skipped without parsing");
        assert_eq!(off, 121);
        assert!(more);
        let (lines2, off2, more2) =
            read_lines_window_with_cap(&f, off, size_full, 8, 16, parse, None)
                .unwrap()
                .unwrap();
        assert_eq!(lines2, vec![(121, "ok".to_string())]);
        assert_eq!(off2, size_full);
        assert!(!more2);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn oversized_claude_line_keeps_its_final_usage() {
        let root = tmp_root("oversized-claude");
        let f = root.join("t.jsonl");
        let big = "y".repeat(4096);
        let line = format!(
            r#"{{"type":"assistant","requestId":"r","message":{{"id":"m","content":"{big}","stop_reason":"end_turn","usage":{{"output_tokens":42}}}}}}"#
        );
        std::fs::write(&f, format!("{line}\n")).unwrap();
        let size = std::fs::metadata(&f).unwrap().len();
        // Cap far below the line length: the streaming path must run.
        let (lines, off, more) = read_lines_window_with_cap(
            &f,
            0,
            size,
            8,
            16,
            parse_claude_line,
            Some(oversized::parse_claude_oversized),
        )
        .unwrap()
        .unwrap();
        assert_eq!(off, size);
        assert!(!more);
        assert_eq!(lines.len(), 1, "oversized response must not be dropped");
        assert_eq!(lines[0].0, 0);
        assert_eq!(lines[0].1.usage.output, 42);
        assert!(lines[0].1.complete);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn watcher_paths_are_classified() {
        let c = Path::new("/h/.claude/projects");
        assert!(is_claude_transcript(
            c,
            Path::new("/h/.claude/projects/-p/s.jsonl")
        ));
        assert!(is_claude_transcript(
            c,
            Path::new("/h/.claude/projects/-p/s/subagents/a.jsonl")
        ));
        assert!(!is_claude_transcript(
            c,
            Path::new("/h/.claude/projects/-p/s/tool-results/t.jsonl")
        ));
        assert!(!is_claude_transcript(
            c,
            Path::new("/h/.claude/projects/-p/s.meta.json")
        ));
        assert!(!is_claude_transcript(c, Path::new("/elsewhere/-p/s.jsonl")));
        let x = Path::new("/h/.codex/sessions");
        assert!(is_codex_rollout(
            x,
            Path::new("/h/.codex/sessions/2026/10/03/rollout-a.jsonl")
        ));
        assert!(!is_codex_rollout(
            x,
            Path::new("/h/.codex/sessions/2026/10/03/other.jsonl")
        ));
        assert!(!is_codex_rollout(
            x,
            Path::new("/h/.codex/sessions/2026/10/rollout-a.jsonl")
        ));
    }

    fn assistant_line(id: &str, out: u64) -> String {
        format!(
            r#"{{"type":"assistant","timestamp":"2026-10-03T10:00:00Z","requestId":"r","message":{{"id":"{id}","model":"claude-opus-4-1","stop_reason":"end_turn","usage":{{"input_tokens":1,"output_tokens":{out}}}}}}}"#
        )
    }

    /// Perf guard (U2/U10): on a realistic tree (2k claude + 1.4k codex
    /// files, 10 ending in a partial line), an unchanged-tree pass must not
    /// query `sessions` or read any file — the old `has_new` compared sizes
    /// against the newline-bounded cursor, so the partial-line files rebuilt
    /// attribution and re-read every 20 s forever.
    #[tokio::test]
    async fn unchanged_tree_pass_does_no_attribution_or_reads() {
        let root = tmp_root("idle");
        let home = root.join("home");
        for p in 0..100 {
            let proj = home.join(format!(".claude/projects/-p{p}"));
            std::fs::create_dir_all(&proj).unwrap();
            for f in 0..20 {
                std::fs::write(proj.join(format!("s{f}.jsonl")), "{}\n").unwrap();
            }
        }
        let day = home.join(".codex/sessions/2026/10/03");
        std::fs::create_dir_all(&day).unwrap();
        for f in 0..1400 {
            std::fs::write(day.join(format!("rollout-{f}.jsonl")), "{}\n").unwrap();
        }
        let pool = otto_state::open(&root.join("t.db")).await.unwrap();
        sqlx::query("UPDATE sessions SET archived=1 WHERE id='b'")
            .execute(&pool)
            .await
            .unwrap();
        let usage = UsageEngine::start(
            crate::UsageConfig {
                enabled: false,
                ..Default::default()
            },
            root.join("usage"),
        )
        .await;
        let mut t = UsageTailer::new(usage, pool, root.join("data"), home.clone());
        t.seed_existing_files().await;
        // 10 transcripts grow a partial (newline-less) line after the seed.
        for p in 0..10 {
            let f = home.join(format!(".claude/projects/-p{p}/s0.jsonl"));
            std::fs::write(&f, "{}\n{\"type\":\"assist").unwrap();
        }
        t.scan_once().await.unwrap();
        let after_first = t.stats;
        assert_eq!(
            after_first.attribution_builds, 0,
            "no complete line → no query"
        );
        assert_eq!(after_first.range_reads, 10);

        // Unchanged tree: zero reads, zero attribution — full or event pass.
        t.scan_once().await.unwrap();
        t.scan_paths(HashSet::new()).await.unwrap();
        assert_eq!(t.stats.range_reads, after_first.range_reads);
        assert_eq!(t.stats.attribution_builds, 0);

        // A real usage line → exactly one read and one attribution query.
        let f = home.join(".claude/projects/-p50/s3.jsonl");
        std::fs::write(&f, format!("{{}}\n{}\n", assistant_line("m1", 7))).unwrap();
        t.scan_paths(HashSet::from([f.clone()])).await.unwrap();
        assert_eq!(t.stats.range_reads, after_first.range_reads + 1);
        assert_eq!(t.stats.attribution_builds, 1);
        assert_eq!(
            t.cursors.get(&f),
            std::fs::metadata(&f).ok().map(|m| m.len())
        );
        assert!(t.seen.contains("m1:r"));
        std::fs::remove_dir_all(root).unwrap();
    }

    static TEST_GEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

    /// Perf guard (R2): while agents stream, event-driven passes run every
    /// ~2 s. The attribution index must be built ONCE and reused — not
    /// re-read from `sessions` per pass — while an external transcript's
    /// misses never re-query, a sessions write makes the next miss rebuild
    /// exactly once, and the TTL bounds staleness.
    #[tokio::test]
    async fn streaming_passes_reuse_attribution() {
        use std::sync::atomic::Ordering::SeqCst;
        let root = tmp_root("attr");
        let home = root.join("home");
        let proj = home.join(".claude/projects/-p");
        std::fs::create_dir_all(&proj).unwrap();
        let pool = otto_state::open(&root.join("t.db")).await.unwrap();
        let now = "2026-10-03T00:00:00Z".to_string();
        sqlx::query("INSERT INTO users (id, username, password_hash, display_name, is_root, created_at) VALUES ('u','u','x','U',0,?)")
            .bind(&now).execute(&pool).await.unwrap();
        sqlx::query(
            "INSERT INTO workspaces (id, name, root_path, created_at) VALUES ('w','w','/tmp',?)",
        )
        .bind(&now)
        .execute(&pool)
        .await
        .unwrap();
        let add_session = |id: &'static str, psid: &'static str| {
            let pool = pool.clone();
            let now = now.clone();
            async move {
                sqlx::query(
                    "INSERT INTO sessions (id, workspace_id, kind, provider, title, status, cwd, \
                     provider_session_id, created_by, created_at, last_active_at, meta_json) \
                     VALUES (?, 'w', 'agent', 'claude', 't', 'running', '/tmp', ?, 'u', ?, ?, '{}')",
                )
                .bind(id).bind(psid).bind(&now).bind(&now)
                .execute(&pool).await.unwrap();
            }
        };
        add_session("otto-known", "known").await;
        let usage = UsageEngine::start(
            crate::UsageConfig {
                enabled: false,
                ..Default::default()
            },
            root.join("usage"),
        )
        .await;
        let mut t = UsageTailer::new(usage, pool.clone(), root.join("data"), home.clone());
        t.generation = || TEST_GEN.load(SeqCst);
        t.seed_existing_files().await;

        let mut n = 0;
        let mut append = |stem: &str| {
            n += 1;
            let f = proj.join(format!("{stem}.jsonl"));
            let mut body = std::fs::read_to_string(&f).unwrap_or_default();
            body.push_str(&assistant_line(&format!("m{n}"), 1));
            body.push('\n');
            std::fs::write(&f, body).unwrap();
            f
        };
        // Ten streaming passes on a known session + an external one.
        for _ in 0..10 {
            let a = append("known");
            let b = append("external");
            t.scan_paths(HashSet::from([a, b])).await.unwrap();
        }
        assert_eq!(t.stats.attribution_builds, 1, "one build for 10 passes");
        assert_eq!(
            t.lookup_claude("known").await.map(|s| s.otto_session_id),
            Some("otto-known".to_string())
        );

        // A new session lands (generation moves): its first miss rebuilds
        // once and attributes it; the external stem still never re-queries.
        add_session("otto-late", "late").await;
        TEST_GEN.fetch_add(1, SeqCst);
        let a = append("late");
        let b = append("external");
        t.scan_paths(HashSet::from([a, b])).await.unwrap();
        assert_eq!(t.stats.attribution_builds, 2);
        assert_eq!(
            t.lookup_claude("late").await.map(|s| s.otto_session_id),
            Some("otto-late".to_string())
        );
        let b = append("external");
        t.scan_paths(HashSet::from([b])).await.unwrap();
        assert_eq!(
            t.stats.attribution_builds, 2,
            "external misses never re-query"
        );

        // No timer: minutes of streaming with no sessions write reuse the
        // index (it used to be re-read every 60 s).
        // (Skipped on a host booted under 10 minutes ago: no such Instant.)
        if let Some(earlier) = Instant::now().checked_sub(Duration::from_secs(600)) {
            t.attr_built = Some(earlier);
        }
        let a = append("known");
        t.scan_paths(HashSet::from([a])).await.unwrap();
        assert_eq!(t.stats.attribution_builds, 2, "no rebuild without a write");

        // A write moves the generation: the next lookup rebuilds even on a
        // HIT (a deleted or re-stamped session must not keep its old row).
        TEST_GEN.fetch_add(1, SeqCst);
        let a = append("known");
        t.scan_paths(HashSet::from([a])).await.unwrap();
        assert_eq!(t.stats.attribution_builds, 3);

        // The safety TTL bounds staleness for writes that bypass the repo.
        t.attr_built = Instant::now().checked_sub(ATTRIBUTION_TTL);
        let a = append("known");
        t.scan_paths(HashSet::from([a])).await.unwrap();
        assert_eq!(t.stats.attribution_builds, 4);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn rebuild_streams_dedups_and_keeps_final_usage() {
        let root = tmp_root("rebuild");
        let a = root.join("a.jsonl");
        let b = root.join("b.jsonl");
        // a: a streamed response (partial then final) + a key-less line.
        let partial =
            assistant_line("m1", 3).replace(r#""stop_reason":"end_turn""#, r#""stop_reason":null"#);
        std::fs::write(
            &a,
            format!(
                "{partial}\n{{\"type\":\"user\"}}\n{}\n",
                assistant_line("m1", 9)
            ),
        )
        .unwrap();
        // b: replays m1 (resume) and adds m2, then a partial trailing line.
        std::fs::write(
            &b,
            format!(
                "{}\n{}\n{{\"x",
                assistant_line("m1", 9),
                assistant_line("m2", 4)
            ),
        )
        .unwrap();
        let files = vec![a.clone(), b.clone()];
        // Two files with usage; each read only to its first dated usage line.
        assert_eq!(rebuild_min_date(&files), (2, Some("2026-10-03".into())));
        let (tx, mut rx) = tokio::sync::mpsc::channel(2);
        let attr = HashMap::new();
        let out = tokio::task::spawn_blocking(move || rebuild_events(&files, &attr, tx))
            .await
            .unwrap();
        let mut events = Vec::new();
        while let Some(batch) = rx.recv().await {
            events.extend(batch);
        }
        assert!(out.completed);
        let outs: Vec<u64> = events.iter().map(|e| e.output_tokens).collect();
        assert_eq!(outs, vec![9, 4], "m1 once with its FINAL usage, m2 once");
        assert_eq!(out.keys.len(), 2);
        let b_len = std::fs::metadata(&b).unwrap().len();
        assert_eq!(
            out.offsets[1],
            (b.clone(), b_len - 3),
            "stops before the partial line"
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn fsevents_watcher_reports_new_transcripts() {
        let root = tmp_root("watch");
        let root = std::fs::canonicalize(&root).unwrap();
        let dirty: Arc<std::sync::Mutex<DirtySet>> = Arc::default();
        let wake = Arc::new(Notify::new());
        let Some(mut w) = TranscriptWatch::new(Arc::clone(&dirty), wake) else {
            return; // no platform watcher: the 20 s fallback covers it
        };
        w.ensure_roots(std::slice::from_ref(&root));
        std::thread::sleep(Duration::from_millis(300));
        let f = root.join("s.jsonl");
        std::fs::write(&f, "{}\n").unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            {
                let d = dirty.lock().unwrap();
                if d.paths.contains(&f) || d.rescan {
                    break;
                }
            }
            assert!(Instant::now() < deadline, "no FSEvent for {}", f.display());
            std::thread::sleep(Duration::from_millis(50));
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn read_last_codex_usage_finds_the_newest_cumulative_snapshot() {
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("otto-codex-tail-test-{nonce}"));
        std::fs::create_dir_all(&dir).unwrap();
        let file =
            dir.join("rollout-2026-07-12T20-00-00-019ed94a-994a-7010-b01f-9b840c5b7068.jsonl");
        let old = r#"{"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":100,"cached_input_tokens":80,"output_tokens":5}}}}"#;
        let new = r#"{"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":160,"cached_input_tokens":120,"output_tokens":9,"reasoning_output_tokens":4}}}}"#;
        let padding = "tool output\n".repeat(60_000);
        std::fs::write(&file, format!("{old}\n{padding}{new}\n")).unwrap();

        let got = read_last_codex_usage(&file, "gpt-5-codex").await.unwrap();
        assert_eq!(got.input, 40);
        assert_eq!(got.cache_read, 120);
        assert_eq!(got.output, 9, "reasoning is already included in output");
        std::fs::remove_dir_all(dir).unwrap();
    }
}

#[cfg(test)]
mod accounting_tests {
    use super::*;

    #[tokio::test]
    async fn grok_history_backfills_once_with_disjoint_cache_and_original_time() {
        let root = std::env::temp_dir().join(format!("otto-grok-usage-{}", otto_core::new_id()));
        let home = root.join("home");
        let dir = home.join(".grok/sessions/project/provider-grok");
        std::fs::create_dir_all(&dir).unwrap();
        let record = serde_json::json!({"timestamp":1785585600, "params":{"sessionId":"provider-grok", "_meta":{"eventId":"event-1", "agentTimestampMs":1785585600000_i64}, "update":{"sessionUpdate":"turn_completed", "usage":{"modelUsage":{"grok-model":{"inputTokens":100,"outputTokens":20,"cachedReadTokens":80,"reasoningTokens":5,"costUsdTicks":1000000000_u64}}}}}}).to_string() + "\n";
        let file = dir.join("updates.jsonl");
        std::fs::write(&file, format!("{record}{record}")).unwrap();
        let pool = otto_state::open(&root.join("state.db")).await.unwrap();
        let usage = UsageEngine::start(
            crate::UsageConfig {
                enabled: true,
                clickhouse_path: Some(
                    root.join("missing-clickhouse")
                        .to_string_lossy()
                        .into_owned(),
                ),
                ..Default::default()
            },
            root.join("usage"),
        )
        .await;
        let mut tailer =
            UsageTailer::new(usage.clone(), pool.clone(), root.join("data"), home.clone());
        tailer.seed_existing_files().await;
        // Read the owed durable events rather than relying on pending memory.
        tailer.scan_once().await.unwrap();
        let journal = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(
                sqlx::sqlite::SqliteConnectOptions::new()
                    .filename(root.join("usage/usage-ingestion.sqlite3"))
                    .read_only(true),
            )
            .await
            .unwrap();
        let rows: Vec<String> = sqlx::query_scalar("SELECT payload FROM outbox")
            .fetch_all(&journal)
            .await
            .unwrap();
        assert_eq!(rows.len(), 1, "a repeated Grok turn must be counted once");
        let event: UsageEvent = serde_json::from_str(&rows[0]).unwrap();
        assert_eq!(event.provider, "grok");
        assert_eq!(
            (
                event.input_tokens,
                event.cache_read_tokens,
                event.output_tokens
            ),
            (20, 80, 20)
        );
        assert_eq!(event.ts.as_deref(), Some("2026-08-01T12:00:00.000Z"));
        assert!((event.cost_usd - 0.1).abs() < 1e-9);
        let checkpoint = usage.ingestion_checkpoint().await.unwrap().unwrap();
        assert!(
            checkpoint.get("native").is_some(),
            "Grok must participate in the durable ingestion checkpoint"
        );
        let mut recovered = UsageTailer::new(usage.clone(), pool.clone(), root.join("data"), home);
        recovered.restore_checkpoint(checkpoint).unwrap();
        recovered.seed_existing_files().await;
        assert_eq!(
            recovered.cursors.get(&file),
            Some((record.len() * 2) as u64)
        );
        recovered.scan_once().await.unwrap();
        let count: i64 = sqlx::query_scalar("SELECT count(*) FROM outbox")
            .fetch_one(&journal)
            .await
            .unwrap();
        assert_eq!(
            count, 1,
            "restart must not append the historical turn again"
        );
        journal.close().await;
        pool.close().await;
        // Best-effort: background writers can still be creating files here.
        let _ = tokio::fs::remove_dir_all(root).await;
    }

    /// Muse logs bill per model call to the Otto session that owns the Muse
    /// session id — here a Threads session (its native thread id) — with a
    /// subagent's calls on its parent; an unowned log stays external.
    #[tokio::test]
    async fn muse_calls_bill_to_their_threads_session_and_subagents_to_the_parent() {
        let root = std::env::temp_dir().join(format!("otto-muse-usage-{}", otto_core::new_id()));
        let home = root.join("home");
        let day = home.join(".local/share/muse/sessions/2026/11/16");
        let call = |id: &str, input: u64, cached: u64| {
            serde_json::json!({"id": id, "recorded_at": 1794826678513891_i64, "payload_type": "runtime.session",
                "payload": {"kind": "run", "event": {"kind": "model_completed", "model": "muse-wonder-full-1.0",
                "usage": {"input_tokens": input, "output_tokens": 7, "cached_tokens": cached, "cache_read_tokens": cached, "cache_write_tokens": 0}}}})
            .to_string()
                + "\n"
        };
        let write = |dir: &Path, body: String| {
            std::fs::create_dir_all(dir).unwrap();
            std::fs::write(dir.join("session.jsonl"), body).unwrap();
        };
        write(
            &day.join("muse-thread"),
            call("c1", 100, 60) + &call("c2", 50, 0),
        );
        write(&day.join("muse-thread/subagent/child"), call("c3", 10, 0));
        write(&day.join("muse-cli"), call("c4", 20, 0));
        write(&day.join("muse-custom"), call("c5", 12, 0));

        let pool = otto_state::open(&root.join("state.db")).await.unwrap();
        let now = "2026-11-16T10:00:00Z";
        sqlx::query("INSERT INTO users(id,username,password_hash,display_name,is_root,created_at) VALUES('u','u','x','U',0,?)").bind(now).execute(&pool).await.unwrap();
        sqlx::query(
            "INSERT INTO workspaces(id,name,root_path,created_at) VALUES('w','w','/repo',?)",
        )
        .bind(now)
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query("INSERT INTO agent_runtime_sessions(id,workspace_id,provider,title,cwd,native_thread_id,closed,created_by,created_at,last_active_at) VALUES('thread','w','muse','t','/repo','muse-thread',1,'u',?,?)").bind(now).bind(now).execute(&pool).await.unwrap();
        sqlx::query("INSERT INTO sessions(id,workspace_id,kind,provider,title,status,cwd,provider_session_id,created_by,created_at,last_active_at,meta_json) VALUES('alias','w','agent','muse-office','t','running','/repo','muse-custom','u',?,?,'{}')").bind(now).bind(now).execute(&pool).await.unwrap();
        let usage = UsageEngine::start(
            crate::UsageConfig {
                enabled: false,
                ..Default::default()
            },
            root.join("usage"),
        )
        .await;
        let mut tailer = UsageTailer::new(usage, pool.clone(), root.join("data"), home);
        tailer.owner_grace = Duration::ZERO;
        tailer
            .scan_native_parts(false, Some(Vec::new()), true)
            .await
            .unwrap();

        let mut got: Vec<_> = tailer
            .pending_events
            .iter()
            .map(|e| {
                (
                    e.session_id.as_str(),
                    e.workspace_id.as_str(),
                    e.provider.as_str(),
                    e.input_tokens,
                    e.cache_read_tokens,
                    e.output_tokens,
                    e.cost_usd,
                )
            })
            .collect();
        got.sort_by(|a, b| (a.0, a.3).cmp(&(b.0, b.3)));
        assert_eq!(
            got,
            [
                ("alias", "w", "muse-office", 12, 0, 7, 0.0),
                ("muse-cli", EXTERNAL_WORKSPACE, "muse", 20, 0, 7, 0.0),
                ("thread", "w", "muse", 10, 0, 7, 0.0),
                ("thread", "w", "muse", 40, 60, 7, 0.0),
                ("thread", "w", "muse", 50, 0, 7, 0.0),
            ]
        );
        assert_eq!(
            tailer.pending_events[0].ts.as_deref(),
            Some("2026-11-16T10:57:58.513Z")
        );
        // A second pass reads nothing new.
        let before = tailer.pending_events.len();
        tailer
            .scan_native_parts(false, Some(Vec::new()), true)
            .await
            .unwrap();
        assert_eq!(tailer.pending_events.len(), before);
        pool.close().await;
        let _ = tokio::fs::remove_dir_all(root).await;
    }

    #[tokio::test]
    async fn custom_session_provider_survives_a_held_response_restart() {
        let root = std::env::temp_dir().join(format!("otto-held-provider-{}", otto_core::new_id()));
        std::fs::create_dir_all(&root).unwrap();
        let pool = otto_state::open(&root.join("state.db")).await.unwrap();
        let now = "2026-10-19T00:00:00Z";
        sqlx::query("INSERT INTO users(id,username,password_hash,display_name,is_root,created_at) VALUES('u','u','x','U',0,?)").bind(now).execute(&pool).await.unwrap();
        sqlx::query(
            "INSERT INTO workspaces(id,name,root_path,created_at) VALUES('w','w','/repo',?)",
        )
        .bind(now)
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query("INSERT INTO sessions(id,workspace_id,kind,provider,title,status,cwd,provider_session_id,created_by,created_at,last_active_at,meta_json) VALUES('s','w','agent','claude-work','t','running','/repo','psid','u',?,?,'{}')").bind(now).bind(now).execute(&pool).await.unwrap();
        let usage = UsageEngine::start(
            crate::UsageConfig {
                enabled: false,
                ..Default::default()
            },
            root.join("usage"),
        )
        .await;
        let mut tailer = UsageTailer::new(
            usage.clone(),
            pool.clone(),
            root.join("data"),
            root.join("home"),
        );
        let path = root.join("psid.jsonl");
        let body = serde_json::json!({"type":"assistant", "timestamp":now, "message":{"id":"held", "model":"claude-sonnet-4", "stop_reason":null, "usage":{"input_tokens":100,"output_tokens":5}}}).to_string() + "\n";
        std::fs::write(&path, &body).unwrap();
        tailer
            .tail_claude_file(&path, body.len() as u64)
            .await
            .unwrap();
        assert!(tailer.pending_events.is_empty());
        tailer.persist().await.unwrap();
        let mut restarted = UsageTailer::new(
            usage.clone(),
            pool.clone(),
            root.join("data"),
            root.join("home"),
        );
        restarted
            .restore_checkpoint(usage.ingestion_checkpoint().await.unwrap().unwrap())
            .unwrap();
        restarted.release_held(|_| true);
        assert_eq!(restarted.pending_events.len(), 1);
        assert_eq!(restarted.pending_events[0].provider, "claude-work");
        assert_eq!(restarted.pending_events[0].workspace_id, "w");
        assert_eq!(restarted.pending_events[0].session_id, "s");
        pool.close().await;
        let _ = tokio::fs::remove_dir_all(root).await; // best-effort: the engine may still be closing files
    }

    #[tokio::test]
    async fn codex_rollouts_under_accounts_and_codex_home_are_listed() {
        // architecture-6-01: the tailer used to list `~/.codex/sessions` only,
        // so account-run and `$CODEX_HOME` Codex sessions never reached Usage.
        let root = std::env::temp_dir().join(format!("otto-codex-roots-{}", otto_core::new_id()));
        let (home, data) = (root.join("home"), root.join("data"));
        let codex_home = root.join("codex-home");
        let mut want = Vec::new();
        for sessions in [
            data.join("provider-accounts/acct/sessions"),
            codex_home.join("sessions"),
        ] {
            let day = sessions.join("2026/10/23");
            std::fs::create_dir_all(&day).unwrap();
            let file = day.join("rollout-2026-10-23T00-00-00-x.jsonl");
            std::fs::write(&file, b"{}\n").unwrap();
            want.push(file);
        }
        let pool = otto_state::open(&root.join("state.db")).await.unwrap();
        let usage = UsageEngine::start(
            crate::UsageConfig {
                enabled: false,
                ..Default::default()
            },
            root.join("usage"),
        )
        .await;
        let mut tailer =
            UsageTailer::new(usage, pool.clone(), data, home).with_roots_env(RootsEnv {
                codex_home: Some(codex_home),
                ..RootsEnv::default()
            });
        let (_, codex) = tailer.list_files().await;
        let mut got: Vec<_> = codex.into_iter().map(|(p, _)| p).collect();
        got.sort();
        want.sort();
        assert_eq!(got, want);
        pool.close().await;
        let _ = tokio::fs::remove_dir_all(root).await; // best-effort: the engine may still be closing files
    }

    #[tokio::test]
    async fn custom_claude_history_is_discovered_and_keeps_provider_identity() {
        let root = std::env::temp_dir().join(format!("otto-custom-usage-{}", otto_core::new_id()));
        let home = root.join("home");
        let projects = home.join(".claude-work/projects/repo");
        std::fs::create_dir_all(&projects).unwrap();
        let file = projects.join("work-session.jsonl");
        let body = serde_json::json!({"type":"assistant", "timestamp":"2026-08-01T12:00:00Z", "message":{"id":"response-work", "model":"claude-sonnet-4", "stop_reason":"end_turn", "usage":{"input_tokens":100,"output_tokens":20}}}).to_string() + "\n";
        std::fs::write(&file, &body).unwrap();
        let pool = otto_state::open(&root.join("state.db")).await.unwrap();
        let usage = UsageEngine::start(
            crate::UsageConfig {
                enabled: false,
                ..Default::default()
            },
            root.join("usage"),
        )
        .await;
        let legacy = home.join(".claude/projects/repo/legacy.jsonl");
        std::fs::create_dir_all(legacy.parent().unwrap()).unwrap();
        std::fs::write(
            &legacy,
            body.replace("response-work", "legacy-already-counted"),
        )
        .unwrap();
        let mut tailer =
            UsageTailer::new(usage.clone(), pool.clone(), root.join("data"), home.clone());
        let (files, _) = tailer.list_files().await;
        assert!(
            files.iter().any(|(p, _)| p == &file),
            "custom Claude account history must be discovered"
        );
        tailer.seed_existing_files().await;
        tailer.tail_listed(&files, &[]).await;
        assert_eq!(
            tailer.pending_events.len(),
            1,
            "newly supported history must not be seeded to EOF"
        );
        assert_eq!(tailer.pending_events[0].provider, "claude-work");
        assert_eq!(tailer.pending_events[0].input_tokens, 100);
        assert_eq!(
            tailer.pending_events[0].ts.as_deref(),
            Some("2026-08-01T12:00:00Z")
        );
        tailer.persist().await.unwrap();
        let mut restarted = UsageTailer::new(usage.clone(), pool.clone(), root.join("data"), home);
        restarted
            .restore_checkpoint(usage.ingestion_checkpoint().await.unwrap().unwrap())
            .unwrap();
        restarted.seed_existing_files().await;
        let (files, _) = restarted.list_files().await;
        restarted.tail_listed(&files, &[]).await;
        assert!(restarted.pending_events.is_empty(), "restart must neither replay the backfill nor import legacy default-Claude history twice");
        pool.close().await;
        let _ = tokio::fs::remove_dir_all(root).await; // best-effort: the engine may still be closing files
    }

    #[tokio::test]
    async fn default_claude_session_created_during_downtime_backfills_on_restart() {
        let root =
            std::env::temp_dir().join(format!("otto-downtime-claude-{}", otto_core::new_id()));
        let home = root.join("home");
        let projects = home.join(".claude/projects/repo");
        std::fs::create_dir_all(&projects).unwrap();
        let legacy = projects.join("pre-existing.jsonl");
        let legacy_body = serde_json::json!({
            "type": "assistant",
            "timestamp": "2026-07-01T10:00:00Z",
            "message": {
                "id": "resp-legacy",
                "model": "claude-sonnet-4",
                "stop_reason": "end_turn",
                "usage": { "input_tokens": 50, "output_tokens": 10 }
            }
        })
        .to_string()
            + "\n";
        std::fs::write(&legacy, &legacy_body).unwrap();

        let pool = otto_state::open(&root.join("state.db")).await.unwrap();
        let usage = UsageEngine::start(
            crate::UsageConfig {
                enabled: false,
                ..Default::default()
            },
            root.join("usage"),
        )
        .await;

        // Initial boot: seeds pre-existing default-root transcript to EOF.
        let mut tailer =
            UsageTailer::new(usage.clone(), pool.clone(), root.join("data"), home.clone());
        tailer.seed_existing_files().await;
        tailer.persist().await.unwrap();

        // While Otto is closed, a brand-new Claude session runs under the
        // default root.
        let downtime_file = projects.join("during-downtime.jsonl");
        let downtime_body = serde_json::json!({
            "type": "assistant",
            "timestamp": "2026-08-15T14:30:00Z",
            "message": {
                "id": "resp-downtime",
                "model": "claude-sonnet-4",
                "stop_reason": "end_turn",
                "usage": { "input_tokens": 250, "output_tokens": 40 }
            }
        })
        .to_string()
            + "\n";
        std::fs::write(&downtime_file, &downtime_body).unwrap();

        // Ordinary restart: restores checkpoint, then seeds newly discovered
        // default-root transcript at byte 0 so downtime usage is preserved.
        let mut restarted = UsageTailer::new(usage.clone(), pool.clone(), root.join("data"), home);
        restarted
            .restore_checkpoint(usage.ingestion_checkpoint().await.unwrap().unwrap())
            .unwrap();
        restarted.seed_existing_files().await;
        assert_eq!(restarted.cursors.get(&downtime_file), Some(0));
        let (files, _) = restarted.list_files().await;
        restarted.tail_listed(&files, &[]).await;
        assert_eq!(
            restarted.pending_events.len(),
            1,
            "new Claude session created while Otto was closed must backfill"
        );
        assert_eq!(restarted.pending_events[0].input_tokens, 250);
        assert_eq!(restarted.pending_events[0].output_tokens, 40);
        assert_eq!(
            restarted.pending_events[0].ts.as_deref(),
            Some("2026-08-15T14:30:00Z")
        );

        usage.shutdown().await;
        pool.close().await;
        let _ = tokio::fs::remove_dir_all(root).await;
    }

    #[tokio::test]
    async fn codex_exact_identity_timestamp_model_and_restart_delta() {
        let root = std::env::temp_dir().join(format!("otto-accounting-{}", otto_core::new_id()));
        std::fs::create_dir_all(&root).unwrap();
        let pool = otto_state::open(&root.join("state.db")).await.unwrap();
        let now = "2026-10-18T00:00:00Z";
        sqlx::query("INSERT INTO users(id,username,password_hash,display_name,is_root,created_at) VALUES('u','u','x','U',0,?)")
            .bind(now).execute(&pool).await.unwrap();
        sqlx::query(
            "INSERT INTO workspaces(id,name,root_path,created_at) VALUES('w','w','/shared',?)",
        )
        .bind(now)
        .execute(&pool)
        .await
        .unwrap();
        for (id, psid, status) in [
            ("a", "provider-a", "running"),
            ("b", "provider-b", "exited"),
        ] {
            sqlx::query("INSERT INTO sessions(id,workspace_id,kind,provider,title,status,cwd,provider_session_id,created_by,created_at,last_active_at,meta_json) VALUES(?,'w','agent','codex','t',?,'/shared',?,'u',?,?,'{}')")
                .bind(id).bind(status).bind(psid).bind(now).bind(now).execute(&pool).await.unwrap();
        }
        let usage = UsageEngine::start(
            crate::UsageConfig {
                enabled: false,
                ..Default::default()
            },
            root.join("usage"),
        )
        .await;
        let mut tailer = UsageTailer::new(
            usage.clone(),
            pool.clone(),
            root.join("legacy"),
            root.join("home"),
        );
        assert_eq!(
            tailer
                .lookup_codex("provider-a")
                .await
                .unwrap()
                .otto_session_id,
            "a"
        );
        assert_eq!(
            tailer
                .lookup_codex("provider-b")
                .await
                .unwrap()
                .otto_session_id,
            "b"
        );
        assert!(tailer.lookup_codex("external-shared-cwd").await.is_none());
        let file = root.join("rollout-provider-a.jsonl");
        let token = |input, cached, output| {
            serde_json::json!({"type":"event_msg", "timestamp":"2026-10-17T23:59:59Z", "payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":input,"cached_input_tokens":cached,"output_tokens":output}}}}).to_string()
        };
        let mut body = format!(
            "{}\n{}\n{}\n{}\n{}\n",
            serde_json::json!({"type":"session_meta","payload":{"id":"provider-a","cwd":"/shared"}}),
            serde_json::json!({"type":"turn_context","payload":{"model":"model-one"}}),
            token(100, 80, 10),
            serde_json::json!({"type":"turn_context","payload":{"model":"model-two"}}),
            token(160, 120, 20)
        );
        std::fs::write(&file, &body).unwrap();
        tailer
            .tail_codex_file(&file, body.len() as u64)
            .await
            .unwrap();
        assert_eq!(tailer.pending_events.len(), 2);
        assert_eq!(tailer.pending_events[0].session_id, "a");
        assert_eq!(tailer.pending_events[0].model, "model-one");
        assert_eq!(tailer.pending_events[1].model, "model-two");
        assert_eq!(tailer.pending_events[1].input_tokens, 20);
        assert_eq!(
            tailer.pending_events[1].ts.as_deref(),
            Some("2026-10-17T23:59:59Z")
        );
        tailer.persist().await.unwrap();
        let mut recovered = UsageTailer::new(
            usage.clone(),
            pool.clone(),
            root.join("legacy"),
            root.join("home"),
        );
        recovered
            .restore_checkpoint(usage.ingestion_checkpoint().await.unwrap().unwrap())
            .unwrap();
        recovered
            .tail_codex_file(&file, body.len() as u64)
            .await
            .unwrap();
        assert!(
            recovered.pending_events.is_empty(),
            "committed source is never emitted twice"
        );
        body.push_str(&format!("{}\n", token(200, 160, 30)));
        std::fs::write(&file, &body).unwrap();
        recovered
            .tail_codex_file(&file, body.len() as u64)
            .await
            .unwrap();
        assert_eq!(recovered.pending_events.len(), 1);
        assert_eq!(recovered.pending_events[0].model, "model-two");
        assert_eq!(recovered.pending_events[0].input_tokens, 0);
        assert_eq!(recovered.pending_events[0].output_tokens, 10);
        assert_eq!(recovered.pending_events[0].cache_read_tokens, 40);

        // A grandchild arrives first. Parent and child both have independent
        // cumulative counters, even after the parent session was removed.
        sqlx::query("DELETE FROM sessions WHERE id='a'")
            .execute(&pool)
            .await
            .unwrap();
        recovered.rebuild_attribution().await;
        let mut files = Vec::new();
        for (child, parent) in [("leaf", "worker"), ("worker", "provider-a")] {
            let path = root.join(format!("rollout-{child}.jsonl"));
            let meta = serde_json::json!({"type":"session_meta","payload":{"id":child,"source":{"subagent":{"thread_spawn":{"parent_thread_id":parent}}}}});
            let data = format!("{meta}\n{}\n", token(22, 2, 10));
            std::fs::write(&path, &data).unwrap();
            files.push((path, data.len() as u64));
        }
        recovered.tail_listed(&[], &files).await;
        recovered.tail_listed(&[], &files).await;
        assert_eq!(recovered.pending_events.len(), 3);
        for event in &recovered.pending_events[1..] {
            assert_eq!(event.session_id, "a");
            assert_eq!(event.workspace_id, "w");
            assert_eq!(event.input_tokens, 20);
        }
        recovered.codex_parents.insert("loop".into(), "loop".into());
        assert!(recovered.lookup_codex("loop").await.is_none());
        usage.shutdown().await;
        pool.close().await;
        let _ = tokio::fs::remove_dir_all(root).await; // best-effort: the engine may still be closing files
    }

    fn native_usage(output: u64) -> crate::ParsedUsage {
        crate::ParsedUsage {
            model: "grok-4".into(),
            output,
            ..Default::default()
        }
    }

    #[tokio::test]
    async fn native_zero_usage_still_commits_the_new_baseline() {
        let (root, pool, usage, mut tailer) = owner_fixture("native-zero").await;
        tailer.persist().await.unwrap();
        let zero = crate::ParsedUsage::default();
        assert!(tailer
            .native
            .delta(usage.ingestion().await.unwrap(), "grok:zero", &zero, None)
            .await
            .unwrap()
            .is_none());
        tailer.persist().await.unwrap();
        let stored = usage.ingestion_checkpoint().await.unwrap().unwrap();
        assert!(stored["native"]["totals"]["grok:zero"].is_object());
        usage.shutdown().await;
        pool.close().await;
        let _ = tokio::fs::remove_dir_all(root).await;
    }

    /// A pass that changed only Claude/Codex state must not rebuild the
    /// native baselines (~95% of a real journal): the stored native rows stay
    /// as they were. Before, every commit serialized, cloned and flattened
    /// the whole state (~650 MB resident, ~350 ms a pass on a real journal).
    #[tokio::test]
    async fn a_pass_without_native_changes_leaves_native_rows_alone() {
        let (root, pool, usage, mut tailer) = owner_fixture("native-skip").await;
        tailer.persist().await.unwrap();
        assert!(tailer
            .native
            .delta(
                usage.ingestion().await.unwrap(),
                "grok:k",
                &native_usage(5),
                None
            )
            .await
            .unwrap()
            .is_some());
        tailer.persist().await.unwrap();
        tailer.cursors.set(Path::new("/elsewhere.jsonl"), 7);
        tailer.persist().await.unwrap();
        let stored = usage.ingestion_checkpoint().await.unwrap().unwrap();
        assert_eq!(stored["native"]["totals"]["grok:k"]["usage"]["output"], 5);
        assert_eq!(stored["cursors"]["/elsewhere.jsonl"], 7);
        usage.shutdown().await;
        pool.close().await;
        let _ = tokio::fs::remove_dir_all(root).await; // best-effort: the engine may still be closing files
    }

    /// Exactly-once across a restart: a native delta's grown baseline commits
    /// with its owed event, so re-reading the same record bills nothing.
    #[tokio::test]
    async fn a_native_delta_commits_its_baseline_with_its_event() {
        let (root, pool, usage, mut tailer) = owner_fixture("native-once").await;
        tailer.persist().await.unwrap();
        assert!(!tailer.native.dirty);
        let (delta, _) = tailer
            .native
            .delta(
                usage.ingestion().await.unwrap(),
                "grok:turn",
                &native_usage(40),
                None,
            )
            .await
            .unwrap()
            .unwrap();
        tailer.pending_events.push(UsageEvent {
            provider: "grok".into(),
            output_tokens: delta.output,
            ..Default::default()
        });
        tailer.persist().await.unwrap();
        let mut restarted = UsageTailer::new(
            usage.clone(),
            pool.clone(),
            root.join("data"),
            root.join("home"),
        );
        restarted
            .restore_checkpoint(restarted.read_tailer_checkpoint().await.unwrap().unwrap())
            .unwrap();
        assert!(
            restarted
                .native
                .delta(
                    usage.ingestion().await.unwrap(),
                    "grok:turn",
                    &native_usage(40),
                    None
                )
                .await
                .unwrap()
                .is_none(),
            "the same record must not be billed twice"
        );
        assert_eq!(outbox(&root).await.len(), 1);
        usage.shutdown().await;
        pool.close().await;
        let _ = tokio::fs::remove_dir_all(root).await; // best-effort: the engine may still be closing files
    }

    static OWNER_GEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

    /// A state DB with one codex session whose provider id is not learnt yet,
    /// a usage journal (ClickHouse missing, so owed rows stay in the outbox)
    /// and a tailer over `<root>/home`.
    async fn owner_fixture(tag: &str) -> (PathBuf, DbPool, Arc<UsageEngine>, UsageTailer) {
        let root = std::env::temp_dir().join(format!("otto-owner-{tag}-{}", otto_core::new_id()));
        std::fs::create_dir_all(root.join("home/.codex/sessions/2026/11/13")).unwrap();
        let pool = otto_state::open(&root.join("state.db")).await.unwrap();
        let now = "2026-11-13T00:00:00Z";
        sqlx::query("INSERT INTO users(id,username,password_hash,display_name,is_root,created_at) VALUES('u','u','x','U',0,?)").bind(now).execute(&pool).await.unwrap();
        sqlx::query(
            "INSERT INTO workspaces(id,name,root_path,created_at) VALUES('w','w','/repo',?)",
        )
        .bind(now)
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query("INSERT INTO sessions(id,workspace_id,kind,provider,title,status,cwd,created_by,created_at,last_active_at,meta_json) VALUES('reviewer','w','agent','codex','t','running','/repo','u',?,?,'{}')").bind(now).bind(now).execute(&pool).await.unwrap();
        let usage = UsageEngine::start(
            crate::UsageConfig {
                enabled: true,
                clickhouse_path: Some(
                    root.join("missing-clickhouse")
                        .to_string_lossy()
                        .into_owned(),
                ),
                ..Default::default()
            },
            root.join("usage"),
        )
        .await;
        let mut tailer = UsageTailer::new(
            usage.clone(),
            pool.clone(),
            root.join("data"),
            root.join("home"),
        );
        tailer.generation = || OWNER_GEN.load(std::sync::atomic::Ordering::SeqCst);
        tailer.seed_existing_files().await;
        (root, pool, usage, tailer)
    }

    /// A fresh rollout: session_meta (id `psid`) and one cumulative snapshot.
    fn write_rollout(root: &Path, psid: &str) -> PathBuf {
        let file = root.join(
            "home/.codex/sessions/2026/11/13/rollout-2026-11-13T10-00-00-019ed94a-994a-7010-b01f-9b840c5b7068.jsonl",
        );
        let token = serde_json::json!({"type":"event_msg", "timestamp":"2026-11-13T10:00:05Z", "payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":100,"cached_input_tokens":80,"output_tokens":10}}}});
        let meta = serde_json::json!({"type":"session_meta","payload":{"id":psid,"cwd":"/repo"}});
        std::fs::write(&file, format!("{meta}\n{token}\n")).unwrap();
        file
    }

    async fn outbox(root: &Path) -> Vec<UsageEvent> {
        let journal = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(
                sqlx::sqlite::SqliteConnectOptions::new()
                    .filename(root.join("usage/usage-ingestion.sqlite3"))
                    .read_only(true),
            )
            .await
            .unwrap();
        let rows: Vec<String> = sqlx::query_scalar("SELECT payload FROM outbox")
            .fetch_all(&journal)
            .await
            .unwrap();
        journal.close().await;
        rows.iter()
            .map(|r| serde_json::from_str(r).unwrap())
            .collect()
    }

    #[tokio::test]
    async fn overlapping_profiles_bound_one_gap_and_backfill_without_rebilling() {
        let (root, pool, usage, mut tailer) = owner_fixture("profile-imports").await;
        tailer.owner_grace = Duration::ZERO;
        let raw = "019ed94a-994a-7010-b01f-9b840c5b7068";
        let meta = serde_json::json!({"type":"session_meta","payload":{"id":raw}});
        let snapshot = |total: u64, last: u64| {
            serde_json::json!({
                "type":"event_msg","timestamp":"2026-11-13T10:10:00Z",
                "payload":{"type":"token_count","info":{
                    "total_token_usage":{"input_tokens":total,"output_tokens":0},
                    "last_token_usage":{"input_tokens":last,"output_tokens":0}
                }}
            })
        };
        // The second profile repeats the first 50 and reports a final 30.
        // The remaining 20 are measured, with no individual turn yet.
        for (account, history) in [
            ("A", format!("{meta}\n{}\n", snapshot(50, 50))),
            (
                "B",
                format!("{meta}\n{}\n{}\n", snapshot(50, 50), snapshot(100, 30)),
            ),
        ] {
            let dir = root.join(format!("data/provider-accounts/{account}/sessions"));
            std::fs::create_dir_all(&dir).unwrap();
            let path = dir.join(format!("rollout-{raw}.jsonl"));
            std::fs::write(&path, history).unwrap();
            tailer.roots.codex.push(otto_transcript::roots::Root {
                dir,
                kind: RootKind::Account,
                label: "codex".into(),
            });
            tailer
                .tail_codex_file(&path, std::fs::metadata(&path).unwrap().len())
                .await
                .unwrap();
            tailer.persist().await.unwrap();
        }
        let start = chrono::NaiveDate::from_ymd_opt(2026, 11, 12).unwrap();
        let gaps = usage.import_gaps(start, false).await.unwrap();
        assert_eq!(gaps["ranges"].as_array().unwrap().len(), 1);
        assert_eq!(gaps["ranges"][0]["start"], 50);
        assert_eq!(gaps["ranges"][0]["end"], 70);
        assert_eq!(gaps["ranges"][0]["account_id"], "B");
        assert_eq!(
            usage.import_gaps(start, true).await.unwrap()["ranges"],
            serde_json::json!([])
        );
        let later = chrono::NaiveDate::from_ymd_opt(2026, 11, 15).unwrap();
        assert_eq!(
            usage.import_gaps(later, false).await.unwrap()["ranges"],
            serde_json::json!([])
        );
        tailer
            .restore_checkpoint(usage.ingestion_checkpoint().await.unwrap().unwrap())
            .unwrap();
        // A late owner may relink only its own profile. The displayed ID
        // changes across a restart while cumulative offsets still use raw.
        let mut owner = UsageEvent {
            session_id: "otto-owner".into(),
            workspace_id: "owned".into(),
            provider: outbox(&root).await[1].provider.clone(),
            account_id: "A".into(),
            ..Default::default()
        };
        tailer.import_gaps.relink(raw, &owner);
        tailer.persist().await.unwrap();
        assert_eq!(
            usage.import_gaps(start, true).await.unwrap()["ranges"],
            serde_json::json!([])
        );
        owner.account_id = "B".into();
        tailer.import_gaps.relink(raw, &owner);
        tailer.persist().await.unwrap();
        tailer
            .restore_checkpoint(usage.ingestion_checkpoint().await.unwrap().unwrap())
            .unwrap();
        let linked = usage.import_gaps(start, true).await.unwrap();
        assert_eq!(linked["ranges"][0]["session_id"], "otto-owner");
        assert_eq!(linked["ranges"][0]["account_id"], "B");
        for (name, total) in [("partial", 60), ("duplicate", 60), ("filled", 70)] {
            let path = root.join(format!("rollout-{name}.jsonl"));
            std::fs::write(&path, format!("{meta}\n{}\n", snapshot(total, 10))).unwrap();
            tailer
                .tail_codex_file(&path, std::fs::metadata(&path).unwrap().len())
                .await
                .unwrap();
            tailer.persist().await.unwrap();
            let gaps = usage.import_gaps(start, false).await.unwrap();
            if total == 60 {
                assert_eq!(gaps["ranges"][0]["session_id"], "otto-owner");
                assert_eq!(gaps["ranges"][0]["start"], 60);
                assert_eq!(gaps["ranges"][0]["end"], 70);
            } else {
                assert_eq!(gaps["ranges"], serde_json::json!([]));
            }
        }
        let rows = outbox(&root).await;
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].account_id, "A");
        assert_eq!(rows[1].account_id, "B");
        assert_eq!(rows.iter().map(|e| e.input_tokens).sum::<u64>(), 100);
        usage.shutdown().await;
        pool.close().await;
        let _ = tokio::fs::remove_dir_all(root).await;
    }

    #[tokio::test]
    async fn mixed_replay_and_late_owner_keep_exact_pr_and_unknown_totals() {
        let (root, pool, usage, mut tailer) = owner_fixture("work-replay").await;
        let raw = "019ed94a-994a-7010-b01f-9b840c5b7068";
        let file = write_rollout(&root, raw);
        let token = serde_json::json!({"type":"event_msg","timestamp":"2026-11-13T10:00:05Z","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":40,"cached_input_tokens":10,"output_tokens":10}}}});
        let meta = serde_json::json!({"type":"session_meta","payload":{"id":raw,"cwd":"/repo"}});
        std::fs::write(&file, format!("{meta}\n{token}\n")).unwrap();
        tailer.owner_grace = Duration::ZERO;
        tailer
            .scan_paths(HashSet::from([file.clone()]))
            .await
            .unwrap();
        let before = usage.ingestion().await.unwrap().pending(10).await.unwrap();
        assert_eq!(before.len(), 1);
        assert_eq!(before[0].event.workspace_id, EXTERNAL_WORKSPACE);

        let identity = serde_json::json!({"work":{"pr_number":42,"repo_id":"repo"}, "account_id":"one","prompt":"private"});
        sqlx::query("UPDATE sessions SET provider_session_id=?,meta_json=? WHERE id='reviewer'")
            .bind(raw)
            .bind(identity.to_string())
            .execute(&pool)
            .await
            .unwrap();
        tailer.rebuild_attribution().await;
        let owner = tailer.lookup_codex(raw).await.unwrap();
        for _ in 0..2 {
            tailer.maybe_reattribute_external(raw, &owner).await;
        }
        // A copied profile with overlapping history must not bill again.
        let copy = file.with_file_name("rollout-copy.jsonl");
        std::fs::copy(&file, &copy).unwrap();
        tailer
            .tail_codex_file(&copy, std::fs::metadata(&copy).unwrap().len())
            .await
            .unwrap();
        tailer.persist().await.unwrap();

        for (tid, tokens) in [("retry", 20), ("unknown", 30)] {
            let turn = crate::RuntimeTurnUsage {
                session_id: tid.into(),
                turn_id: "1".into(),
                provider: "pi".into(),
                workspace_id: "w".into(),
                settled_at: "2026-11-13T10:01:05Z".into(),
                usage: otto_core::agent_runtime::TurnTokenUsage {
                    input_tokens: tokens,
                    ..Default::default()
                },
                ..Default::default()
            };
            let (id, mut event) = crate::runtime_turn_event(&turn).unwrap();
            if tid == "retry" {
                event.apply_identity(&identity);
            }
            assert!(usage
                .enqueue_runtime_turn(id.clone(), event.clone())
                .await
                .unwrap());
            assert!(!usage.enqueue_runtime_turn(id, event).await.unwrap());
        }
        let rows = usage.ingestion().await.unwrap().pending(10).await.unwrap();
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0].event_id, before[0].event_id);
        assert_eq!(rows[0].event.workspace_id, "w");
        assert_eq!(rows[0].event.account_id, "one");
        assert!(!serde_json::to_string(&rows).unwrap().contains("private"));
        let mut sums = HashMap::new();
        for row in rows {
            let e = row.event;
            *sums.entry(e.pr_number).or_insert(0_u64) +=
                e.input_tokens + e.output_tokens + e.cache_read_tokens + e.cache_write_tokens;
        }
        assert_eq!(
            sums,
            HashMap::from([("42".to_owned(), 70), (String::new(), 30)])
        );
        usage.shutdown().await;
        pool.close().await;
        let _ = tokio::fs::remove_dir_all(root).await;
    }

    /// Codex learns its provider id from the rollout after the CLI wrote it
    /// (parallel same-cwd reviewers stay ambiguous for a while). The first
    /// turns used to land as external and stay there; now the young rollout
    /// waits unread — across passes and a daemon restart — and is billed to
    /// its Otto session exactly once when the id appears.
    #[tokio::test]
    async fn a_young_codex_rollout_waits_for_its_session_and_bills_once() {
        let (root, pool, usage, mut tailer) = owner_fixture("codex").await;
        let file = write_rollout(&root, "psid-late");
        tailer
            .scan_paths(HashSet::from([file.clone()]))
            .await
            .unwrap();
        assert!(
            outbox(&root).await.is_empty(),
            "no owner yet: nothing billed"
        );
        assert_eq!(
            tailer.cursors.get(&file),
            Some(0),
            "the cursor did not move"
        );
        // The watcher reports nothing new: the waiting rollout is still retried
        // (and still waits), and other files' passes are not held up by it.
        tailer.scan_paths(HashSet::new()).await.unwrap();
        assert!(tailer.owner_wait.contains_key(&file));
        assert!(outbox(&root).await.is_empty());

        // Restart while it waits: the boot seed must not skip the rollout to EOF.
        let mut restarted = UsageTailer::new(
            usage.clone(),
            pool.clone(),
            root.join("data"),
            root.join("home"),
        );
        restarted.generation = || OWNER_GEN.load(std::sync::atomic::Ordering::SeqCst);
        restarted
            .restore_checkpoint(usage.ingestion_checkpoint().await.unwrap().unwrap())
            .unwrap();
        restarted.seed_existing_files().await;
        assert_eq!(restarted.cursors.get(&file), Some(0));
        restarted.scan_once().await.unwrap();
        assert!(
            outbox(&root).await.is_empty(),
            "still no owner after restart"
        );

        // The manager claims the rollout (a sessions write moves the generation).
        sqlx::query("UPDATE sessions SET provider_session_id='psid-late' WHERE id='reviewer'")
            .execute(&pool)
            .await
            .unwrap();
        OWNER_GEN.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        restarted.scan_paths(HashSet::new()).await.unwrap();
        let rows = outbox(&root).await;
        assert_eq!(rows.len(), 1, "billed once: {rows:?}");
        assert_eq!(
            (rows[0].workspace_id.as_str(), rows[0].session_id.as_str()),
            ("w", "reviewer")
        );
        assert_eq!(
            (
                rows[0].input_tokens,
                rows[0].cache_read_tokens,
                rows[0].output_tokens
            ),
            (20, 80, 10)
        );
        assert!(!restarted.owner_wait.contains_key(&file));
        // Later passes (event-driven and full) never bill it again.
        restarted
            .scan_paths(HashSet::from([file.clone()]))
            .await
            .unwrap();
        restarted.scan_once().await.unwrap();
        assert_eq!(outbox(&root).await.len(), 1);
        usage.shutdown().await;
        pool.close().await;
        let _ = tokio::fs::remove_dir_all(root).await;
    }

    /// A Codex thread (structured runtime) writes its usual rollout under its
    /// native thread id: billed to the thread and its workspace, never as
    /// external (and only once — the runtime itself records nothing for codex).
    #[tokio::test]
    async fn a_runtime_thread_rollout_bills_to_the_thread_not_external() {
        let (root, pool, usage, mut tailer) = owner_fixture("thread").await;
        sqlx::query("INSERT INTO agent_runtime_sessions(id,workspace_id,provider,title,cwd,native_thread_id,created_by,created_at,last_active_at) VALUES('thread-1','w','codex','t','/repo','psid-thread','u','2026-11-13T00:00:00Z','2026-11-13T00:00:00Z')")
            .execute(&pool)
            .await
            .unwrap();
        let file = write_rollout(&root, "psid-thread");
        tailer
            .scan_paths(HashSet::from([file.clone()]))
            .await
            .unwrap();
        let rows = outbox(&root).await;
        assert_eq!(rows.len(), 1, "{rows:?}");
        assert_eq!(
            (
                rows[0].workspace_id.as_str(),
                rows[0].session_id.as_str(),
                rows[0].provider.as_str()
            ),
            ("w", "thread-1", "codex")
        );
        tailer.scan_once().await.unwrap();
        assert_eq!(outbox(&root).await.len(), 1);
        usage.shutdown().await;
        pool.close().await;
        let _ = tokio::fs::remove_dir_all(root).await;
    }

    /// A rollout no Otto session ever claims is external once the grace is
    /// over — still exactly once.
    #[tokio::test]
    async fn an_unclaimed_codex_rollout_lands_as_external_after_the_grace() {
        let (root, pool, usage, mut tailer) = owner_fixture("external").await;
        let file = write_rollout(&root, "psid-terminal");
        tailer
            .scan_paths(HashSet::from([file.clone()]))
            .await
            .unwrap();
        assert!(outbox(&root).await.is_empty());
        // The grace runs out (a zero grace stands in for 180 s passing).
        tailer.owner_grace = Duration::ZERO;
        tailer.scan_paths(HashSet::new()).await.unwrap();
        let rows = outbox(&root).await;
        assert_eq!(rows.len(), 1, "{rows:?}");
        assert_eq!(rows[0].workspace_id, EXTERNAL_WORKSPACE);
        assert_eq!(rows[0].session_id, "019ed94a-994a-7010-b01f-9b840c5b7068");
        assert_eq!(rows[0].input_tokens, 20);
        assert!(tailer.owner_wait.is_empty());
        tailer
            .scan_paths(HashSet::from([file.clone()]))
            .await
            .unwrap();
        tailer.scan_once().await.unwrap();
        assert_eq!(outbox(&root).await.len(), 1, "no row is written twice");
        usage.shutdown().await;
        pool.close().await;
        let _ = tokio::fs::remove_dir_all(root).await;
    }

    #[test]
    fn checkpoint_preserves_seen_fifo_and_late_claude_correction() {
        let path = std::env::temp_dir().join(format!("otto-not-written-{}", otto_core::new_id()));
        let mut seen = SeenKeys::load(&path, 2);
        seen.insert("old");
        seen.insert("response:r");
        seen.insert("other");
        let state = seen.checkpoint();
        let mut restored = SeenKeys::load(&path, 2);
        restored.restore_checkpoint(state.clone()).unwrap();
        assert_eq!(state, restored.checkpoint());
        assert!(!restored.contains("old"));
        assert!(restored.contains("response:r"));
        let mut folder = ResponseFolder::new(4);
        let line = |n| {
            parse_claude_line(&format!(r#"{{"type":"assistant","timestamp":"2026-10-18T00:00:00Z","requestId":"r","message":{{"id":"response","usage":{{"output_tokens":{n}}},"stop_reason":"end_turn"}}}}"#)).unwrap()
        };
        folder.remember("response:r", &line(100));
        let mut folder: ResponseFolder =
            serde_json::from_value(serde_json::to_value(folder).unwrap()).unwrap();
        let mut out = Vec::new();
        folder.push(&mut None, line(150), 100, &mut restored, &mut out);
        assert_eq!(out.len(), 1);
        assert_eq!(
            out[0].usage.output, 50,
            "restart must retain correction baseline"
        );
    }
}
