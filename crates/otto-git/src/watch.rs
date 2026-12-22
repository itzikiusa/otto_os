//! Live working-tree change detection for the repositories the Git page has
//! open.
//!
//! Without this, a file saved in an editor only reached the Changes list when
//! the next auto-fetch round re-read status (every 30 s for the active repo —
//! a network `git fetch` just to notice a local edit). Now the first `status`
//! or `fetch` request for a repo arms an OS file watcher (FSEvents on macOS,
//! inotify on Linux) on its working tree; a relevant change emits
//! [`Event::RepoStatusChanged`] within ~150–400 ms and the client re-reads the
//! (local, lock-free) status.
//!
//! Noise is filtered before anything is sent: `.git` internals other than the
//! index / HEAD / refs / config / stash reflog / operation markers and the
//! list of linked worktrees, `node_modules`, and
//! paths the repo's top-level `.gitignore` files (plus `info/exclude`) ignore —
//! a `cargo build` in `target/` must not turn into a status storm. A path the
//! filter can't classify counts as relevant: the cost of a false positive is
//! one cheap status read.
//!
//! Bounded: at most [`MAX_WATCHED`] repos (least recently used evicted), a
//! watcher idles out after [`IDLE_TTL`] without a status/fetch request, and a
//! repo emits at most one event per [`event_gap`] — [`MIN_GAP`], or twice the
//! repo's last status duration when that is longer, capped at [`MAX_GAP`]
//! (trailing edge, so the last change of a burst is never lost).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock, RwLock};
use std::time::{Duration, Instant};

use ignore::gitignore::{Gitignore, GitignoreBuilder};
use notify::{RecommendedWatcher, RecursiveMode, Watcher};
use otto_core::event::{Event, REPO_CHANGED_MAX_PATHS};
use otto_core::Id;
use tokio::sync::{broadcast, mpsc};

/// Trailing debounce after the first change of a burst.
const DEBOUNCE: Duration = Duration::from_millis(300);
/// Minimum spacing between two events for the same repo.
const MIN_GAP: Duration = Duration::from_millis(1000);
/// Ceiling of the adaptive spacing ([`event_gap`]).
const MAX_GAP: Duration = Duration::from_secs(5);

/// Spacing between two events for a repo whose last full `git status` took
/// `last_status`: twice that, at least [`MIN_GAP`], at most [`MAX_GAP`]. A
/// 100k-file tree whose status takes 900 ms would otherwise be re-walked
/// back-to-back for as long as a build keeps writing non-ignored paths.
pub(crate) fn event_gap(last_status: Option<Duration>) -> Duration {
    last_status
        .map(|d| (d * 2).clamp(MIN_GAP, MAX_GAP))
        .unwrap_or(MIN_GAP)
}
/// Drop a watcher nobody has asked about for this long.
const IDLE_TTL: Duration = Duration::from_secs(15 * 60);
/// Hard cap on simultaneously watched repositories.
const MAX_WATCHED: usize = 32;

/// `.git` entries whose change can alter `git status` output.
const GIT_DIR_RELEVANT: &[&str] = &[
    "index",
    "HEAD",
    "packed-refs",
    "MERGE_HEAD",
    "CHERRY_PICK_HEAD",
    "REVERT_HEAD",
    "REBASE_HEAD",
    "refs",
    "rebase-merge",
    "rebase-apply",
    // Lists, not file diffs: remotes/upstreams, bisect and sequencer state.
    "config",
    "BISECT_LOG",
    "sequencer",
];

/// Names skipped unconditionally before `.gitignore` matching. Build output
/// folders (`target`, `dist`, `build`, …) are left to the matcher: a repo
/// may track files under them.
const ALWAYS_IGNORED: &[&str] = &[".git", "node_modules", ".DS_Store"];

/// Directory/file names skipped when scanning for nested `.gitignore` files.
const FAST_IGNORED_DIRS: &[&str] = &[
    ".git",
    "node_modules",
    "target",
    ".DS_Store",
    "dist",
    "build",
    ".next",
    ".turbo",
    ".venv",
    "__pycache__",
    ".gradle",
    ".svelte-kit",
    ".parcel-cache",
];

/// What the notify callback thread needs; shared with the dispatcher task.
struct RepoState {
    repo_id: Id,
    workspace_id: Id,
    root: PathBuf,
    git_dir: PathBuf,
    /// A linked worktree's common git dir, where its branch refs live.
    common_dir: Option<PathBuf>,
    ignore: RwLock<IgnoreSet>,
    /// Coalesces `.gitignore` reload tasks off the notify callback thread.
    rebuilding_ignore: AtomicBool,
    events: Mutex<broadcast::Sender<Event>>,
    /// Set by the first change of a burst, cleared when its event is sent.
    pending: AtomicBool,
    /// True if the burst touched refs/HEAD or triggered a kernel rescan.
    refs_dirty: AtomicBool,
    /// True if the burst touched any relevant path other than `.git/index`
    /// (or the `.git` directory itself), or triggered a kernel rescan.
    non_index_touched: AtomicBool,
    /// The burst's changed paths ([`Touched`]), taken when its event is sent.
    touched: Mutex<Touched>,
    last_emit: Mutex<Option<Instant>>,
}

/// What one burst touched, as `RepoStatusChanged.paths` reports it.
#[derive(Debug, PartialEq)]
enum Touched {
    /// These repo-relative worktree paths (deduped, at most
    /// [`REPO_CHANGED_MAX_PATHS`]).
    Paths(Vec<String>),
    /// Unknown — overflow, a rescan, or index/HEAD/branch-ref state that
    /// changes every file's diff.
    Any,
}

impl Default for Touched {
    fn default() -> Self {
        Touched::Paths(Vec::new())
    }
}

impl Touched {
    fn add(&mut self, rel: String) {
        if let Touched::Paths(v) = self {
            if v.contains(&rel) {
                return;
            }
            if v.len() >= REPO_CHANGED_MAX_PATHS {
                *self = Touched::Any;
            } else {
                v.push(rel);
            }
        }
    }

