//! Finding Git work trees on this Mac for the repository picker: a bounded
//! walk (depth, time, folders, results) that never follows a symlink and
//! never opens a folder that holds secrets. It lists folder names and looks
//! for `.git`; it reads no file except a linked worktree's `.git` pointer.

use std::collections::{HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use otto_core::secret_paths::{metadata_id, protected_set};

/// Levels below a searched folder.
const DEPTH: usize = 3;
const MAX_REPOS: usize = 2_000;
const MAX_DIRS: usize = 40_000;
const BUDGET: Duration = Duration::from_secs(2);
/// How long a finished walk answers for.
const FRESH: Duration = Duration::from_secs(60);

/// Folders of `$HOME` that are not searched just because `$HOME` is: macOS
/// asks the person before an app may look into most of them. Naming one as an
/// extra folder searches it.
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

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Found {
    /// Canonical paths of the work trees, nearest to a root first.
    pub repos: Vec<PathBuf>,
    /// A cap or the time budget cut the walk short.
    pub truncated: bool,
}

/// Never searched: hidden, or full of other people's code.
fn skipped(name: &str) -> bool {
    name.starts_with('.') || matches!(name, "node_modules" | "target" | "vendor" | "Library")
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

/// Walk `roots` (canonical) breadth first, so near repositories come before
/// a deep tree uses up the budget. A folder that is a work tree is not
/// searched further. Blocking: run it off the async workers.
#[allow(clippy::disallowed_methods)] // runs in spawn_blocking (`Scanner::find`)
pub fn walk(roots: &[PathBuf], budget: Duration) -> Found {
    let started = Instant::now();
    let secrets = protected_set();
    let home = otto_core::secret_paths::home_dir().and_then(|h| h.canonicalize().ok());
    let named: HashSet<&PathBuf> = roots.iter().collect();
    let mut queue: VecDeque<(PathBuf, usize)> = VecDeque::new();
    let mut seen = HashSet::new();
    let mut found = Found::default();
    let (mut trees, mut linked) = (HashSet::new(), Vec::new());
    for root in roots {
        let Ok(meta) = std::fs::metadata(root) else {
            continue;
        };
        let id = metadata_id(&meta);
        if meta.is_dir() && !secrets.in_protected_dir(root) && seen.insert(id_or(root, id)) {
            queue.push_back((root.clone(), 0));
        }
    }
    let mut dirs = 0;
    while let Some((dir, depth)) = queue.pop_front() {
        dirs += 1;
        if dirs > MAX_DIRS || found.repos.len() >= MAX_REPOS || started.elapsed() > budget {
            found.truncated = true;
            break;
        }
        match std::fs::symlink_metadata(dir.join(".git")) {
            Ok(git) if git.is_dir() => {
                trees.insert(dir.clone());
                // `$HOME` as a dotfiles repository is no project, and what is
                // in it still counts.
                if home.as_ref() != Some(&dir) {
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
        let at_home = home.as_ref() == Some(&dir);
        for entry in entries.flatten() {
            // `file_type` does not follow a symlink: a link is not a folder.
            if !entry.file_type().is_ok_and(|t| t.is_dir()) {
                continue;
            }
            let name = entry.file_name();
            let name = name.to_string_lossy();
            let path = entry.path();
            if skipped(&name) || (at_home && HOME_ASKS.contains(&&*name) && !named.contains(&path))
            {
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

type Walked = (Vec<PathBuf>, Instant, Arc<Found>);

/// One walk at a time, its answer kept for [`FRESH`].
#[derive(Default)]
pub struct Scanner {
    last: tokio::sync::Mutex<Vec<Walked>>,
}

impl Scanner {
    pub async fn find(&self, mut roots: Vec<PathBuf>) -> Arc<Found> {
        roots.sort();
        roots.dedup();
        // Held through the walk: a second caller waits for its answer
        // instead of walking the same disk beside it.
        let mut last = self.last.lock().await;
        last.retain(|(_, at, _)| at.elapsed() < FRESH);
        if let Some((_, _, found)) = last.iter().find(|(r, _, _)| *r == roots) {
            return found.clone();
        }
        let walked = roots.clone();
        let found = tokio::task::spawn_blocking(move || walk(&walked, BUDGET)).await;
        let found = Arc::new(found.unwrap_or_default());
        last.push((roots, Instant::now(), found.clone()));
        found
    }
}

#[cfg(test)]
#[path = "scan_tests.rs"]
mod tests;
