//! Shared language-server pool: ONE server process per `(owner, lang, root, ssh)`,
//! multiplexed across every `/ws/lsp` socket of that owner that asks for it.
//!
//! Scale, memory & process-hygiene invariants:
//! - Zero pre-spawning: servers launch only when a code document opens, scoped
//!   to its module root (`go.mod`, `pom.xml`, `Cargo.toml`, `tsconfig.json`, `pyproject.toml`).
//! - Lightweight formats (`markdown`, `csv`, `sql`, `json`, `yaml`) never spawn processes.
//! - Concurrent servers are capped at [`MAX_SERVERS_PER_OWNER`] (`3`) and
//!   [`MAX_GLOBAL_SERVERS`] (`3`) (ESLint servers apart, at [`MAX_ESLINT_SERVERS`]), with
//!   total child RSS bounded by [`LSP_RSS_BUDGET_BYTES`] (`1.2 GiB`). The RSS sweep only ever evicts servers
//!   with no attached socket (going over budget beats killing an open editor's
//!   server); a new spawn over the count cap evicts a socket-less server first
//!   and an in-use one only when there is no other choice, telling its sockets
//!   (`otto/lspEvicted`). The active/just-requested server is never evicted.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use axum::extract::ws::Utf8Bytes;
use dashmap::DashMap;
use tokio::io::{AsyncBufRead, AsyncWrite};
use tokio::sync::mpsc;

use super::pool_mux::run_actor;
use super::pool_spawn::build_process_spawner;
pub use super::pool_spawn::build_remote_lsp_script;
use super::servers;
use crate::environments::module_sdks::effective_go_build_tags_for_paths_in_project;
use crate::environments::EnvironmentManager;
use crate::types::{IdeProjectEnvironment, IdeSshSpec};

/// How long an unused server outlives its last socket when documents remain open.
pub const IDLE_TIMEOUT: Duration = Duration::from_secs(45);
/// Grace period after a server has 0 attached sockets and 0 open documents
/// (long enough that tab switches, reloads, and brief pauses never kill warm `gopls` / LSPs;
/// memory stays bounded by `LSP_RSS_BUDGET_BYTES` and `MAX_SERVERS_PER_OWNER`).
pub(super) const POST_DOC_IDLE_GRACE: Duration = Duration::from_secs(60);
/// Maximum concurrent pooled language servers per user (`<= 3` LRU).
pub const MAX_SERVERS_PER_OWNER: usize = 3;
/// Maximum concurrent pooled language servers across the entire daemon (`<= 3` LRU).
pub const MAX_GLOBAL_SERVERS: usize = 3;
/// ESLint servers (one per open package), counted apart from the caps above so a linter
/// never evicts the file's own language server.
pub const MAX_ESLINT_SERVERS: usize = 2;
/// Total child RSS budget across all pooled language servers (`1.2 GiB`).
pub const LSP_RSS_BUDGET_BYTES: u64 = 1_288_490_188;
/// Queued client → server messages per pooled server (backpressure).
pub(super) const DATA_CAPACITY: usize = 1024;
/// Bytes queued for a server's stdin before the actor stops accepting client messages.
pub const WRITE_QUEUE_MAX_BYTES: usize = 8 * 1024 * 1024;
/// Queued server → client messages per socket before the socket is dropped.
const CLIENT_CAPACITY: usize = 1024;
/// Parsed server messages buffered between the stdout reader and the actor.
pub(super) const SERVER_CAPACITY: usize = 256;

/// Identity of a pooled server.
///
/// For local `go` (`gopls`) servers, `go_build_tags` holds the canonical sorted
/// build tags (`(root, sorted_tags)`) so distinct build-tag configurations never
/// collide on the same pool entry.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct PoolKey {
    pub owner: String,
    pub lang: String,
    pub root: String,
    pub ssh: Option<IdeSshSpec>,
    pub go_build_tags: Vec<String>,
}