    fn into_wire(self) -> Option<Vec<String>> {
        match self {
            Touched::Paths(v) => Some(v),
            Touched::Any => None,
        }
    }
}

fn is_index_only_path(git_dir: &Path, path: &Path) -> bool {
    match path.strip_prefix(git_dir) {
        Ok(rel) => rel.as_os_str().is_empty() || rel == Path::new("index"),
        Err(_) => false,
    }
}

/// Does `path`, below `dir` (a repo's own or common git dir), change what
/// `git worktree list` answers? `worktrees/<name>` coming or going, and its
/// `HEAD`, `locked` and `gitdir` — never its index or logs, which every
/// `git add` in that worktree rewrites.
fn is_worktree_list_path(dir: &Path, path: &Path) -> bool {
    let Ok(rel) = path.strip_prefix(dir) else {
        return false;
    };
    let mut c = rel.components().map(|c| c.as_os_str());
    if c.next().is_none_or(|f| f != "worktrees") {
        return false;
    }
    match (c.next(), c.next(), c.next()) {
        (Some(_), Some(file), None) => ["HEAD", "locked", "gitdir"].iter().any(|n| file == *n),
        (_, None, _) => true,
        _ => false,
    }
}

fn is_ref_metadata_path(git_dir: &Path, path: &Path) -> bool {
    if is_worktree_list_path(git_dir, path) {
        return true;
    }
    let Ok(rel) = path.strip_prefix(git_dir) else {
        return false;
    };
    let mut c = rel.components().map(|c| c.as_os_str());
    match c.next().and_then(|s| s.to_str()) {
        Some(
            "HEAD" | "packed-refs" | "FETCH_HEAD" | "ORIG_HEAD" | "MERGE_HEAD" | "REBASE_HEAD"
            | "CHERRY_PICK_HEAD" | "refs" | "config" | "BISECT_LOG" | "sequencer",
        ) => true,
        Some("logs") => c.next().and_then(|s| s.to_str()) == Some("refs") || c.next().is_some(),
        _ => false,
    }
}

/// Fold one relevant `path` into the burst's [`Touched`] set.
fn note_touched(root: &Path, git_dir: &Path, path: &Path, t: &mut Touched) {
    if let Ok(rel) = path.strip_prefix(git_dir) {
        // Remote-tracking refs and tags move status' ahead/behind, never a
        // file's diff; everything else in .git (index, HEAD, branch refs,
        // merge state) can change every file's staged/unstaged side.
        let mut c = rel.components().map(|c| c.as_os_str());
        let first = c.next();
        let diff_neutral = first.is_some_and(|f| {
            ["config", "logs", "BISECT_LOG", "sequencer", "worktrees"]
                .iter()
                .any(|n| f == *n)
        }) || (first.is_some_and(|f| f == "refs")
            && c.next().is_some_and(|s| s == "remotes" || s == "tags"));
        if !diff_neutral {
            *t = Touched::Any;
        }
        return;
    }
    match path.strip_prefix(root) {
        Ok(rel) if !rel.as_os_str().is_empty() => {
            let rel: Vec<_> = rel
                .components()
                .map(|c| c.as_os_str().to_string_lossy())
                .collect();
            t.add(rel.join("/"));
        }
        _ => *t = Touched::Any,
    }
}

struct Entry {
    /// Owns the OS stream; its callback holds the `RepoState`.
    _watcher: RecommendedWatcher,
    state: Arc<RepoState>,
    last_touch: Instant,
    /// The root folder's identity when armed: a folder deleted and re-created
    /// at the same path (re-clone, recreated worktree) needs a fresh watch.
    root_id: Option<(u64, u64)>,
}

/// (device, inode) of `path`, where the platform has them.
fn dir_identity(path: &Path) -> Option<(u64, u64)> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        std::fs::metadata(path).ok().map(|m| (m.dev(), m.ino()))
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        None
    }
}

/// Is `path` a branch ref or `packed-refs` in a linked worktree's common dir?
fn is_common_ref_path(common_dir: Option<&Path>, path: &Path) -> bool {
    common_dir
        .and_then(|c| path.strip_prefix(c).ok())
        .and_then(|rel| rel.components().next())
        .is_some_and(|f| f.as_os_str() == "refs" || f.as_os_str() == "packed-refs")
}

/// Registry of armed watchers. One per daemon (see [`global`]); tests build
/// their own with [`RepoWatchers::new`].
pub struct RepoWatchers {
    entries: Mutex<HashMap<Id, Entry>>,
    default_events: Mutex<broadcast::Sender<Event>>,
    tx: Mutex<mpsc::UnboundedSender<Arc<RepoState>>>,
}

static GLOBAL: OnceLock<RepoWatchers> = OnceLock::new();

/// The daemon-wide registry, created on first use (must be inside a tokio
/// runtime: it spawns the dispatcher task). If a previous test's runtime has
/// shut down, re-arms the dispatcher on the current runtime.
pub fn global(events: &broadcast::Sender<Event>) -> &'static RepoWatchers {
    let w = GLOBAL.get_or_init(|| RepoWatchers::new(events.clone()));
    *w.default_events.lock().unwrap_or_else(|e| e.into_inner()) = events.clone();
    let needs_respawn = w.tx.lock().unwrap_or_else(|e| e.into_inner()).is_closed();
    if needs_respawn && tokio::runtime::Handle::try_current().is_ok() {
        w.entries.lock().unwrap_or_else(|e| e.into_inner()).clear();
        *w.tx.lock().unwrap_or_else(|e| e.into_inner()) = spawn_dispatcher();
    }
    w
}

