//! What a run's tasks write in their own worktrees before it is on the run's
//! branch, and the bytes of one changed file: Factory's Build page reads both
//! while agents work, so nothing here takes a lock, writes, or fails the page.

use std::collections::BTreeSet;
use std::path::{Component, Path};
use std::time::Duration;

use otto_core::{Error, Result};
use serde_json::Value;

use crate::engine::{RepoCheckpoint, at};
use crate::factory_hooks::{ChangedFile, MAX_EXCERPT_BYTES, Part, RunChanges, listed};
use crate::service::FlowsService;
use crate::token_opt::{git, peek, private_artifact};
use crate::types::*;

/// Files listed per task; the rest is a number.
const MAX_FILES: usize = 300;
/// A worktree that takes longer to look at is left out this time.
const LOOK: Duration = Duration::from_secs(4);
/// A new file larger than this never joins the branch (token_opt's tree).
const MAX_NEW_BYTES: u64 = 10 << 20;
/// The largest mockup or picture served.
pub const MAX_ASSET_BYTES: u64 = 10 << 20;

/// What one task has changed so far in its own worktree. None of it is on the
/// run's branch yet.
#[derive(Debug, Clone)]
pub struct TaskChanges {
    pub task_id: String,
    pub title: String,
    /// Paths start with the repository's folder, as in [`RunChanges`].
    pub files: Vec<ChangedFile>,
    /// Changed files beyond the ones listed.
    pub more: usize,
    part: Part,
}

impl TaskChanges {
    /// The repository's folder in the flow folder.
    pub fn repo(&self) -> &str {
        &self.part.rel
    }

    /// The listed file `path` and its path in the repository.
    fn file<'a>(&self, path: &'a str) -> Option<(&ChangedFile, &'a str)> {
        let file = self.files.iter().find(|f| f.path == path)?;
        Some((file, self.part.own(path)?))
    }
}

/// The unfinished changes of the tasks being worked on now (of `only` that
/// one). A worktree that is gone, busy or slow is left out.
pub async fn working(
    service: &FlowsService,
    snap: &FlowRunSnapshot,
    only: Option<&str>,
) -> Vec<TaskChanges> {
    let busy: Vec<&ThreadFlowTask> = (snap.tasks.iter())
        .filter(|t| {
            matches!(
                t.status,
                TaskStatus::InProgress | TaskStatus::NeedsInput | TaskStatus::NeedsFixes
            ) && t.worktree_path.is_some()
                && only.is_none_or(|id| t.id == id)
        })
        .collect();
    if snap.run.status.terminal() || busy.is_empty() {
        return Vec::new();
    }
    let repo = match service.store.checkpoint(&snap.run.id, "repo").await {
        Ok(Some(value)) => serde_json::from_value::<RepoCheckpoint>(value).ok(),
        _ => None,
    };
    let Some(repo) = repo else {
        return Vec::new();
    };
    let looks = busy.into_iter().map(|task| {
        let look = work_of(service, snap, &repo, task);
        async move {
            match tokio::time::timeout(LOOK, look).await {
                Ok(Ok(work)) => work,
                Ok(Err(error)) => {
                    tracing::debug!(task = %task.id, %error, "looking at a task's worktree");
                    None
                }
                Err(_) => None,
            }
        }
    });
    let found = futures_util::future::join_all(looks).await;
    found.into_iter().flatten().collect()
}

async fn work_of(
    service: &FlowsService,
    snap: &FlowRunSnapshot,
    repo: &RepoCheckpoint,
    task: &ThreadFlowTask,
) -> Result<Option<TaskChanges>> {
    let Some(folder) = task.worktree_path.as_deref().map(Path::new) else {
        return Ok(None);
    };
    // Only the folder Otto made for this very task.
    let own = service.worktrees.join(&snap.run.id);
    let name = folder.file_name().and_then(|n| n.to_str());
    let named = name.is_some_and(|n| n.starts_with(&format!("task-{}-", task.id)));
    let (true, true, Some((rel, _))) = (
        named,
        folder.parent() == Some(own.as_path()),
        repo.holding(&task.owned_files),
    ) else {
        return Ok(None);
    };
    // The attempt's starting tree, kept by the step that works on it now.
    let key = format!("task-{}-{}", task.id, task.fix_attempts);
    let mut base = None;
    for step in (snap.steps.iter()).filter(|s| s.started_at.is_some() && s.finished_at.is_none()) {
        let read = |job: &str| {
            let key = format!("{}:{key}-{job}", step.id);
            async move { service.store.checkpoint(&snap.run.id, &key).await }
        };
        if let Some(Value::String(tree)) = read("base").await? {
            // Finished: its files are the branch's.
            if read("integrated").await?.is_some_and(|v| !v.is_null()) {
                return Ok(None);
            }
            base = Some(tree);
        }
    }
    let root = at(folder, rel);
    let (Some(base), true) = (base, root.join(".git").exists()) else {
        return Ok(None);
    };
    let part = Part {
        rel: rel.to_string(),
        root,
        base,
        end: None,
    };
    let (files, more) = written(&part).await?;
    Ok(Some(TaskChanges {
        task_id: task.id.clone(),
        title: task.title.clone(),
        files,
        more,
        part,
    }))
}