/// Optional fallback command + args (used by Remote SSH spawning).
#[derive(Clone, Debug, Default)]
pub struct SpawnLaunch {
    pub cmd: String,
    pub args: Vec<String>,
    pub fallback_cmd: Option<String>,
    pub fallback_args: Vec<String>,
    /// Opened umbrella/project root so child modules can inherit project-level SDK pins (BUG-6).
    pub project_root: Option<String>,
    /// Project-pinned Zig SDK home so remote SSH launches select the matching ZLS slot (BUG-4).
    pub zig_home: Option<String>,
    /// Verified TypeScript `tsdk` (`typescript/lib`) path on the target host for standalone Vue LSP (RED-2).
    pub vue_tsdk: Option<String>,
    /// True when `PoolKey::root` was already resolved to the module root by the caller
    /// (e.g. `prepare_lsp_ws_session`), avoiding a duplicate filesystem root walk on attach.
    pub root_resolved: bool,
}

impl SpawnLaunch {
    pub fn primary(cmd: impl Into<String>, args: Vec<String>) -> Self {
        Self {
            cmd: cmd.into(),
            args,
            fallback_cmd: None,
            fallback_args: Vec::new(),
            project_root: None,
            zig_home: None,
            vue_tsdk: None,
            root_resolved: false,
        }
    }
}

/// A started server's framed-stdio ends.
pub struct ServerIo {
    pub reader: Box<dyn AsyncBufRead + Send + Unpin>,
    pub writer: Box<dyn AsyncWrite + Send + Unpin>,
    pub child: Option<tokio::process::Child>,
}

/// Starts a server for `key` with `launch`.
pub type Spawner = Arc<dyn Fn(&PoolKey, &SpawnLaunch) -> std::io::Result<ServerIo> + Send + Sync>;
pub(crate) type RssProbe = Arc<dyn Fn(&PoolKey, Option<u32>) -> u64 + Send + Sync>;

/// Production spawner bound directly to an [`EnvironmentManager`] instance.
pub fn process_spawner_with_engine(data_dir: PathBuf, environments: EnvironmentManager) -> Spawner {
    build_process_spawner(data_dir, Some(environments), Arc::new(DashMap::new()))
}

/// Production spawner supporting both Local and Remote SSH (`ssh -T`) workspaces.
pub fn process_spawner_with_data_dir(data_dir: PathBuf) -> Spawner {
    build_process_spawner(data_dir, None, Arc::new(DashMap::new()))
}

/// Default spawner when no explicit `data_dir` is supplied.
pub fn process_spawner() -> Spawner {
    process_spawner_with_data_dir(std::env::temp_dir())
}

pub(super) enum Ctl {
    Attach {
        client: u64,
        tx: mpsc::Sender<Utf8Bytes>,
    },
    Detach {
        client: u64,
    },
    WatchedFile {
        uri: String,
        change_type: u8,
    },
    WatchedFiles(Vec<(String, u8)>),
    /// Stop the server; attached sockets get an `otto/lspEvicted` notice with
    /// this reason (see [`EvictReason`]) before they close.
    Evict(EvictReason),
}

/// Why a pooled server was stopped while sockets may still be attached; sent
/// to them as `otto/lspEvicted { reason }` so the editor can reattach.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EvictReason {
    /// A new server needed a slot and every server had an open editor.
    ServerCap,
    /// The project's Go build tags changed; reattach for a server with the new tags.
    BuildTagsChanged,
    /// The project's selected toolchain changed (C/C++: which clangd runs).
    ToolchainChanged,
    /// The user switched workspace roots (only servers with no socket).
    WorkspaceSwitched,
    /// Over the RSS budget (only servers with no socket).
    MemoryBudget,
    /// The daemon is shutting down.
    Shutdown,
}

impl EvictReason {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ServerCap => "server_cap",
            Self::BuildTagsChanged => "build_tags_changed",
            Self::ToolchainChanged => "toolchain_changed",
            Self::WorkspaceSwitched => "workspace_switched",
            Self::MemoryBudget => "memory_budget",
            Self::Shutdown => "shutdown",
        }
    }
}

pub(super) struct Data {
    pub(super) client: u64,
    pub(super) text: String,
    pub(super) reserved_bytes: usize,
}

pub(super) struct Entry {
    pub(super) gen: u64,
    pub(super) child_pid: Option<u32>,
    pub(super) ctl: mpsc::UnboundedSender<Ctl>,
    pub(super) data: mpsc::Sender<Data>,
    pub(super) ingress_bytes: Arc<AtomicUsize>,
    pub(super) ingress_drained: Arc<tokio::sync::Notify>,
    pub(super) open_docs: Arc<AtomicUsize>,
    pub(super) active_clients: Arc<AtomicUsize>,
    pub(super) last_active: Arc<AtomicU64>,
    pub(super) go_build_tags: Vec<String>,
}