fn spawn_dispatcher() -> mpsc::UnboundedSender<Arc<RepoState>> {
    let (tx, mut rx) = mpsc::unbounded_channel::<Arc<RepoState>>();
    tokio::spawn(async move {
        while let Some(state) = rx.recv().await {
            tokio::spawn(async move {
                let wait = {
                    let last = state.last_emit.lock().unwrap_or_else(|e| e.into_inner());
                    let min_gap = event_gap(crate::status_cache::last_status(&state.repo_id));
                    let gap = last
                        .map(|t| min_gap.saturating_sub(t.elapsed()))
                        .unwrap_or_default();
                    gap.max(DEBOUNCE)
                };
                tokio::time::sleep(wait).await;
                // Clear BEFORE sending: a change landing after this point
                // schedules the next event instead of being swallowed.
                state.pending.store(false, Ordering::SeqCst);
                // Taken AFTER `pending` is cleared: a change racing in
                // between lands in this event (its own then reports an
                // empty set), never in a set nobody will send.
                let touched =
                    std::mem::take(&mut *state.touched.lock().unwrap_or_else(|e| e.into_inner()));
                *state.last_emit.lock().unwrap_or_else(|e| e.into_inner()) = Some(Instant::now());
                // Invalidate the shared status memo BEFORE anyone hears
                // of the change, so no reader is served the old tree.
                // Worktree/index-only bursts preserve ref-keyed commit history caches.
                let refs = state.refs_dirty.swap(false, Ordering::SeqCst);
                let non_index = state.non_index_touched.swap(false, Ordering::SeqCst);
                if !refs
                    && !non_index
                    && crate::status_cache::is_self_echo(&state.repo_id, &state.git_dir)
                {
                    return;
                }
                if refs {
                    crate::status_cache::bump(&state.repo_id);
                } else {
                    crate::status_cache::bump_worktree(&state.repo_id);
                }
                let events = state
                    .events
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .clone();
                let _ = events.send(Event::RepoStatusChanged {
                    workspace_id: state.workspace_id.clone(),
                    repo_id: state.repo_id.clone(),
                    paths: touched.into_wire(),
                    refs,
                });
            });
        }
    });
    tx
}

impl RepoWatchers {
    pub fn new(events: broadcast::Sender<Event>) -> Self {
        Self {
            entries: Mutex::new(HashMap::new()),
            default_events: Mutex::new(events),
            tx: Mutex::new(spawn_dispatcher()),
        }
    }

    /// Keep `repo_id` watched (arming a watcher on first call). Cheap when it
    /// is already armed. Never fails the caller: a watcher that can't be
    /// armed just means changes surface on the next poll instead.
    pub fn touch(&self, repo_id: &Id, workspace_id: &Id, root: &Path, git_dir: Option<&Path>) {
        let now = Instant::now();
        let events = self
            .default_events
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        {
            let mut entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
            entries.retain(|id, e| {
                let keep = now.saturating_duration_since(e.last_touch) < IDLE_TTL;
                if !keep {
                    crate::status_cache::set_watched(id, false);
                }
                keep
            });
            let replaced = entries
                .get(repo_id)
                .is_some_and(|e| e.root_id.is_some() && e.root_id != dir_identity(root));
            if replaced {
                entries.remove(repo_id);
                crate::status_cache::set_watched(repo_id, false);
            }
            if let Some(e) = entries.get_mut(repo_id) {
                e.last_touch = now;
                *e.state.events.lock().unwrap_or_else(|p| p.into_inner()) = events;
                return;
            }
        }
        let tx = self.tx.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let Some(entry) = self.arm(repo_id, workspace_id, root, git_dir, now, events, tx) else {
            return;
        };
        let mut entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(existing) = entries.get_mut(repo_id) {
            existing.last_touch = now;
            return;
        }
        if entries.len() >= MAX_WATCHED {
            if let Some(oldest) = entries
                .iter()
                .min_by_key(|(_, e)| e.last_touch)
                .map(|(k, _)| k.clone())
            {
                entries.remove(&oldest);
                crate::status_cache::set_watched(&oldest, false);
            }
        }
        entries.insert(repo_id.clone(), entry);
        crate::status_cache::set_watched(repo_id, true);
    }

    /// Stop watching (repo removed).
    pub fn forget(&self, repo_id: &Id) {
        self.entries
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(repo_id);
        crate::status_cache::set_watched(repo_id, false);
    }

    #[cfg(test)]
    pub(crate) fn watched(&self) -> usize {
        self.entries.lock().unwrap().len()
    }

    #[cfg(test)]
    fn armed_root_id(&self, repo_id: &Id) -> Option<(u64, u64)> {
        self.entries.lock().unwrap().get(repo_id)?.root_id
    }

