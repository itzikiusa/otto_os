//! Finding Git work trees on this Mac for the repository picker: a bounded
//! walk (depth, time, folders, results) that never follows a symlink and
//! never opens a folder that holds secrets, one macOS asks the person about
//! or another volume. It lists folder names and looks for `.git`; it reads
//! no file except a linked worktree's `.git` pointer.
//!
//! The walk runs in a thread of its own and nothing waits for it with a lock
//! held: a picker gets the last answer, or what is found so far, and says
//! that a search still runs.

use std::collections::{BTreeSet, HashSet, VecDeque};
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use otto_core::secret_paths::{metadata_id, protected_set};

/// Levels below a searched folder.
const DEPTH: usize = 3;
const MAX_REPOS: usize = 2_000;
const MAX_DIRS: usize = 60_000;
/// How long one walk may take; it looks at the clock between folders.
const BUDGET: Duration = Duration::from_secs(8);
/// A walk older than this hangs in the system (a dead mount): nobody waits
/// for it any more.
const OVERDUE: Duration = Duration::from_secs(10);
/// How long a finished walk answers for before the next one starts.
const FRESH: Duration = Duration::from_secs(60);
/// What the first picker waits before it gets what is found so far.
const FIRST_WAIT: Duration = Duration::from_millis(1_200);
/// Walks at once, those that hang included.
const MAX_WALKS: usize = 4;
/// Searches kept.
const MAX_KEPT: usize = 16;

/// Folders of `$HOME` macOS asks the person about before an app may look
/// into them. Only the settings can name one.
const HOME_ASKS: &[&str] = &[
    "Applications",
    "Desktop",
    "Documents",
    "Downloads",
    "Movies",
    "Music",
    "Pictures",
    "Public",
];

/// Where to look.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Search {
    /// Searched because Otto knows them; one in a guarded place is not.
    pub roots: Vec<PathBuf>,
    /// Named by a person in the settings: searched wherever they are.
    pub named: Vec<PathBuf>,
    /// Canonical; what the guarded folders are told by.
    pub home: Option<PathBuf>,
    /// Never entered: Otto's own checkouts.
    pub skip: Vec<PathBuf>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Found {
    /// Canonical paths of the work trees, nearest to a root first.
    pub repos: Vec<PathBuf>,
    /// The folders searched, canonical.
    pub roots: Vec<PathBuf>,
    /// Folders left out because macOS guards them.
    pub guarded: Vec<PathBuf>,
    /// A cap, the time budget or a failure cut the search short.
    pub truncated: bool,
}

/// Never searched: hidden, or full of other people's code.
fn skipped(name: &str) -> bool {
    name.starts_with('.')
        || matches!(
            name,
            "node_modules"
                | "bower_components"
                | "target"
                | "vendor"
                | "Library"
                | "Pods"
                | "DerivedData"
                | "__pycache__"
                | "venv"
                | "site-packages"
        )
        || [".app", ".photoslibrary", ".framework"]
            .iter()
            .any(|end| name.ends_with(end))
}

fn home_asks(name: &str) -> bool {
    HOME_ASKS.contains(&name) || name.starts_with("iCloud")
}

/// Where other volumes (network, removable, disk images) are mounted. The
/// system's own list, which touches none of them.
#[cfg(target_os = "macos")]
fn volumes() -> Vec<PathBuf> {
    use std::os::unix::ffi::OsStrExt;
    // SAFETY: with a null buffer `getfsstat` only counts; then it fills at
    // most the bytes it is given and returns how many entries it wrote. An
    // all-zero `statfs` is valid, and `f_mntonname` is NUL-terminated.
    let mounted = unsafe {
        let count = libc::getfsstat(std::ptr::null_mut(), 0, libc::MNT_NOWAIT);
        let Ok(count) = usize::try_from(count) else {
            return Vec::new();
        };
        let mut all: Vec<libc::statfs> = vec![std::mem::zeroed(); count + 8];
        let bytes = i32::try_from(std::mem::size_of_val(&all[..])).unwrap_or(i32::MAX);
        let written = libc::getfsstat(all.as_mut_ptr(), bytes, libc::MNT_NOWAIT);
        all.truncate(usize::try_from(written).unwrap_or(0));
        (all.iter())
            .map(|m| {
                let name = std::ffi::CStr::from_ptr(m.f_mntonname.as_ptr());
                PathBuf::from(std::ffi::OsStr::from_bytes(name.to_bytes()))
            })
            .collect::<Vec<_>>()
    };
    (mounted.into_iter())
        .filter(|at| at != Path::new("/") && !at.starts_with("/System") && at != Path::new("/dev"))
        .collect()
}