struct InflightGuard<'a> {
    inflight: &'a (Mutex<HashSet<PoolKey>>, Condvar),
    key: PoolKey,
}

impl Drop for InflightGuard<'_> {
    fn drop(&mut self) {
        let mut set = self.inflight.0.lock().unwrap_or_else(|e| e.into_inner());
        set.remove(&self.key);
        self.inflight.1.notify_all();
    }
}

/// The pool: one entry (actor task + server) per [`PoolKey`].
pub struct LspPool {
    pub(super) entries: Mutex<HashMap<PoolKey, Entry>>,
    inflight: (Mutex<HashSet<PoolKey>>, Condvar),
    spawner: Spawner,
    pub(super) idle: Duration,
    pub(super) write_cap: usize,
    next_client: AtomicU64,
    next_gen: AtomicU64,
    pub(super) activity_seq: Arc<AtomicU64>,
    pub(super) environments: Option<EnvironmentManager>,
    owner_privileges: Arc<DashMap<String, bool>>,
    pub(super) go_build_tags_by_root: DashMap<String, Vec<String>>,
    pub(super) project_go_tag_roots: DashMap<String, Vec<String>>,
    pub(super) root_mismatches:
        DashMap<(String, String), super::servers_root::ProjectRootMismatchReport>,
    pub(super) rss_probe_override: Option<RssProbe>,
}

/// One socket's attachment. Dropping it synchronously decrements `active_clients`
/// and detaches the socket from the server mux.
pub struct Attached {
    client: u64,
    pub root: String,
    pub lang: String,
    pub root_mismatch: Option<super::servers_root::ProjectRootMismatchReport>,
    pub rx: mpsc::Receiver<Utf8Bytes>,
    ctl: mpsc::UnboundedSender<Ctl>,
    data: mpsc::Sender<Data>,
    active_clients: Arc<AtomicUsize>,
    ingress_bytes: Arc<AtomicUsize>,
    ingress_drained: Arc<tokio::sync::Notify>,
    ingress_cap: usize,
}

impl Attached {
    fn try_reserve_ingress(&self, len: usize) -> bool {
        let mut cur = self.ingress_bytes.load(Ordering::Acquire);
        loop {
            // Always admit at least 1 frame when current ingress backlog is 0 so a
            // single large frame never deadlocks.
            if cur != 0 && cur.saturating_add(len) > self.ingress_cap {
                return false;
            }
            let next = cur.saturating_add(len);
            match self.ingress_bytes.compare_exchange_weak(
                cur,
                next,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => return true,
                Err(actual) => cur = actual,
            }
        }
    }

    pub async fn send(&self, text: String) -> bool {
        let len = text.len();
        loop {
            if self.data.is_closed() {
                return false;
            }
            let notified = self.ingress_drained.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if self.try_reserve_ingress(len) {
                struct IngressGuard<'a> {
                    bytes: &'a AtomicUsize,
                    drained: &'a tokio::sync::Notify,
                    amount: usize,
                }
                impl Drop for IngressGuard<'_> {
                    fn drop(&mut self) {
                        if self.amount > 0 {
                            self.bytes.fetch_sub(self.amount, Ordering::AcqRel);
                            self.drained.notify_waiters();
                        }
                    }
                }
                let mut guard = IngressGuard {
                    bytes: &self.ingress_bytes,
                    drained: &self.ingress_drained,
                    amount: len,
                };
                let res = self
                    .data
                    .send(Data {
                        client: self.client,
                        text,
                        reserved_bytes: len,
                    })
                    .await;
                if res.is_ok() {
                    guard.amount = 0;
                    return true;
                }
                return false;
            }
            tokio::select! {
                biased;
                _ = self.data.closed() => return false,
                _ = &mut notified => {}
            }
        }
    }
}

impl Drop for Attached {
    fn drop(&mut self) {
        self.active_clients.fetch_sub(1, Ordering::AcqRel);
        let _ = self.ctl.send(Ctl::Detach {
            client: self.client,
        });
    }
}

impl LspPool {
    pub fn new(spawner: Spawner, idle: Duration) -> Arc<Self> {
        Self::with_write_cap(spawner, idle, WRITE_QUEUE_MAX_BYTES)
    }