    #[allow(clippy::too_many_arguments)]
    fn arm(
        &self,
        repo_id: &Id,
        workspace_id: &Id,
        root: &Path,
        git_dir: Option<&Path>,
        now: Instant,
        events: broadcast::Sender<Event>,
        tx: mpsc::UnboundedSender<Arc<RepoState>>,
    ) -> Option<Entry> {
        if otto_core::paths::is_broad_non_project_root(root) {
            return None;
        }
        // FSEvents reports real paths (/private/var/…, resolved symlinks).
        let root = std::fs::canonicalize(root).ok()?;
        if otto_core::paths::is_broad_non_project_root(&root) {
            return None;
        }
        let git_dir = git_dir
            .and_then(|g| std::fs::canonicalize(g).ok())
            .or_else(|| resolve_git_dir(&root))
            .unwrap_or_else(|| root.join(".git"));
        let common_dir = std::fs::read_to_string(git_dir.join("commondir"))
            .ok()
            .and_then(|c| std::fs::canonicalize(git_dir.join(c.trim())).ok())
            .filter(|c| *c != git_dir);
        let state = Arc::new(RepoState {
            repo_id: repo_id.clone(),
            workspace_id: workspace_id.clone(),
            ignore: RwLock::new(build_ignore(&root, &git_dir)),
            rebuilding_ignore: AtomicBool::new(false),
            events: Mutex::new(events),
            root: root.clone(),
            git_dir: git_dir.clone(),
            common_dir: common_dir.clone(),
            pending: AtomicBool::new(false),
            refs_dirty: AtomicBool::new(false),
            non_index_touched: AtomicBool::new(false),
            touched: Mutex::new(Touched::default()),
            last_emit: Mutex::new(None),
        });
        let cb_state = state.clone();
        let rt = tokio::runtime::Handle::try_current().ok();
        let mut watcher = notify::recommended_watcher(move |res: notify::Result<notify::Event>| {
            let Ok(ev) = res else { return };
            // Opens/reads never change status (inotify reports them; our own
            // `git status` reading the tree would otherwise loop, and arming a
            // recursive watch opens every directory). Writes also arrive as
            // Create/Modify/Remove, so nothing is lost.
            if matches!(ev.kind, notify::EventKind::Access(_)) {
                return;
            }
            let mut hit = false;
            let mut refs_hit = false;
            let mut non_index_hit = false;
            for p in &ev.paths {
                if p.file_name().is_some_and(|n| n == ".gitignore")
                    && !cb_state.rebuilding_ignore.swap(true, Ordering::SeqCst)
                {
                    let st = cb_state.clone();
                    let rebuild = move || {
                        let fresh = build_ignore(&st.root, &st.git_dir);
                        *st.ignore.write().unwrap_or_else(|e| e.into_inner()) = fresh;
                        st.rebuilding_ignore.store(false, Ordering::SeqCst);
                    };
                    if let Some(handle) = rt.as_ref() {
                        handle.spawn_blocking(rebuild);
                    } else {
                        std::thread::spawn(rebuild);
                    }
                }
                let ignore = cb_state.ignore.read().unwrap_or_else(|e| e.into_inner());
                let common = cb_state.common_dir.as_deref();
                // A linked worktree's own git dir is one of the common dir's
                // `worktrees/`: its HEAD is this repo's HEAD, not a list row.
                let common_hit = is_common_ref_path(common, p)
                    || (!p.starts_with(&cb_state.git_dir)
                        && common.is_some_and(|c| is_worktree_list_path(c, p)));
                if common_hit || relevant(&cb_state.root, &cb_state.git_dir, p, &ignore) {
                    hit = true;
                    if common_hit || is_ref_metadata_path(&cb_state.git_dir, p) {
                        refs_hit = true;
                    }
                    if common_hit || !is_index_only_path(&cb_state.git_dir, p) {
                        non_index_hit = true;
                    }
                    let git_dir = common
                        .filter(|_| common_hit)
                        .unwrap_or(cb_state.git_dir.as_path());
                    let mut t = cb_state.touched.lock().unwrap_or_else(|e| e.into_inner());
                    note_touched(&cb_state.root, git_dir, p, &mut t);
                }
            }
            // A rescan request (dropped kernel events) may hide anything.
            if ev.need_rescan() {
                refs_hit = true;
                non_index_hit = true;
                *cb_state.touched.lock().unwrap_or_else(|e| e.into_inner()) = Touched::Any;
            }
            if refs_hit {
                cb_state.refs_dirty.store(true, Ordering::SeqCst);
            }
            if non_index_hit {
                cb_state.non_index_touched.store(true, Ordering::SeqCst);
            }
            // Recorded BEFORE `pending` is set, so the dispatcher that wakes
            // for this burst always sees the path.
            if (hit || ev.need_rescan()) && !cb_state.pending.swap(true, Ordering::SeqCst) {
                let _ = tx.send(cb_state.clone());
            }
        })
        .ok()?;
        watcher.watch(&root, RecursiveMode::Recursive).ok()?;
        // A linked worktree's git dir lives outside the tree (under the main
        // repo's .git/worktrees/<name>): its index/HEAD need their own watch.
        if !git_dir.starts_with(&root) {
            let _ = watcher.watch(&git_dir, RecursiveMode::NonRecursive);
        }
        // Its branch refs live in the common dir: `refs/` and `packed-refs`.
        // So do its sibling worktrees.
        if let Some(common) = common_dir.filter(|c| !c.starts_with(&root)) {
            let _ = watcher.watch(&common.join("refs"), RecursiveMode::Recursive);
            let _ = watcher.watch(&common.join("worktrees"), RecursiveMode::Recursive);
            let _ = watcher.watch(&common, RecursiveMode::NonRecursive);
        }
        Some(Entry {
            _watcher: watcher,
            state,
            last_touch: now,
            root_id: dir_identity(&root),
        })
    }
}

fn resolve_git_dir(root: &Path) -> Option<PathBuf> {
    let dot_git = root.join(".git");
    if dot_git.is_dir() {
        return std::fs::canonicalize(&dot_git).ok().or(Some(dot_git));
    }
    if dot_git.is_file() {
        let text = std::fs::read_to_string(&dot_git).ok()?;
        let line = text.lines().next()?.trim();
        let raw = line.strip_prefix("gitdir:")?.trim();
        if raw.is_empty() {
            return None;
        }
        let candidate = if Path::new(raw).is_absolute() {
            PathBuf::from(raw)
        } else {
            root.join(raw)
        };
        return std::fs::canonicalize(&candidate).ok().or(Some(candidate));
    }
    None
}

/// The repo's ignore rules, each `.gitignore` scoped to its own directory.
///
/// One `GitignoreBuilder` rooted at the repo matches EVERY added glob
/// relative to the repo root, so a nested `vendor/x/.gitignore` listing
/// `Makefile` used to hide the root `Makefile` too: its save emitted no
/// `RepoStatusChanged`, and the Git page kept serving the 60 s watched
/// status memo. Git scopes a nested file to its directory, and so do we.
pub(crate) struct IgnoreSet {
    /// Global excludes, `info/exclude` and the top-level `.gitignore`.
    top: Gitignore,
    /// Nested `.gitignore` matchers, deepest directory first.
    nested: Vec<(PathBuf, Gitignore)>,
}

impl IgnoreSet {
    /// Git precedence: the deepest `.gitignore` that has an opinion wins.
    fn is_ignored(&self, path: &Path, is_dir: bool) -> bool {
        for (dir, gi) in &self.nested {
            if !path.starts_with(dir) || path == dir {
                continue;
            }
            let m = gi.matched_path_or_any_parents(path, is_dir);
            if m.is_ignore() {
                return true;
            }
            if m.is_whitelist() {
                return false;
            }
        }
        self.top
            .matched_path_or_any_parents(path, is_dir)
            .is_ignore()
    }
}