/// The arguments of a diff of `base` with the working tree that runs no program
/// the repository names.
fn diff_args<'a>(mode: &'a [&'a str], base: &'a str) -> Vec<&'a str> {
    let mut args = vec![
        "diff",
        "--no-color",
        "--no-ext-diff",
        "--no-textconv",
        "--no-renames",
        "--ignore-submodules=dirty",
    ];
    args.extend(mode);
    args.extend([base, "--"]);
    args
}

/// What differs from `part.base` in its working tree, untracked files included,
/// without the files that never join the branch; and how many are not listed.
async fn written(part: &Part) -> Result<(Vec<ChangedFile>, usize)> {
    let stats = diff_args(&["--numstat", "-z"], &part.base);
    let names = diff_args(&["--name-status", "-z"], &part.base);
    let (stats, names, loose) = tokio::try_join!(
        peek(&part.root, &stats),
        peek(&part.root, &names),
        peek(&part.root, &["ls-files", "-o", "--exclude-standard", "-z"]),
    )?;
    let loose: BTreeSet<String> = (loose.split(|b| *b == 0))
        .filter_map(|path| String::from_utf8(path.to_vec()).ok())
        // A repository inside this one ends with a slash.
        .filter(|path| !path.is_empty() && !path.ends_with('/') && !private_artifact(path))
        .collect();
    let mut files = listed(&stats, &names);
    files.retain(|f| !private_artifact(&f.path) && !loose.contains(&f.path));
    let all = files.len() + loose.len();
    files.truncate(MAX_FILES);
    let room = MAX_FILES - files.len();
    let more = all - files.len() - room.min(loose.len());
    let root = part.root.clone();
    let new = tokio::task::spawn_blocking(move || {
        (loose.into_iter().take(room))
            .filter_map(|path| new_file(&root, path))
            .collect::<Vec<_>>()
    })
    .await
    .map_err(|e| Error::Internal(e.to_string()))?;
    files.extend(new);
    for file in &mut files {
        file.path = part.shown(&file.path);
    }
    files.sort_by(|a, b| a.path.cmp(&b.path));
    Ok((files, more))
}

/// An untracked file as Git would list it once added.
fn new_file(root: &Path, path: String) -> Option<ChangedFile> {
    let meta = std::fs::symlink_metadata(root.join(&path)).ok()?;
    let additions = if meta.is_symlink() {
        1
    } else if !meta.is_file() || meta.len() > MAX_NEW_BYTES {
        return None;
    } else {
        // Too large to count is still listed.
        read_inside(root, &path, MAX_EXCERPT_BYTES).map_or(0, |bytes| match binary(&bytes) {
            true => 0,
            false => lines(&bytes).len() as u64,
        })
    };
    Some(ChangedFile {
        path,
        additions,
        deletions: 0,
        status: 'A',
    })
}

/// Git's own test: a NUL near the start.
fn binary(bytes: &[u8]) -> bool {
    bytes.iter().take(8000).any(|b| *b == 0)
}

fn lines(bytes: &[u8]) -> Vec<&[u8]> {
    if bytes.is_empty() {
        return Vec::new();
    }
    (bytes.strip_suffix(b"\n").unwrap_or(bytes))
        .split(|b| *b == b'\n')
        .collect()
}

/// The unified diff of one file of `work` (it must be one of its files).
pub async fn working_patch(work: &TaskChanges, path: &str) -> Result<Option<String>> {
    let Some((file, own)) = work.file(path) else {
        return Ok(None);
    };
    let mut args = diff_args(&[], &work.part.base);
    args.push(own);
    let known = peek(&work.part.root, &args).await?;
    if !known.is_empty() || file.status != 'A' {
        return Ok(Some(String::from_utf8_lossy(&known).into_owned()));
    }
    // Untracked: Git has no diff for it.
    let (root, own) = (work.part.root.clone(), own.to_string());
    let patch = tokio::task::spawn_blocking(move || {
        let bytes = read_inside(&root, &own, MAX_EXCERPT_BYTES);
        new_file_patch(&own, bytes.as_deref().ok())
    })
    .await
    .map_err(|e| Error::Internal(e.to_string()))?;
    Ok(Some(patch))
}

/// `bytes`: `None` for a file that is not shown (a link, or too large).
fn new_file_patch(path: &str, bytes: Option<&[u8]>) -> String {
    let mut out = format!("diff --git a/{path} b/{path}\nnew file mode 100644\n");
    let Some(bytes) = bytes.filter(|b| !binary(b)) else {
        out += &format!("Binary files /dev/null and b/{path} differ\n");
        return out;
    };
    let lines = lines(bytes);
    if lines.is_empty() {
        return out;
    }
    out += &format!(
        "--- /dev/null\n+++ b/{path}\n@@ -0,0 +1,{} @@\n",
        lines.len()
    );
    for line in lines {
        out += "+";
        out += &String::from_utf8_lossy(line);
        out += "\n";
    }
    if !bytes.ends_with(b"\n") {
        out += "\\ No newline at end of file\n";
    }
    out
}