    pub fn new_with_environments(
        spawner: Spawner,
        idle: Duration,
        environments: EnvironmentManager,
    ) -> Arc<Self> {
        Self::new_inner(
            spawner,
            idle,
            WRITE_QUEUE_MAX_BYTES,
            Some(environments),
            None,
        )
    }

    pub fn new_managed(
        data_dir: PathBuf,
        idle: Duration,
        environments: EnvironmentManager,
    ) -> Arc<Self> {
        let owner_privileges = Arc::new(DashMap::new());
        let spawner = build_process_spawner(
            data_dir,
            Some(environments.clone()),
            Arc::clone(&owner_privileges),
        );
        Arc::new(Self {
            entries: Mutex::new(HashMap::new()),
            inflight: (Mutex::new(HashSet::new()), Condvar::new()),
            spawner,
            idle,
            write_cap: WRITE_QUEUE_MAX_BYTES,
            next_client: AtomicU64::new(1),
            next_gen: AtomicU64::new(1),
            activity_seq: Arc::new(AtomicU64::new(1)),
            environments: Some(environments),
            owner_privileges,
            go_build_tags_by_root: DashMap::new(),
            project_go_tag_roots: DashMap::new(),
            root_mismatches: DashMap::new(),
            rss_probe_override: None,
        })
    }

    pub fn with_write_cap(spawner: Spawner, idle: Duration, write_cap: usize) -> Arc<Self> {
        Self::new_inner(spawner, idle, write_cap, None, None)
    }

    pub(crate) fn new_inner(
        spawner: Spawner,
        idle: Duration,
        write_cap: usize,
        environments: Option<EnvironmentManager>,
        rss_probe_override: Option<RssProbe>,
    ) -> Arc<Self> {
        Arc::new(Self {
            entries: Mutex::new(HashMap::new()),
            inflight: (Mutex::new(HashSet::new()), Condvar::new()),
            spawner,
            idle,
            write_cap,
            next_client: AtomicU64::new(1),
            next_gen: AtomicU64::new(1),
            activity_seq: Arc::new(AtomicU64::new(1)),
            environments,
            owner_privileges: Arc::new(DashMap::new()),
            go_build_tags_by_root: DashMap::new(),
            project_go_tag_roots: DashMap::new(),
            root_mismatches: DashMap::new(),
            rss_probe_override,
        })
    }

    /// Compare `file_path` against `active_lsp_root` using
    /// [`super::servers_root::inspect_file_project_root_mismatch`], record any verified
    /// mismatch on the pool (clearing resolved ones), and return the diagnostic report (OT-16.07).
    pub fn check_file_root_mismatch(
        &self,
        lang: &str,
        file_path: &str,
        active_lsp_root: &str,
        allowed_roots: &[PathBuf],
    ) -> std::io::Result<super::servers_root::ProjectRootMismatchReport> {
        let norm_lang = servers::normalize_lsp_lang(lang).to_string();
        let report = super::servers_root::inspect_file_project_root_mismatch(
            &norm_lang,
            file_path,
            active_lsp_root,
            allowed_roots,
        )?;
        let map_key = (norm_lang.clone(), report.file_path.clone());
        if report.is_mismatched {
            tracing::warn!(
                lang = norm_lang.as_str(),
                file = report.file_path.as_str(),
                active_root = report.active_lsp_root.as_str(),
                expected_root = report.expected_project_root.as_str(),
                kind = ?report.mismatch_kind,
                "LSP file analyzed under mismatched project root"
            );
            self.root_mismatches.insert(map_key, report.clone());
        } else {
            self.root_mismatches.remove(&map_key);
        }
        Ok(report)
    }

    pub fn active_root_mismatches(&self) -> Vec<super::servers_root::ProjectRootMismatchReport> {
        self.root_mismatches
            .iter()
            .map(|r| r.value().clone())
            .collect()
    }