#[cfg(not(target_os = "macos"))]
fn volumes() -> Vec<PathBuf> {
    Vec::new()
}

/// On another volume than the system's; asks the system's list, not the path.
pub fn on_other_volume(path: &Path) -> bool {
    path.starts_with("/Volumes") || volumes().iter().any(|v| path.starts_with(v))
}

/// Why `path` is not searched unless a person named it, by its spelling
/// alone: it lies on another volume, below a guarded folder of `$HOME`, or
/// in a hidden or skipped one.
fn guarded(path: &Path, home: Option<&Path>, volumes: &[PathBuf]) -> bool {
    if path.starts_with("/Volumes") || volumes.iter().any(|v| path.starts_with(v)) {
        return true;
    }
    let Some(below) = home.and_then(|h| path.strip_prefix(h).ok()) else {
        return false;
    };
    let mut names = below.components().filter_map(|c| match c {
        Component::Normal(name) => Some(name.to_string_lossy()),
        _ => None,
    });
    let first = names.next();
    first.is_some_and(|n| home_asks(&n) || skipped(&n)) || names.any(|n| skipped(&n))
}

/// The main work tree of a linked worktree whose `.git` file is `pointer`.
fn main_of(pointer: &Path) -> Option<PathBuf> {
    use std::io::Read;
    let mut text = String::new();
    let file = std::fs::File::open(pointer).ok()?;
    file.take(4_096).read_to_string(&mut text).ok()?;
    let git_dir = PathBuf::from(text.strip_prefix("gitdir:")?.trim());
    // `<main>/.git/worktrees/<name>`
    let worktrees = git_dir.parent()?;
    let git = worktrees.parent()?;
    (worktrees.file_name()? == "worktrees" && git.file_name()? == ".git")
        .then(|| git.parent().map(Path::to_path_buf))?
}

/// The folders of `search` to start from: canonical, there, no secrets.
#[allow(clippy::disallowed_methods)] // runs in the walk's own thread
fn starts(search: &Search, volumes: &[PathBuf]) -> Vec<PathBuf> {
    let home = search.home.as_deref();
    let mut out: Vec<PathBuf> = Vec::new();
    let known = (search.roots.iter()).filter(|r| !guarded(r, home, volumes));
    for (root, named) in (search.named.iter().map(|r| (r, true))).chain(known.map(|r| (r, false))) {
        let Ok(root) = root.canonicalize() else {
            continue;
        };
        // `/tmp`, `/Users`, … are not somewhere people keep projects; the
        // home folder is.
        let broad = home != Some(&root) && otto_core::paths::is_broad_non_project_root(&root);
        // A symlink may have led into a guarded folder.
        if broad || (!named && guarded(&root, home, volumes)) || !root.is_dir() {
            continue;
        }
        if !out.contains(&root) {
            out.push(root);
        }
    }
    out
}