/// The content type of a mockup or picture people can look at, or of a part an
/// HTML mockup loads; `None` for any other file. What could run script is plain
/// text: the page that shows it decides how.
pub fn asset_type(path: &str) -> Option<&'static str> {
    let (_, ext) = path.rsplit('/').next()?.rsplit_once('.')?;
    Some(match ext.to_ascii_lowercase().as_str() {
        "html" | "htm" | "svg" | "css" | "js" | "mjs" => "text/plain; charset=utf-8",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "gif" => "image/gif",
        "pdf" => "application/pdf",
        "woff" => "font/woff",
        "woff2" => "font/woff2",
        "ttf" => "font/ttf",
        "otf" => "font/otf",
        _ => return None,
    })
}

fn no_file() -> Error {
    Error::NotFound("changed file".into())
}

fn too_large() -> Error {
    Error::PayloadTooLarge(format!(
        "the file is larger than {} MB",
        MAX_ASSET_BYTES >> 20
    ))
}

/// One file of `changes` (it must be one of its files) as the run left it.
pub async fn file_bytes(changes: &RunChanges, path: &str) -> Result<Vec<u8>> {
    if !changes.files.iter().any(|f| f.path == path) {
        return Err(no_file());
    }
    let (part, own) = (changes.parts.iter())
        .find_map(|part| Some((part, part.own(path)?)))
        .ok_or_else(no_file)?;
    match &part.end {
        Some(end) => blob(&part.root, end, own).await,
        None => inside(&part.root, own).await,
    }
}

/// One file of `work` (it must be one of its files) as it is now.
pub async fn working_bytes(work: &TaskChanges, path: &str) -> Result<Vec<u8>> {
    let (_, own) = work.file(path).ok_or_else(no_file)?;
    inside(&work.part.root, own).await
}

/// A regular file of tree `end`, never a link.
async fn blob(root: &Path, end: &str, path: &str) -> Result<Vec<u8>> {
    let args = ["ls-tree", "-l", "-z", "--full-tree", end, "--", path];
    let rows = git(root, &args).await?;
    let rows = String::from_utf8_lossy(&rows);
    // "<mode> <type> <blob> <size>\t<path>"
    let (meta, _) = (rows.split_terminator('\0'))
        .filter_map(|row| row.split_once('\t'))
        .find(|(_, name)| *name == path)
        .ok_or_else(no_file)?;
    let meta: Vec<&str> = meta.split_whitespace().collect();
    let ["100644" | "100755", "blob", id, size] = meta[..] else {
        return Err(no_file());
    };
    if size.parse().is_ok_and(|n: u64| n <= MAX_ASSET_BYTES) {
        git(root, &["cat-file", "blob", id]).await
    } else {
        Err(too_large())
    }
}

async fn inside(root: &Path, path: &str) -> Result<Vec<u8>> {
    let (root, path) = (root.to_path_buf(), path.to_string());
    tokio::task::spawn_blocking(move || read_inside(&root, &path, MAX_ASSET_BYTES))
        .await
        .map_err(|e| Error::Internal(e.to_string()))?
}

/// A regular file below `root`, opened folder by folder without following a
/// link anywhere: the agent that works there can swap one in at any time.
fn read_inside(root: &Path, path: &str, most: u64) -> Result<Vec<u8>> {
    use std::io::Read;

    use nix::fcntl::{OFlag, openat};
    use nix::sys::stat::Mode;

    let mut names = Vec::new();
    for part in Path::new(path).components() {
        let Component::Normal(name) = part else {
            return Err(no_file());
        };
        names.push(name);
    }
    let leaf = names.pop().ok_or_else(no_file)?;
    let flags = OFlag::O_RDONLY | OFlag::O_NOFOLLOW | OFlag::O_CLOEXEC;
    let mut dir = std::fs::File::open(root).map_err(|_| no_file())?;
    for name in names {
        dir = openat(&dir, name, flags | OFlag::O_DIRECTORY, Mode::empty())
            .map_err(|_| no_file())?
            .into();
    }
    // A pipe would block the open until somebody writes to it.
    let file: std::fs::File = openat(&dir, leaf, flags | OFlag::O_NONBLOCK, Mode::empty())
        .map_err(|_| no_file())?
        .into();
    let meta = file.metadata().map_err(|_| no_file())?;
    if !meta.is_file() {
        return Err(no_file());
    }
    if meta.len() > most {
        return Err(too_large());
    }
    let mut bytes = Vec::with_capacity(meta.len() as usize);
    let read = file.take(most + 1).read_to_end(&mut bytes);
    read.map_err(|_| no_file())?;
    // It grew while it was read.
    if bytes.len() as u64 > most {
        return Err(too_large());
    }
    Ok(bytes)
}

#[cfg(test)]
#[path = "factory_work_tests.rs"]
mod tests;