    /// Return the actual attached local LSP server root currently serving `file_path`
    /// for `(owner, lang)`, choosing the deepest (most specific) ancestor root when
    /// multiple pooled servers exist (OT-16.07).
    #[allow(clippy::disallowed_methods)]
    pub fn attached_root_for_file(
        &self,
        owner: &str,
        lang: &str,
        file_path: &str,
    ) -> Option<String> {
        let norm_lang = servers::normalize_lsp_lang(lang);
        let file_canon =
            std::fs::canonicalize(file_path).unwrap_or_else(|_| PathBuf::from(file_path));
        let entries = self.lock();
        let mut best: Option<(usize, String)> = None;
        for key in entries.keys() {
            if key.ssh.is_some() || key.lang != norm_lang {
                continue;
            }
            if !owner.is_empty() && key.owner != owner {
                continue;
            }
            let root_canon =
                std::fs::canonicalize(&key.root).unwrap_or_else(|_| PathBuf::from(&key.root));
            if file_canon == root_canon || file_canon.starts_with(&root_canon) {
                let depth = root_canon.components().count();
                if best.as_ref().is_none_or(|(d, _)| depth > *d) {
                    best = Some((depth, root_canon.to_string_lossy().into_owned()));
                }
            }
        }
        best.map(|(_, r)| r)
    }

    pub fn record_owner_privilege(&self, owner: &str, is_root: bool) {
        self.owner_privileges.insert(owner.to_string(), is_root);
    }

    pub(super) fn owner_is_root(&self, owner: &str) -> bool {
        self.owner_privileges
            .get(owner)
            .map(|r| *r)
            .unwrap_or(false)
    }

    fn normalize_tag_root(root: &str) -> String {
        let trimmed = root.trim();
        if trimmed == "/" {
            "/".to_string()
        } else {
            trimmed.trim_end_matches('/').to_string()
        }
    }

    /// Update active Go build tags for `root` and evict/restart any local `go`
    /// language servers under `root` whose effective build tags changed.
    pub fn set_go_build_tags(&self, root: &str, tags: Vec<String>) {
        let norm = Self::normalize_tag_root(root);
        if norm.is_empty() {
            return;
        }
        let clean = crate::go_build_tags::validate_go_build_tags(&tags).unwrap_or_default();
        self.go_build_tags_by_root.insert(norm, clean);
        self.evict_stale_go_servers();
    }

    /// Resolve effective Go build tags for `root` from explicit pool overrides
    /// (longest ancestor root match) or the hydrated [`EnvironmentManager`].
    pub fn go_build_tags(&self, root: &str) -> Vec<String> {
        let norm = Self::normalize_tag_root(root);
        if norm.is_empty() {
            return Vec::new();
        }
        let norm_path = Path::new(&norm);
        let mut best: Option<(usize, Vec<String>)> = None;
        for item in self.go_build_tags_by_root.iter() {
            let mr = item.key();
            if (norm == *mr || norm_path.starts_with(Path::new(mr)))
                && best.as_ref().is_none_or(|(len, _)| mr.len() > *len)
            {
                best = Some((mr.len(), item.value().clone()));
            }
        }
        if let Some((_, tags)) = best {
            return tags;
        }
        self.environments
            .as_ref()
            .map(|e| e.effective_go_build_tags_for_local_root(&norm))
            .unwrap_or_default()
    }

    /// Synchronize project-level and per-module Go build tags after `PUT /ide/environments`,
    /// evicting affected local `go` servers (including cleared sibling module roots)
    /// whose effective tags changed.
    pub fn sync_project_go_build_tags(&self, project_root: &str, env: &IdeProjectEnvironment) {
        let norm = Self::normalize_tag_root(project_root);
        if norm.is_empty() {
            return;
        }
        if let Some((_, prev_roots)) = self.project_go_tag_roots.remove(&norm) {
            for r in prev_roots {
                self.go_build_tags_by_root.remove(&r);
            }
        }
        let norm_path = Path::new(&norm);
        let stale_keys: Vec<String> = self
            .go_build_tags_by_root
            .iter()
            .filter(|it| it.key() == &norm || Path::new(it.key()).starts_with(norm_path))
            .map(|it| it.key().clone())
            .collect();
        for k in stale_keys {
            self.go_build_tags_by_root.remove(&k);
        }

        let mut tracked_roots = Vec::new();
        let root_tags = effective_go_build_tags_for_paths_in_project(
            Some(&norm),
            env,
            std::slice::from_ref(&norm),
            true,
        );
        self.go_build_tags_by_root.insert(norm.clone(), root_tags);
        tracked_roots.push(norm.clone());

        for ar in &env.additional_roots {
            let ar_norm = Self::normalize_tag_root(ar);
            if !ar_norm.is_empty() {
                let ar_tags = effective_go_build_tags_for_paths_in_project(
                    Some(&norm),
                    env,
                    std::slice::from_ref(&ar_norm),
                    true,
                );
                self.go_build_tags_by_root.insert(ar_norm.clone(), ar_tags);
                if !tracked_roots.contains(&ar_norm) {
                    tracked_roots.push(ar_norm);
                }
            }
        }
        for mod_root in env.module_go_build_tags.keys() {
            let mr_norm = Self::normalize_tag_root(mod_root);
            if !mr_norm.is_empty() {
                let mr_tags = effective_go_build_tags_for_paths_in_project(
                    Some(&norm),
                    env,
                    std::slice::from_ref(&mr_norm),
                    true,
                );
                self.go_build_tags_by_root.insert(mr_norm.clone(), mr_tags);
                if !tracked_roots.contains(&mr_norm) {
                    tracked_roots.push(mr_norm);
                }
            }
        }
        self.project_go_tag_roots.insert(norm, tracked_roots);
        self.evict_stale_go_servers();
    }