/// Global gitignore (`core.excludesFile` / `~/.config/git/ignore`),
/// `info/exclude`, top-level `.gitignore`, and nested `.gitignore` files up to
/// depth 4 (skipping `.git`, `node_modules`, and `target`).
#[allow(clippy::disallowed_methods)] // sync: runs in `touch` (spawn_blocking) and the notify thread
fn build_ignore(root: &Path, git_dir: &Path) -> IgnoreSet {
    const MAX_DEPTH: usize = 4;
    const MAX_DIRS: usize = 1024;
    let mut b = GitignoreBuilder::new(root);
    if let Some(global) = ignore::gitignore::gitconfig_excludes_path() {
        if global.is_file() {
            let _ = b.add(global);
        }
    }
    let _ = b.add(git_dir.join("info").join("exclude"));
    let _ = b.add(root.join(".gitignore"));
    let mut nested: Vec<(PathBuf, Gitignore)> = Vec::new();
    let mut stack: Vec<(PathBuf, usize)> = vec![(root.to_path_buf(), 0)];
    let mut visited = 0usize;
    while let Some((dir, depth)) = stack.pop() {
        if depth >= MAX_DEPTH || visited >= MAX_DIRS {
            continue;
        }
        let Ok(rd) = std::fs::read_dir(&dir) else {
            continue;
        };
        for e in rd.flatten().take(512) {
            let p = e.path();
            let Some(name) = p.file_name() else {
                continue;
            };
            if FAST_IGNORED_DIRS.iter().any(|d| name == *d) {
                continue;
            }
            let Ok(ft) = e.file_type() else {
                continue;
            };
            if !ft.is_dir() {
                continue;
            }
            visited += 1;
            let gi = p.join(".gitignore");
            if gi.is_file() {
                let mut nb = GitignoreBuilder::new(&p);
                let _ = nb.add(gi);
                if let Ok(m) = nb.build() {
                    nested.push((p.clone(), m));
                }
            }
            if depth + 1 < MAX_DEPTH && visited < MAX_DIRS {
                stack.push((p, depth + 1));
            }
        }
    }
    nested.sort_by_key(|(d, _)| std::cmp::Reverse(d.components().count()));
    IgnoreSet {
        top: b.build().unwrap_or_else(|_| Gitignore::empty()),
        nested,
    }
}