/// Walk breadth first, so near repositories come before a deep tree uses up
/// the budget; `progress` sees what is found so far now and then. A folder
/// that is a work tree is not searched further. Blocking.
#[allow(clippy::disallowed_methods)] // runs in the walk's own thread
pub fn walk(search: &Search, budget: Duration, progress: &mut dyn FnMut(&Found)) -> Found {
    let started = Instant::now();
    let mut told = started;
    let volumes = volumes();
    let secrets = protected_set();
    let home = search.home.as_deref();
    let mut found = Found {
        roots: starts(search, &volumes),
        ..Found::default()
    };
    let named: HashSet<PathBuf> = (search.named.iter())
        .filter_map(|r| r.canonicalize().ok())
        .collect();
    let mut queue: VecDeque<(PathBuf, usize)> = VecDeque::new();
    let mut seen = HashSet::new();
    let mut guarded = BTreeSet::new();
    let (mut trees, mut linked) = (HashSet::new(), Vec::new());
    found.roots.retain(|root| {
        let Ok(meta) = std::fs::metadata(root) else {
            return false;
        };
        let fine =
            !secrets.in_protected_dir(root) && !search.skip.iter().any(|s| root.starts_with(s));
        if fine && seen.insert(id_or(root, metadata_id(&meta))) {
            queue.push_back((root.clone(), 0));
        }
        fine
    });
    let mut dirs = 0;
    while let Some((dir, depth)) = queue.pop_front() {
        dirs += 1;
        if dirs > MAX_DIRS || found.repos.len() >= MAX_REPOS || started.elapsed() > budget {
            found.truncated = true;
            break;
        }
        if told.elapsed() > Duration::from_millis(200) {
            told = Instant::now();
            progress(&found);
        }
        match std::fs::symlink_metadata(dir.join(".git")) {
            Ok(git) if git.is_dir() => {
                trees.insert(dir.clone());
                // `$HOME` as a dotfiles repository is no project, and what is
                // in it still counts.
                if home != Some(&dir) {
                    found.repos.push(dir);
                    continue;
                }
            }
            Ok(git) if git.is_file() => {
                match main_of(&dir.join(".git")) {
                    Some(main) => linked.push((dir, main)),
                    None => found.repos.push(dir),
                }
                continue;
            }
            _ => {}
        }
        if depth >= DEPTH {
            continue;
        }
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        let at_home = home == Some(&dir);
        for entry in entries.flatten() {
            // `file_type` does not follow a symlink: a link is not a folder.
            if !entry.file_type().is_ok_and(|t| t.is_dir()) {
                continue;
            }
            let name = entry.file_name();
            let name = name.to_string_lossy();
            let path = entry.path();
            if skipped(&name) || search.skip.contains(&path) {
                continue;
            }
            // Nothing below asks a guarded folder or another volume anything.
            let asks = (at_home && home_asks(&name)) || volumes.contains(&path);
            if asks && !named.contains(&path) {
                if name != "Applications" {
                    guarded.insert(path);
                }
                continue;
            }
            let id = entry.metadata().ok().as_ref().and_then(metadata_id);
            if secrets.is_protected_dir(&path, id) || !seen.insert(id_or(&path, id)) {
                continue;
            }
            queue.push_back((path, depth + 1));
        }
    }
    // A linked worktree of a repository in the list is that repository.
    for (dir, main) in linked {
        let main = main.canonicalize().unwrap_or(main);
        if !trees.contains(&main) {
            found.repos.push(dir);
        }
    }
    found.repos.truncate(MAX_REPOS);
    found.guarded = guarded.into_iter().collect();
    found
}

/// A folder's identity; its path when the system gives none.
fn id_or(
    path: &Path,
    id: Option<otto_core::secret_paths::FileId>,
) -> (Option<otto_core::secret_paths::FileId>, Option<PathBuf>) {
    match id {
        Some(id) => (Some(id), None),
        None => (None, Some(path.to_path_buf())),
    }
}

/// One search and its last answer.
struct Kept {
    search: Search,
    found: Arc<Found>,
    /// When the last walk ended; `None` while the first one runs.
    ended: Option<Instant>,
    /// When the running walk started.
    running: Option<Instant>,
}

/// The searches and their answers. The lock is held for a lookup, never for
/// a walk.
#[derive(Clone, Default)]
pub struct Scanner {
    kept: Arc<Mutex<Vec<Kept>>>,
    ended: Arc<tokio::sync::Notify>,
}

/// What a picker gets.
pub struct Answer {
    pub found: Arc<Found>,
    /// A walk that may still add to it runs.
    pub scanning: bool,
}

/// Settles a walk however it ends, a panic included.
struct Walk {
    scanner: Scanner,
    search: Search,
    found: Option<Found>,
}

impl Drop for Walk {
    fn drop(&mut self) {
        let mut found = self.found.take();
        self.scanner.with(&self.search, |kept| {
            let last = &kept.found;
            let mut found = found.take().unwrap_or_else(|| Found {
                truncated: true,
                ..Found::clone(last)
            });
            if found.truncated {
                // What an earlier, longer search saw is still there.
                let new: HashSet<&PathBuf> = found.repos.iter().collect();
                let old: Vec<PathBuf> = (last.repos.iter())
                    .filter(|r| !new.contains(r))
                    .cloned()
                    .collect();
                found.repos.extend(old);
                found.repos.truncate(MAX_REPOS);
            }
            kept.found = Arc::new(found);
            kept.ended = Some(Instant::now());
            kept.running = None;
        });
        self.scanner.ended.notify_waiters();
    }
}