    pub fn live_servers(&self) -> usize {
        self.lock().len()
    }

    pub(super) fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<PoolKey, Entry>> {
        self.entries.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn attach(
        self: &Arc<Self>,
        key: PoolKey,
        cmd: &str,
        args: &[String],
    ) -> std::io::Result<Attached> {
        self.attach_launch(key, &SpawnLaunch::primary(cmd, args.to_vec()))
    }

    pub fn attach_launch(
        self: &Arc<Self>,
        key: PoolKey,
        launch: &SpawnLaunch,
    ) -> std::io::Result<Attached> {
        self.attach_launch_with_file(key, launch, None)
    }

    pub fn attach_launch_with_file(
        self: &Arc<Self>,
        mut key: PoolKey,
        launch: &SpawnLaunch,
        file_hint: Option<&str>,
    ) -> std::io::Result<Attached> {
        if servers::is_lightweight_non_lsp_lang(&key.lang) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::Unsupported,
                format!(
                    "language '{}' uses built-in lightweight intelligence without an external LSP process",
                    key.lang
                ),
            ));
        }
        key.lang = servers::normalize_lsp_lang(&key.lang).to_string();
        if key.ssh.is_none() && !launch.root_resolved {
            key.root = servers::resolve_lsp_module_root(&key.lang, &key.root, file_hint, &[])?;
        }
        let root_mismatch = if key.ssh.is_none() {
            file_hint.and_then(|fh| {
                self.check_file_root_mismatch(&key.lang, fh, &key.root, &[])
                    .ok()
                    .filter(|r| r.is_mismatched)
            })
        } else {
            None
        };
        let go_tags = if key.lang == "go" && key.ssh.is_none() {
            let resolved = if key.go_build_tags.is_empty() {
                self.go_build_tags(&key.root)
            } else {
                key.go_build_tags.clone()
            };
            key.go_build_tags = crate::go_build_tags::canonicalize_go_build_tags(&resolved);
            resolved
        } else {
            key.go_build_tags.clear();
            Vec::new()
        };

        let client = self.next_client.fetch_add(1, Ordering::Relaxed);
        let (out_tx, rx) = mpsc::channel(CLIENT_CAPACITY);

        let _inflight_guard = loop {
            {
                let mut entries = self.lock();
                if let Some(e) = entries.get(&key) {
                    if e.ctl
                        .send(Ctl::Attach {
                            client,
                            tx: out_tx.clone(),
                        })
                        .is_ok()
                    {
                        e.active_clients.fetch_add(1, Ordering::AcqRel);
                        let tick = self.activity_seq.fetch_add(1, Ordering::Relaxed);
                        e.last_active.store(tick, Ordering::Release);
                        let active_clients = Arc::clone(&e.active_clients);
                        let ctl = e.ctl.clone();
                        let data = e.data.clone();
                        let ingress_bytes = Arc::clone(&e.ingress_bytes);
                        let ingress_drained = Arc::clone(&e.ingress_drained);
                        drop(entries);
                        if self.rss_probe_override.is_some() {
                            self.enforce_rss_budget(Some(&key));
                        }
                        return Ok(Attached {
                            client,
                            root: key.root,
                            lang: key.lang,
                            root_mismatch,
                            rx,
                            ctl,
                            data,
                            active_clients,
                            ingress_bytes,
                            ingress_drained,
                            ingress_cap: self.write_cap,
                        });
                    }
                    entries.remove(&key);
                }
            }

            let mut set = self.inflight.0.lock().unwrap_or_else(|e| e.into_inner());
            if set.contains(&key) {
                while set.contains(&key) {
                    set = self.inflight.1.wait(set).unwrap_or_else(|e| e.into_inner());
                }
                continue;
            }
            set.insert(key.clone());
            break InflightGuard {
                inflight: &self.inflight,
                key: key.clone(),
            };
        };

        if self.rss_probe_override.is_some() {
            self.enforce_rss_budget(Some(&key));
        }
        let evicted_pre = {
            let mut entries = self.lock();
            Self::evict_count_excess(&mut entries, &key.owner, &key, 1)
        };
        Self::finish_evicted_entries(evicted_pre, EvictReason::ServerCap);

        let owner_is_root = self.owner_is_root(&key.owner);

        let io = (self.spawner)(&key, launch)?;
        let child_pid = io.child.as_ref().and_then(tokio::process::Child::id);
        let gen = self.next_gen.fetch_add(1, Ordering::Relaxed);
        let init_tick = self.activity_seq.fetch_add(1, Ordering::Relaxed);
        let open_docs = Arc::new(AtomicUsize::new(0));
        let active_clients = Arc::new(AtomicUsize::new(1));
        let last_active = Arc::new(AtomicU64::new(init_tick));
        let ingress_bytes = Arc::new(AtomicUsize::new(0));
        let ingress_drained = Arc::new(tokio::sync::Notify::new());
        let (ctl, ctl_rx) = mpsc::unbounded_channel();
        let (data, data_rx) = mpsc::channel(DATA_CAPACITY);
        let _ = ctl.send(Ctl::Attach { client, tx: out_tx });

        let evicted_post = {
            let mut entries = self.lock();
            let ev = Self::evict_count_excess(&mut entries, &key.owner, &key, 1);
            entries.insert(
                key.clone(),
                Entry {
                    gen,
                    child_pid,
                    ctl: ctl.clone(),
                    data: data.clone(),
                    ingress_bytes: Arc::clone(&ingress_bytes),
                    ingress_drained: Arc::clone(&ingress_drained),
                    open_docs: Arc::clone(&open_docs),
                    active_clients: Arc::clone(&active_clients),
                    last_active: Arc::clone(&last_active),
                    go_build_tags: go_tags.clone(),
                },
            );
            ev
        };
        Self::finish_evicted_entries(evicted_post, EvictReason::ServerCap);
        drop(_inflight_guard);
        if self.rss_probe_override.is_some() {
            self.enforce_rss_budget(Some(&key));
        } else {
            let pool_bg = Arc::clone(self);
            let protect_bg = key.clone();
            tokio::task::spawn_blocking(move || {
                pool_bg.enforce_rss_budget(Some(&protect_bg));
            });
        }

        let resolved_root = key.root.clone();
        let resolved_lang = key.lang.clone();
        tokio::spawn(run_actor(
            Arc::clone(self),
            key,
            gen,
            io,
            ctl_rx,
            data_rx,
            Arc::clone(&ingress_bytes),
            Arc::clone(&ingress_drained),
            open_docs,
            Arc::clone(&active_clients),
            last_active,
            owner_is_root,
            go_tags,
            launch.vue_tsdk.clone(),
        ));
        Ok(Attached {
            client,
            root: resolved_root,
            lang: resolved_lang,
            root_mismatch,
            rx,
            ctl,
            data,
            active_clients,
            ingress_bytes,
            ingress_drained,
            ingress_cap: self.write_cap,
        })
    }

    /// Pre-warm a pooled language server in the background without attaching a WebSocket
    /// client. Returns `Ok(true)` if the server is now live (already warm or freshly spawned).
    pub fn warm_launch(
        self: &Arc<Self>,
        mut key: PoolKey,
        launch: &SpawnLaunch,
        file_hint: Option<&str>,
    ) -> std::io::Result<bool> {
        if servers::is_lightweight_non_lsp_lang(&key.lang) {
            return Ok(false);
        }
        key.lang = servers::normalize_lsp_lang(&key.lang).to_string();
        if key.ssh.is_none() && !launch.root_resolved {
            key.root = servers::resolve_lsp_module_root(&key.lang, &key.root, file_hint, &[])?;
        }
        if key.ssh.is_none() {
            if let Some(fh) = file_hint {
                let _ = self.check_file_root_mismatch(&key.lang, fh, &key.root, &[]);
            }
        }
        let go_tags = if key.lang == "go" && key.ssh.is_none() {
            let resolved = if key.go_build_tags.is_empty() {
                self.go_build_tags(&key.root)
            } else {
                key.go_build_tags.clone()
            };
            key.go_build_tags = crate::go_build_tags::canonicalize_go_build_tags(&resolved);
            resolved
        } else {
            key.go_build_tags.clear();
            Vec::new()
        };

        let _inflight_guard = {
            if self.lock().contains_key(&key) {
                return Ok(true);
            }
            let mut set = self.inflight.0.lock().unwrap_or_else(|e| e.into_inner());
            if set.contains(&key) {
                return Ok(true);
            }
            set.insert(key.clone());
            InflightGuard {
                inflight: &self.inflight,
                key: key.clone(),
            }
        };

        // Re-check after acquiring inflight guard.
        if self.lock().contains_key(&key) {
            return Ok(true);
        }

        // Never evict an active server just to speculatively pre-warm another.
        {
            let entries = self.lock();
            if entries.len() >= MAX_GLOBAL_SERVERS
                && Self::pick_victim(&entries, Some(&key), None, None, true).is_none()
            {
                return Ok(false);
            }
        }

        let evicted_pre = {
            let mut entries = self.lock();
            Self::evict_count_excess(&mut entries, &key.owner, &key, 1)
        };
        Self::finish_evicted_entries(evicted_pre, EvictReason::ServerCap);

        let owner_is_root = self.owner_is_root(&key.owner);
        let io = (self.spawner)(&key, launch)?;
        let child_pid = io.child.as_ref().and_then(tokio::process::Child::id);
        let gen = self.next_gen.fetch_add(1, Ordering::Relaxed);
        let init_tick = self.activity_seq.fetch_add(1, Ordering::Relaxed);
        let open_docs = Arc::new(AtomicUsize::new(0));
        let active_clients = Arc::new(AtomicUsize::new(0));
        let last_active = Arc::new(AtomicU64::new(init_tick));
        let ingress_bytes = Arc::new(AtomicUsize::new(0));
        let ingress_drained = Arc::new(tokio::sync::Notify::new());
        let (ctl, ctl_rx) = mpsc::unbounded_channel();
        let (data, data_rx) = mpsc::channel(DATA_CAPACITY);

        let evicted_post = {
            let mut entries = self.lock();
            let ev = Self::evict_count_excess(&mut entries, &key.owner, &key, 1);
            entries.insert(
                key.clone(),
                Entry {
                    gen,
                    child_pid,
                    ctl,
                    data,
                    ingress_bytes: Arc::clone(&ingress_bytes),
                    ingress_drained: Arc::clone(&ingress_drained),
                    open_docs: Arc::clone(&open_docs),
                    active_clients: Arc::clone(&active_clients),
                    last_active: Arc::clone(&last_active),
                    go_build_tags: go_tags.clone(),
                },
            );
            ev
        };
        Self::finish_evicted_entries(evicted_post, EvictReason::ServerCap);
        drop(_inflight_guard);

        let pool_bg = Arc::clone(self);
        let protect_bg = key.clone();
        tokio::task::spawn_blocking(move || {
            pool_bg.enforce_rss_budget(Some(&protect_bg));
        });

        tokio::spawn(run_actor(
            Arc::clone(self),
            key,
            gen,
            io,
            ctl_rx,
            data_rx,
            ingress_bytes,
            ingress_drained,
            open_docs,
            active_clients,
            last_active,
            owner_is_root,
            go_tags,
            launch.vue_tsdk.clone(),
        ));
        Ok(true)
    }

    pub(super) fn remove_if(&self, key: &PoolKey, gen: u64) {
        let mut entries = self.lock();
        if entries.get(key).is_some_and(|e| e.gen == gen) {
            entries.remove(key);
        }
    }
}