/// Could a change at `path` alter this repo's `git status`?
fn relevant(root: &Path, git_dir: &Path, path: &Path, ignore: &IgnoreSet) -> bool {
    if let Ok(rel) = path.strip_prefix(git_dir) {
        return match rel.components().next() {
            // The git dir itself: macOS FSEvents coalesces directory events
            // (including external worktree `gitdir/index` writes) onto the
            // directory path itself without setting `need_rescan()`.
            None => true,
            // `stash drop stash@{1}` rewrites only the stash reflog.
            Some(first) => {
                GIT_DIR_RELEVANT.iter().any(|n| first.as_os_str() == *n)
                    || rel == Path::new("logs/refs/stash")
                    || is_worktree_list_path(git_dir, path)
            }
        };
    }
    let Ok(rel) = path.strip_prefix(root) else {
        return false;
    };
    if rel
        .components()
        .any(|c| ALWAYS_IGNORED.iter().any(|d| c.as_os_str() == *d))
    {
        return false;
    }
    if rel.as_os_str().is_empty() {
        return true;
    }
    // The path's real kind: inotify also reports an event for an ignored
    // DIRECTORY itself (`target` when `target/out.o` is written), and a
    // directory-only rule (`target/`) matches it only as a directory. A path
    // that is gone stats as "not a dir" — at worst one extra status read.
    !ignore.is_ignored(path, path.is_dir())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn repo_with_ignore(ignore: &str) -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        std::fs::create_dir_all(root.join(".git/objects/ab")).unwrap();
        std::fs::create_dir_all(root.join(".git/refs/heads")).unwrap();
        std::fs::write(root.join(".gitignore"), ignore).unwrap();
        (dir, root)
    }

    #[test]
    fn filters_git_internals_ignored_paths_and_node_modules() {
        let (_d, root) = repo_with_ignore("target/\n*.log\n");
        std::fs::create_dir_all(root.join("ui")).unwrap();
        std::fs::create_dir_all(root.join("target/debug")).unwrap();
        std::fs::write(root.join("ui/.gitignore"), "dist\n").unwrap();
        let git_dir = root.join(".git");
        let ig = build_ignore(&root, &git_dir);
        let rel = |p: &str| relevant(&root, &git_dir, &root.join(p), &ig);

        assert!(rel("src/main.rs"));
        assert!(rel("README.md"));
        assert!(rel(".gitignore"));
        assert!(rel(".git/index"));
        assert!(rel(".git/HEAD"));
        assert!(rel(".git/refs/heads/main"));
        assert!(rel(".git/MERGE_HEAD"));

        assert!(!rel(".git/objects/ab/cdef"));
        assert!(!rel(".git/index.lock"));
        assert!(!rel(".git/FETCH_HEAD"));
        assert!(!rel(".git/logs/HEAD"));
        // Terminal changes to remotes/upstreams, an older stash, bisect.
        assert!(rel(".git/config"));
        assert!(rel(".git/logs/refs/stash"));
        assert!(rel(".git/BISECT_LOG"));
        assert!(rel(".git/sequencer/todo"));
        assert!(!rel(".git/logs/refs/heads/main"));
        // A linked worktree added, removed, locked, moved or switched.
        assert!(rel(".git/worktrees"));
        assert!(rel(".git/worktrees/wt"));
        assert!(rel(".git/worktrees/wt/HEAD"));
        assert!(rel(".git/worktrees/wt/locked"));
        assert!(rel(".git/worktrees/wt/gitdir"));
        // Its own index and logs are that worktree's business.
        assert!(!rel(".git/worktrees/wt/index"));
        assert!(!rel(".git/worktrees/wt/logs/HEAD"));
        assert!(!rel("target/debug/app"));
        // The ignored directory itself (inotify reports it on child writes).
        assert!(!rel("target"));
        assert!(!rel("target/debug"));
        assert!(!rel("build.log"));
        assert!(!rel("ui/dist/index.html"));
        assert!(!rel("ui/node_modules/x/index.js"));
        assert!(!rel(".DS_Store"));
        assert!(!rel("src/.DS_Store"));
        assert!(!relevant(
            &root,
            &git_dir,
            Path::new("/elsewhere/file"),
            &ig
        ));

        // Nested `.gitignore` up to depth 4 and built-in `target/` ignore.
        let (_d2, root2) = repo_with_ignore("");
        std::fs::create_dir_all(root2.join("a/b/c/d/gen")).unwrap();
        std::fs::write(root2.join("a/b/c/d/.gitignore"), "gen/\n").unwrap();
        let git_dir2 = root2.join(".git");
        let ig2 = build_ignore(&root2, &git_dir2);
        assert!(!relevant(
            &root2,
            &git_dir2,
            &root2.join("a/b/c/d/gen/out.ts"),
            &ig2
        ));
        // Build-output folder names are not skipped by name: a repo may
        // track files there; only its .gitignore decides.
        assert!(relevant(
            &root2,
            &git_dir2,
            &root2.join("build/config.json"),
            &ig2
        ));
        assert!(relevant(
            &root2,
            &git_dir2,
            &root2.join("dist/app.js"),
            &ig2
        ));
    }

    #[test]
    fn a_nested_gitignore_only_applies_below_its_own_directory() {
        // A vendored CMake project ignoring its generated `Makefile` must not
        // hide the repo's own root `Makefile` (or `src/Makefile`).
        let (_d, root) = repo_with_ignore("");
        std::fs::create_dir_all(root.join("vendor/lib/sub")).unwrap();
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::write(root.join("vendor/lib/.gitignore"), "Makefile\n/gen\n").unwrap();
        std::fs::write(root.join("vendor/lib/sub/.gitignore"), "!Makefile\n").unwrap();
        let git_dir = root.join(".git");
        let ig = build_ignore(&root, &git_dir);
        let rel = |p: &str| relevant(&root, &git_dir, &root.join(p), &ig);

        assert!(rel("Makefile"));
        assert!(rel("src/Makefile"));
        assert!(rel("gen"));
        assert!(!rel("vendor/lib/Makefile"));
        assert!(!rel("vendor/lib/gen"));
        // A deeper `.gitignore` re-includes it, as git does.
        assert!(rel("vendor/lib/sub/Makefile"));
    }

    #[test]
    fn event_gap_adapts_to_status_cost() {
        assert_eq!(event_gap(None), MIN_GAP);
        assert_eq!(event_gap(Some(Duration::from_millis(50))), MIN_GAP);
        assert_eq!(
            event_gap(Some(Duration::from_millis(900))),
            Duration::from_millis(1800)
        );
        assert_eq!(event_gap(Some(Duration::from_secs(9))), MAX_GAP);
    }

    #[test]
    fn touched_paths_are_relative_deduped_and_capped() {
        let root = Path::new("/r");
        let git_dir = Path::new("/r/.git");
        let mut t = Touched::default();
        note_touched(root, git_dir, Path::new("/r/src/a.rs"), &mut t);
        note_touched(root, git_dir, Path::new("/r/src/a.rs"), &mut t);
        note_touched(root, git_dir, Path::new("/r/b.txt"), &mut t);
        // Remote-tracking refs move ahead/behind, not a file's diff.
        note_touched(
            root,
            git_dir,
            Path::new("/r/.git/refs/remotes/origin/main"),
            &mut t,
        );
        // `git remote add` / `stash drop` change lists, not a file's diff.
        note_touched(root, git_dir, Path::new("/r/.git/config"), &mut t);
        note_touched(root, git_dir, Path::new("/r/.git/logs/refs/stash"), &mut t);
        assert_eq!(t, Touched::Paths(vec!["src/a.rs".into(), "b.txt".into()]));
        // The index (a `git add`) can change every file's diff.
        note_touched(root, git_dir, Path::new("/r/.git/index"), &mut t);
        assert_eq!(t.into_wire(), None);

        let mut t = Touched::default();
        for i in 0..=REPO_CHANGED_MAX_PATHS {
            note_touched(root, git_dir, &root.join(format!("f{i}")), &mut t);
        }
        assert_eq!(t, Touched::Any, "past the cap the set is unknown");
        assert_eq!(Touched::default().into_wire(), Some(vec![]));
    }

    /// The next event's (repo id, refs flag).
    async fn next_change_refs(
        rx: &mut broadcast::Receiver<Event>,
        within: Duration,
    ) -> Option<(Id, bool)> {
        let deadline = tokio::time::Instant::now() + within;
        loop {
            match tokio::time::timeout_at(deadline, rx.recv()).await {
                Ok(Ok(Event::RepoStatusChanged { repo_id, refs, .. })) => {
                    return Some((repo_id, refs))
                }
                Ok(Ok(_)) => continue,
                _ => return None,
            }
        }
    }

    async fn drain(rx: &mut broadcast::Receiver<Event>) {
        while next_change(rx, Duration::from_millis(400)).await.is_some() {}
    }

    fn git(dir: &Path, args: &[&str]) {
        let out = std::process::Command::new("git")
            .current_dir(dir)
            .env("GIT_TERMINAL_PROMPT", "0")
            .args(["-c", "user.email=o@t.l", "-c", "user.name=O"])
            .args(["-c", "commit.gpgsign=false"])
            .args(args)
            .output()
            .expect("spawn git");
        assert!(out.status.success(), "git {args:?}: {out:?}");
    }

    /// A real repo with one commit, in a canonical temp path.
    fn real_repo(files: &[&str]) -> (tempfile::TempDir, PathBuf) {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap().join("repo");
        std::fs::create_dir(&root).unwrap();
        git(&root, &["init", "-q", "-b", "main"]);
        for f in files {
            let p = root.join(f);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, "1").unwrap();
        }
        git(&root, &["add", "-A"]);
        git(&root, &["commit", "-qm", "init", "--allow-empty"]);
        (tmp, root)
    }

    #[tokio::test]
    async fn a_tracked_file_under_build_emits_an_event() {
        let (_t, root) = real_repo(&["build/config.json"]);
        let (tx, mut rx) = broadcast::channel(64);
        let w = RepoWatchers::new(tx);
        w.touch(&"r1".to_string(), &"w1".to_string(), &root, None);
        tokio::time::sleep(Duration::from_millis(300)).await;
        drain(&mut rx).await;
        std::fs::write(root.join("build/config.json"), "2").unwrap();
        let got = next_change(&mut rx, Duration::from_millis(1500)).await;
        assert_eq!(got.as_deref(), Some("r1"));
    }

    #[tokio::test]
    async fn terminal_remote_upstream_and_stash_changes_emit_refs_events() {
        let (_t, root) = real_repo(&["a.txt"]);
        for i in 0..2 {
            std::fs::write(root.join("a.txt"), format!("s{i}")).unwrap();
            git(&root, &["stash", "push", "-q"]);
        }
        let (tx, mut rx) = broadcast::channel(64);
        let w = RepoWatchers::new(tx);
        w.touch(&"r1".to_string(), &"w1".to_string(), &root, None);
        tokio::time::sleep(Duration::from_millis(300)).await;
        drain(&mut rx).await;
        let steps: [&[&str]; 3] = [
            &["remote", "add", "x", "https://example.invalid/x.git"],
            &["stash", "drop", "-q", "stash@{1}"],
            &["config", "branch.main.remote", "x"],
        ];
        for args in steps {
            git(&root, args);
            let got = next_change_refs(&mut rx, Duration::from_secs(2)).await;
            assert_eq!(got, Some(("r1".to_string(), true)), "after git {args:?}");
            drain(&mut rx).await;
        }
    }

    #[tokio::test]
    async fn a_linked_worktree_hears_ref_moves_in_the_common_dir() {
        let (t, main) = real_repo(&["a.txt"]);
        let wt = t.path().canonicalize().unwrap().join("wt");
        git(
            &main,
            &["worktree", "add", "-q", "-b", "b", wt.to_str().unwrap()],
        );
        let (tx, mut rx) = broadcast::channel(64);
        let w = RepoWatchers::new(tx);
        w.touch(&"wt".to_string(), &"w1".to_string(), &wt, None);
        tokio::time::sleep(Duration::from_millis(300)).await;
        drain(&mut rx).await;
        // A commit in the main checkout moves `main`, which B's graph shows.
        git(&main, &["commit", "-q", "--allow-empty", "-m", "moved"]);
        let got = next_change_refs(&mut rx, Duration::from_secs(2)).await;
        assert_eq!(got, Some(("wt".to_string(), true)));
    }

    #[tokio::test]
    async fn worktree_list_changes_emit_a_refs_event_and_worktree_edits_do_not() {
        let (t, root) = real_repo(&["a.txt"]);
        git(&root, &["branch", "b"]);
        let base = t.path().canonicalize().unwrap();
        let wt = base.join("wt");
        let wt_s = wt.to_str().unwrap();
        let other = base.join("other");
        git(
            &root,
            &["worktree", "add", "-q", "-b", "o", other.to_str().unwrap()],
        );
        let (tx, mut rx) = broadcast::channel(64);
        let w = RepoWatchers::new(tx);
        w.touch(&"main".to_string(), &"w1".to_string(), &root, None);
        tokio::time::sleep(Duration::from_millis(300)).await;
        drain(&mut rx).await;
        let steps: [&[&str]; 3] = [
            &["worktree", "add", "-q", wt_s, "b"],
            &["worktree", "lock", wt_s],
            &["worktree", "remove", "-f", "-f", wt_s],
        ];
        for args in steps {
            git(&root, args);
            let got = next_change_refs(&mut rx, Duration::from_secs(2)).await;
            assert_eq!(got, Some(("main".to_string(), true)), "after git {args:?}");
            drain(&mut rx).await;
        }
        // An agent staging files in its own worktree changes no list here.
        std::fs::write(other.join("a.txt"), "2").unwrap();
        git(&other, &["add", "a.txt"]);
        assert_eq!(
            next_change_refs(&mut rx, Duration::from_millis(1500)).await,
            None
        );
        // Switching its branch does: the list names each worktree's branch.
        git(&other, &["checkout", "-q", "--detach"]);
        let got = next_change_refs(&mut rx, Duration::from_secs(2)).await;
        assert_eq!(got, Some(("main".to_string(), true)));
    }

    #[tokio::test]
    async fn a_linked_worktree_hears_its_siblings_come_and_go() {
        let (t, main) = real_repo(&["a.txt"]);
        git(&main, &["branch", "c"]);
        let base = t.path().canonicalize().unwrap();
        let (wt, sib) = (base.join("wt"), base.join("sib"));
        git(
            &main,
            &["worktree", "add", "-q", "-b", "b", wt.to_str().unwrap()],
        );
        let (tx, mut rx) = broadcast::channel(64);
        let w = RepoWatchers::new(tx);
        w.touch(&"wt".to_string(), &"w1".to_string(), &wt, None);
        tokio::time::sleep(Duration::from_millis(300)).await;
        drain(&mut rx).await;
        for args in [
            vec!["worktree", "add", "-q", sib.to_str().unwrap(), "c"],
            vec!["worktree", "remove", sib.to_str().unwrap()],
        ] {
            git(&main, &args);
            let got = next_change_refs(&mut rx, Duration::from_secs(2)).await;
            assert_eq!(got, Some(("wt".to_string(), true)), "after git {args:?}");
            drain(&mut rx).await;
        }
    }

    #[tokio::test]
    async fn a_replaced_repo_folder_is_watched_again() {
        let (t, root) = real_repo(&["a.txt"]);
        let (tx, mut rx) = broadcast::channel(64);
        let w = RepoWatchers::new(tx);
        w.touch(&"r1".to_string(), &"w1".to_string(), &root, None);
        tokio::time::sleep(Duration::from_millis(300)).await;
        // Re-clone: the folder is moved aside and a new one takes its path.
        std::fs::rename(&root, t.path().join("old")).unwrap();
        git(&t.path().canonicalize().unwrap(), &["init", "-q", "repo"]);
        tokio::time::sleep(Duration::from_millis(300)).await;
        // The next status request re-arms on the new folder (inotify keeps
        // following the moved one; FSEvents follows the path either way).
        w.touch(&"r1".to_string(), &"w1".to_string(), &root, None);
        assert_eq!(w.armed_root_id(&"r1".to_string()), dir_identity(&root));
        tokio::time::sleep(Duration::from_millis(300)).await;
        drain(&mut rx).await;
        std::fs::write(root.join("new.txt"), "x").unwrap();
        let got = next_change(&mut rx, Duration::from_secs(2)).await;
        assert_eq!(got.as_deref(), Some("r1"));
    }

    async fn next_change(rx: &mut broadcast::Receiver<Event>, within: Duration) -> Option<Id> {
        next_change_paths(rx, within).await.map(|(id, _)| id)
    }

    async fn next_change_paths(
        rx: &mut broadcast::Receiver<Event>,
        within: Duration,
    ) -> Option<(Id, Option<Vec<String>>)> {
        let deadline = tokio::time::Instant::now() + within;
        loop {
            match tokio::time::timeout_at(deadline, rx.recv()).await {
                Ok(Ok(Event::RepoStatusChanged { repo_id, paths, .. })) => {
                    return Some((repo_id, paths))
                }
                Ok(Ok(_)) => continue,
                _ => return None,
            }
        }
    }

    #[tokio::test]
    async fn an_edit_emits_one_event_and_ignored_churn_emits_none() {
        let (_d, root) = repo_with_ignore("target/\n");
        std::fs::create_dir_all(root.join("target")).unwrap();
        let (tx, mut rx) = broadcast::channel(64);
        let w = RepoWatchers::new(tx);
        w.touch(&"r1".to_string(), &"w1".to_string(), &root, None);
        assert_eq!(w.watched(), 1);
        // Let the OS stream start, then drop anything arming produced (a
        // backend may report the initial walk) before producing changes.
        tokio::time::sleep(Duration::from_millis(200)).await;
        while next_change(&mut rx, Duration::from_millis(250))
            .await
            .is_some()
        {}

        std::fs::write(root.join("target/out.o"), b"x").unwrap();
        assert_eq!(next_change(&mut rx, Duration::from_millis(500)).await, None);

        // A burst of edits coalesces into (at most a couple of) events, the
        // first arriving quickly.
        let t0 = Instant::now();
        for i in 0..20 {
            std::fs::write(root.join("lib.rs"), format!("fn f() {{ {i} }}")).unwrap();
        }
        assert_eq!(
            next_change(&mut rx, Duration::from_secs(5))
                .await
                .as_deref(),
            Some("r1")
        );
        assert!(t0.elapsed() < Duration::from_secs(3), "{:?}", t0.elapsed());
        let mut extra = 0;
        while next_change(&mut rx, Duration::from_millis(300))
            .await
            .is_some()
        {
            extra += 1;
        }
        assert!(extra <= 2, "burst produced {extra} extra events");

        // A single edit names its file, so an open diff of ANOTHER file can
        // skip its re-read.
        std::fs::write(root.join("only.rs"), b"x").unwrap();
        let (_, paths) = next_change_paths(&mut rx, Duration::from_secs(5))
            .await
            .expect("an event for the edit");
        let paths = paths.expect("a worktree-only burst lists its paths");
        assert!(paths.iter().any(|p| p == "only.rs"), "{paths:?}");
        while next_change(&mut rx, Duration::from_millis(250))
            .await
            .is_some()
        {}

        // Touching again keeps one watcher; forget drops it.
        w.touch(&"r1".to_string(), &"w1".to_string(), &root, None);
        assert_eq!(w.watched(), 1);
        w.forget(&"r1".to_string());
        assert_eq!(w.watched(), 0);
    }

    #[tokio::test]
    async fn multi_repo_and_worktree_gitdir_stay_armed_concurrently() {
        let (_d1, root1) = repo_with_ignore("");
        let (_d2, root2) = repo_with_ignore("");
        let (_d3, root3) = repo_with_ignore("");
        let wt_tmp = tempfile::tempdir().unwrap();
        let wt_base = wt_tmp.path().canonicalize().unwrap();
        let wt_root = wt_base.join("worktree");
        let ext_git = wt_base.join("common.git/worktrees/wt1");
        std::fs::create_dir_all(&wt_root).unwrap();
        std::fs::create_dir_all(ext_git.join("refs/heads")).unwrap();
        std::fs::write(
            wt_root.join(".git"),
            format!("gitdir: {}\n", ext_git.display()),
        )
        .unwrap();

        let (tx, mut rx) = broadcast::channel(128);
        let w = RepoWatchers::new(tx);
        w.touch(&"r1".to_string(), &"w1".to_string(), &root1, None);
        w.touch(&"r2".to_string(), &"w1".to_string(), &root2, None);
        w.touch(&"r3".to_string(), &"w1".to_string(), &root3, None);
        w.touch(&"r4".to_string(), &"w1".to_string(), &wt_root, None);
        assert_eq!(w.watched(), 4, "all 4 multi-root repos remain armed");

        tokio::time::sleep(Duration::from_millis(500)).await;
        while next_change(&mut rx, Duration::from_millis(400))
            .await
            .is_some()
        {}

        std::fs::write(root1.join("a.rs"), b"1").unwrap();
        std::fs::write(root3.join("c.rs"), b"3").unwrap();
        std::fs::write(ext_git.join("index"), b"idx").unwrap();

        let mut seen = std::collections::HashSet::new();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(6);
        while seen.len() < 3 && tokio::time::Instant::now() < deadline {
            if let Some(id) = next_change(&mut rx, Duration::from_secs(2)).await {
                seen.insert(id);
            }
        }
        assert!(seen.contains("r1"), "seen={seen:?}");
        assert!(seen.contains("r3"), "seen={seen:?}");
        assert!(
            seen.contains("r4"),
            "worktree external gitdir index must fire: {seen:?}"
        );
    }
}