impl Scanner {
    fn with<T>(&self, search: &Search, act: impl FnOnce(&mut Kept) -> T) -> Option<T> {
        let mut kept = self.kept.lock().unwrap_or_else(|e| e.into_inner());
        kept.iter_mut().find(|k| k.search == *search).map(act)
    }

    fn answer(&self, search: &Search) -> Option<Answer> {
        self.with(search, |kept| {
            let overdue = kept.running.is_some_and(|at| at.elapsed() > OVERDUE);
            let mut found = kept.found.clone();
            if overdue || (kept.ended.is_none() && kept.running.is_none()) {
                Arc::make_mut(&mut found).truncated = true;
            }
            Answer {
                found,
                scanning: kept.running.is_some() && !overdue,
            }
        })
    }

    /// The last answer to `search`, at once; a new walk starts beside it when
    /// that one is old. The very first time it waits a moment, then gives
    /// what is found so far.
    pub async fn find(&self, search: Search) -> Answer {
        self.find_with(search, |search, progress| walk(search, BUDGET, progress))
            .await
    }

    async fn find_with(
        &self,
        search: Search,
        look: impl FnOnce(&Search, &mut dyn FnMut(&Found)) -> Found + Send + 'static,
    ) -> Answer {
        let ended = self.ended.notified();
        tokio::pin!(ended);
        ended.as_mut().enable();
        let first = self.begin(&search, look);
        if first {
            let until = tokio::time::Instant::now() + FIRST_WAIT;
            loop {
                let over = tokio::time::timeout_at(until, ended.as_mut()).await;
                let done = self.with(&search, |k| k.running.is_none()).unwrap_or(true);
                if over.is_err() || done {
                    break;
                }
                ended.set(self.ended.notified());
            }
        }
        self.answer(&search).unwrap_or_else(|| Answer {
            found: Arc::new(Found {
                truncated: true,
                ..Found::default()
            }),
            scanning: false,
        })
    }

    /// Start a walk when `search` needs one; true while it has no answer yet.
    fn begin(
        &self,
        search: &Search,
        look: impl FnOnce(&Search, &mut dyn FnMut(&Found)) -> Found + Send + 'static,
    ) -> bool {
        let mut kept = self.kept.lock().unwrap_or_else(|e| e.into_inner());
        let walks = kept.iter().filter(|k| k.running.is_some()).count();
        let at = match kept.iter().position(|k| k.search == *search) {
            Some(at) => at,
            None => {
                if kept.len() >= MAX_KEPT
                    && let Some(old) = kept.iter().position(|k| k.running.is_none())
                {
                    kept.remove(old);
                }
                kept.push(Kept {
                    search: search.clone(),
                    found: Arc::default(),
                    ended: None,
                    running: None,
                });
                kept.len() - 1
            }
        };
        let one = &mut kept[at];
        let first = one.ended.is_none();
        let fresh = one.ended.is_some_and(|at| at.elapsed() < FRESH);
        if fresh || one.running.is_some() || walks >= MAX_WALKS {
            return first && one.running.is_some_and(|at| at.elapsed() < OVERDUE);
        }
        one.running = Some(Instant::now());
        drop(kept);
        let mut walk = Walk {
            scanner: self.clone(),
            search: search.clone(),
            found: None,
        };
        // A thread of its own: one that hangs takes no worker with it.
        let spawned = std::thread::Builder::new()
            .name("factory-scan".into())
            .spawn(move || {
                let (scanner, search) = (walk.scanner.clone(), walk.search.clone());
                let mut progress = |so_far: &Found| {
                    scanner.with(&search, |kept| {
                        if kept.ended.is_none() {
                            kept.found = Arc::new(so_far.clone());
                        }
                    });
                };
                walk.found = Some(look(&search, &mut progress));
                drop(walk);
            });
        if let Err(error) = spawned {
            tracing::warn!(%error, "searching for repositories");
        }
        first
    }
}

#[cfg(test)]
#[path = "scan_tests.rs"]
mod tests;
