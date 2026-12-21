//! A new worktree that is ready to work in (T3 Code / Conductor's
//! `.worktreeinclude`): the untracked or ignored files the main checkout's
//! `.worktreeinclude` names (gitignore patterns, matched by git itself) are
//! COPIED into the new worktree (`.env`, local config; at most
//! [`COPY_CAP`] bytes in all), and the ones listed after a `[clone]` line
//! (dependency folders: `node_modules/`, `target/`) are CLONED copy-on-write
//! (`cp -c`, APFS clonefile: instant, no extra disk until changed) — or
//! symlinked when the volume cannot clone, which the result says. Nothing
//! outside the repo is read or written. Then the repo's optional setup
//! command (setting [`SETUP_KEY`], set from Threads) runs there on request.

use std::path::{Component, Path, PathBuf};
use std::time::Duration;

use otto_core::{Error, Result};
use serde::{Deserialize, Serialize};

use crate::gitops::{err_text, porcelain_counts, sibling_worktree_path};
use crate::LocalGit;

/// Branch prefix for reviewable isolated worktrees provisioned for delegated
/// subagent threads (`otto/subagent/<short_id>`).
pub const DELEGATED_BRANCH_PREFIX: &str = "otto/subagent/";
/// Session metadata key (`RuntimeSession::meta["delegated_worktree"]`) storing
/// a provisioned worktree's path, branch, base SHA, and parent repo.
pub const DELEGATED_WORKTREE_META_KEY: &str = "delegated_worktree";
/// Default byte cap on unified diff output returned by
/// [`inspect_delegated_worktree`].
pub const DEFAULT_INSPECT_DIFF_CAP: usize = 256 * 1024;
/// Maximum number of changed file paths kept in [`DelegatedWorktreeDirtySummary`].
const MAX_DIRTY_FILES: usize = 100;

/// The file in the main checkout's root that names what a worktree gets.
pub const INCLUDE_FILE: &str = ".worktreeinclude";
/// The most a worktree's copied (not cloned) files may add up to.
pub const COPY_CAP: u64 = 100 * 1024 * 1024;
/// Settings key: `{ "<main checkout path>": { "name": "...", "command": "..." } }`
/// (every worktree of a repository shares its main checkout's setup).
pub const SETUP_KEY: &str = "worktree_setup";
/// How long a setup command may run.
pub const SETUP_TIMEOUT: Duration = Duration::from_secs(600);
/// How often a running setup's latest output line is sent at most.
pub const PROGRESS_EVERY: Duration = Duration::from_secs(1);
/// How much of a setup command's output is kept (its end).
const OUTPUT_TAIL: usize = 4000;

/// What a new worktree got (`POST /repos/{id}/worktrees` `prepared`).
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Prepared {
    /// Files copied.
    #[serde(default)]
    pub copied: u32,
    /// Paths cloned copy-on-write.
    #[serde(default)]
    pub cloned: Vec<String>,
    /// Paths symlinked to the main checkout (cloning was impossible).
    #[serde(default)]
    pub linked: Vec<String>,
    /// Paths left out, with why (`"big.bin: over the 100 MB copy limit"`).
    #[serde(default)]
    pub skipped: Vec<String>,
    /// The repo's setup command's name, when one is set (run it next).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub setup: Option<String>,
}

/// The copy and clone pattern lists of a `.worktreeinclude`: blank lines and
/// `#` comments skipped, `[clone]` / `[copy]` switch the list.
pub fn parse_include(text: &str) -> (Vec<String>, Vec<String>) {
    let (mut copy, mut clone) = (Vec::new(), Vec::new());
    let mut cloning = false;
    for line in text.lines().map(str::trim) {
        match line {
            "" => {}
            "[clone]" => cloning = true,
            "[copy]" => cloning = false,
            l if l.starts_with('#') => {}
            l => (if cloning { &mut clone } else { &mut copy }).push(l.to_string()),
        }
    }
    (copy, clone)
}

/// A path git listed, kept only when it stays inside the checkout.
fn inside(rel: &str) -> bool {
    let p = Path::new(rel.trim_end_matches('/'));
    !rel.is_empty() && p.components().all(|c| matches!(c, Component::Normal(_)))
}

impl LocalGit {
    /// The untracked / ignored paths of this checkout that `patterns` match
    /// (a whole matching folder as one `dir/`).
    async fn included(&self, patterns: &[String]) -> Vec<String> {
        if patterns.is_empty() {
            return Vec::new();
        }
        let mut args = vec![
            "ls-files",
            "--others",
            "--ignored",
            "--directory",
            "--no-empty-directory",
        ];
        let ex: Vec<String> = patterns.iter().map(|p| format!("--exclude={p}")).collect();
        args.extend(ex.iter().map(String::as_str));
        match self.run(&args).await {
            Ok(out) => out
                .lines()
                .filter(|l| inside(l))
                .map(str::to_string)
                .collect(),
            Err(_) => Vec::new(),
        }
    }

    /// Copy / clone what `.worktreeinclude` names into the worktree at `dest`.
    /// Best-effort: a path that fails is listed in `skipped`, never an error.
    pub async fn prepare_worktree(&self, dest: &Path) -> Prepared {
        let Ok(text) = tokio::fs::read_to_string(self.path().join(INCLUDE_FILE)).await else {
            return Prepared::default();
        };
        let (copy, clone) = parse_include(&text);
        let (copy, clone) = tokio::join!(self.included(&copy), self.included(&clone));
        let (src, dest) = (self.path().to_path_buf(), dest.to_path_buf());
        tokio::task::spawn_blocking(move || place(&src, &dest, &copy, &clone))
            .await
            .unwrap_or_default()
    }
}

fn place(src: &Path, dest: &Path, copy: &[String], clone: &[String]) -> Prepared {
    let mut out = Prepared::default();
    let mut budget = COPY_CAP;
    for rel in copy {
        let key = rel.trim_end_matches('/');
        if let Err(why) = copy_tree(
            &src.join(key),
            &dest.join(key),
            &mut budget,
            &mut out.copied,
        ) {
            out.skipped.push(format!("{key}: {why}"));
        }
    }
    for rel in clone {
        let key = rel.trim_end_matches('/');
        let (from, to) = (src.join(key), dest.join(key));
        if to.symlink_metadata().is_ok() || from.symlink_metadata().map_or(true, |m| m.is_symlink())
        {
            continue; // already there (tracked), or a link we do not follow
        }
        if let Some(parent) = to.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let cloned = std::process::Command::new("cp")
            .args(["-c", "-R"])
            .arg(&from)
            .arg(&to)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .is_ok_and(|s| s.success());
        if cloned {
            out.cloned.push(key.to_string());
        } else {
            if std::fs::remove_dir_all(&to).is_err() {
                let _ = std::fs::remove_file(&to);
            }
            match std::os::unix::fs::symlink(&from, &to) {
                Ok(()) => out.linked.push(key.to_string()),
                Err(e) => out.skipped.push(format!("{key}: {e}")),
            }
        }
    }
    out
}

/// Copy `from` (a file or a folder) to `to`, within `budget` bytes; links,
/// FIFOs and sockets are skipped. Err: why nothing more was copied.
fn copy_tree(
    from: &Path,
    to: &Path,
    budget: &mut u64,
    n: &mut u32,
) -> std::result::Result<(), String> {
    let meta = from.symlink_metadata().map_err(|e| e.to_string())?;
    if !(meta.is_dir() || meta.is_file()) || to.symlink_metadata().is_ok() {
        return Ok(());
    }
    if meta.is_dir() {
        std::fs::create_dir_all(to).map_err(|e| e.to_string())?;
        for entry in std::fs::read_dir(from)
            .map_err(|e| e.to_string())?
            .flatten()
        {
            copy_tree(&entry.path(), &to.join(entry.file_name()), budget, n)?;
        }
        return Ok(());
    }
    if meta.len() > *budget {
        return Err(format!(
            "over the {} MB copy limit",
            COPY_CAP / (1024 * 1024)
        ));
    }
    if let Some(parent) = to.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    std::fs::copy(from, to).map_err(|e| e.to_string())?;
    *budget = budget.saturating_sub(meta.len());
    *n += 1;
    Ok(())
}

/// How a setup command ended (`POST /repos/{id}/worktrees/setup`).
#[derive(Debug, Clone, Serialize)]
pub struct SetupResult {
    pub name: String,
    pub ok: bool,
    pub exit_code: Option<i32>,
    /// The end of what it printed (stdout and stderr).
    pub output: String,
}

/// Run `command` in `cwd` through the person's login shell, bounded by
/// [`SETUP_TIMEOUT`]; a timeout is a failure, never an error. `progress`
/// hears its latest output line as it runs: at once, then at most every
/// [`PROGRESS_EVERY`] (the newest line of a burst is sent when it settles).
pub async fn run_setup(
    name: &str,
    command: &str,
    cwd: &Path,
    progress: Option<tokio::sync::mpsc::UnboundedSender<String>>,
) -> Result<SetupResult> {
    run_setup_within(name, command, cwd, progress, SETUP_TIMEOUT).await
}

async fn run_setup_within(
    name: &str,
    command: &str,
    cwd: &Path,
    progress: Option<tokio::sync::mpsc::UnboundedSender<String>>,
    timeout: Duration,
) -> Result<SetupResult> {
    use tokio::io::{AsyncBufReadExt, BufReader};
    let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/zsh".into());
    let mut child = tokio::process::Command::new(shell)
        .arg("-lc")
        .arg(command)
        .current_dir(cwd)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true)
        // Its own process group: a timeout stops what the shell started too
        // (`npm ci && npm run build`), not just the shell.
        .process_group(0)
        .spawn()
        .map_err(|e| Error::Internal(format!("couldn't start the setup: {e}")))?;
    // Ensure dropping/aborting this future (e.g. HTTP client disconnect) kills
    // the whole process group, not just the shell pid (`kill_on_drop` alone
    // leaves shell grandchildren like `npm ci` running).
    struct ProcessGroupGuard(Option<u32>);
    impl ProcessGroupGuard {
        fn kill_now(&mut self) {
            if let Some(pid) = self.0.take() {
                if let Ok(pgid) = i32::try_from(pid) {
                    if pgid > 1 {
                        // SAFETY: plain syscall on the dedicated process group created by `.process_group(0)`.
                        unsafe { libc::killpg(pgid, libc::SIGKILL) };
                    }
                }
            }
        }
        fn disarm(&mut self) {
            self.0 = None;
        }
    }
    impl Drop for ProcessGroupGuard {
        fn drop(&mut self) {
            self.kill_now();
        }
    }
    let mut pg_guard = ProcessGroupGuard(child.id());
    // Both pipes, line by line, into one bounded channel (backpressure on chatty scripts; closed when both end).
    let (tx, mut lines) = tokio::sync::mpsc::channel::<String>(256);
    fn pump(
        r: impl tokio::io::AsyncRead + Unpin + Send + 'static,
        tx: tokio::sync::mpsc::Sender<String>,
    ) {
        const MAX_LINE_BYTES: usize = 64 * 1024;
        tokio::spawn(async move {
            let mut reader = BufReader::new(r);
            let mut buf = Vec::with_capacity(256);
            loop {
                buf.clear();
                match reader.read_until(b'\n', &mut buf).await {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {
                        if buf.len() > MAX_LINE_BYTES {
                            buf.truncate(MAX_LINE_BYTES);
                        }
                        while matches!(buf.last(), Some(b'\n' | b'\r')) {
                            buf.pop();
                        }
                        let text = String::from_utf8_lossy(&buf).into_owned();
                        if tx.send(text).await.is_err() {
                            break;
                        }
                    }
                }
            }
        });
    }
    if let Some(out) = child.stdout.take() {
        pump(out, tx.clone());
    }
    if let Some(err) = child.stderr.take() {
        pump(err, tx.clone());
    }
    drop(tx);
    let mut tail = String::new();
    let (mut pending, mut sent_at) = (None::<String>, None::<std::time::Instant>);
    let mut tick = tokio::time::interval(PROGRESS_EVERY);
    let deadline = tokio::time::sleep(timeout);
    tokio::pin!(deadline);
    let mut timed_out = false;
    loop {
        tokio::select! {
            l = lines.recv() => {
                let Some(l) = l else { break };
                tail.push_str(&l);
                tail.push('\n');
                if tail.len() > 2 * OUTPUT_TAIL {
                    let cut = tail.ceil_char_boundary(tail.len() - OUTPUT_TAIL);
                    tail.drain(..cut);
                }
                if !l.trim().is_empty() {
                    pending = Some(l.trim().to_string());
                }
                if sent_at.is_none_or(|t| t.elapsed() >= PROGRESS_EVERY) {
                    if let (Some(p), Some(tx)) = (pending.take(), &progress) {
                        let _ = tx.send(p);
                        sent_at = Some(std::time::Instant::now());
                    }
                }
            }
            _ = tick.tick() => {
                if let (Some(p), Some(tx)) = (pending.take(), &progress) {
                    let _ = tx.send(p);
                    sent_at = Some(std::time::Instant::now());
                }
            }
            _ = &mut deadline => {
                timed_out = true;
                pg_guard.kill_now();
                let _ = child.kill().await;
                break;
            }
        }
    }
    let status = if timed_out {
        None
    } else {
        let s = child.wait().await.ok();
        pg_guard.disarm();
        s
    };
    if timed_out {
        use std::fmt::Write as _;
        let _ = write!(tail, "timed out after {} min", timeout.as_secs() / 60);
    }
    let start = tail.ceil_char_boundary(tail.len().saturating_sub(OUTPUT_TAIL));
    Ok(SetupResult {
        name: name.to_string(),
        ok: status.is_some_and(|s| s.success()),
        exit_code: status.and_then(|s| s.code()),
        output: tail[start..].trim().to_string(),
    })
}

// ---- Delegated subagent isolated worktrees ----------------------------------

/// Short, git-ref-safe identifier derived from `session_id` (up to 12 ASCII
/// alphanumeric/`-`/`_` chars, lowercased; falls back to `"task"` when empty).
pub fn delegated_short_id(session_id: &str) -> String {
    let cleaned: String = session_id
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
        .take(12)
        .collect::<String>()
        .to_ascii_lowercase();
    let trimmed = cleaned.trim_matches(|c| matches!(c, '-' | '_'));
    if trimmed.is_empty() {
        "task".to_string()
    } else {
        trimmed.to_string()
    }
}

/// Default branch name for a delegated subagent worktree:
/// `otto/subagent/<short_id>`.
pub fn delegated_branch_name(session_id: &str) -> String {
    format!(
        "{DELEGATED_BRANCH_PREFIX}{}",
        delegated_short_id(session_id)
    )
}

/// Specification for provisioning a reviewable, isolated git worktree for a
/// delegated subagent thread.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DelegatedWorktreeSpec {
    /// Working directory of the parent session (repo root, subdirectory, or
    /// another linked worktree).
    pub repo_path: PathBuf,
    /// Identifier of the delegated child session/task, used to derive
    /// `otto/subagent/<short_id>` when [`Self::branch_override`] is `None`.
    pub session_id: String,
    /// Optional explicit base ref or commit SHA; defaults to current `HEAD`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_ref: Option<String>,
    /// Optional parent directory under which the worktree folder is created
    /// (e.g. `<data_dir>/subagent-worktrees`). `None` places it beside the
    /// main checkout via [`sibling_worktree_path`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktrees_root: Option<PathBuf>,
    /// Optional explicit branch name override; defaults to
    /// [`delegated_branch_name`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch_override: Option<String>,
    /// When `false` (default), refuse provisioning from a detached `HEAD`
    /// unless [`Self::base_ref`] is explicitly set, returning a clear conflict
    /// explanation rather than branching from an unnamed state.
    #[serde(default)]
    pub allow_detached_head: bool,
}

impl DelegatedWorktreeSpec {
    pub fn new(repo_path: impl Into<PathBuf>, session_id: impl Into<String>) -> Self {
        Self {
            repo_path: repo_path.into(),
            session_id: session_id.into(),
            base_ref: None,
            worktrees_root: None,
            branch_override: None,
            allow_detached_head: false,
        }
    }
}

/// Reviewable metadata recorded on a delegated thread (`meta.delegated_worktree`)
/// so its parent and human reviewer can inspect diffs and merge or discard
/// cleanly.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DelegatedWorktreeMeta {
    pub worktree_path: String,
    pub branch: String,
    pub base_sha: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_branch: Option<String>,
    pub parent_repo: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relative_cwd: Option<String>,
    pub created_at: String,
}

impl DelegatedWorktreeMeta {
    pub fn to_meta_value(&self) -> serde_json::Value {
        serde_json::to_value(self).unwrap_or_default()
    }

    pub fn from_meta_value(value: &serde_json::Value) -> Option<Self> {
        serde_json::from_value(value.clone()).ok()
    }
}

/// Snapshot of uncommitted work and commits ahead of `base_sha` in a delegated
/// worktree.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DelegatedWorktreeDirtySummary {
    pub dirty: bool,
    pub staged_or_modified: u32,
    pub untracked: u32,
    pub commits_ahead: u32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub changed_files: Vec<String>,
}

/// Successful result of [`provision_delegated_worktree`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProvisionedDelegatedWorktree {
    #[serde(flatten)]
    pub meta: DelegatedWorktreeMeta,
    /// Effective working directory for the child session (includes
    /// `relative_cwd` when the parent ran in a repository subdirectory).
    pub child_cwd: String,
    /// Result of `.worktreeinclude` copy/clone/symlink preparation.
    pub prepared: Prepared,
    /// Initial dirty-state summary immediately after provisioning.
    pub dirty: DelegatedWorktreeDirtySummary,
}

/// Machine-readable reason why isolated worktree provisioning fell back.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorktreeFallbackCode {
    NotAGitRepo,
    UnbornHead,
    DetachedHead,
    BranchConflict,
    PathConflict,
    InvalidBranch,
    GitError,
}

/// Non-throwing outcome of [`try_provision_delegated_worktree`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum DelegatedWorktreeOutcome {
    Provisioned(Box<ProvisionedDelegatedWorktree>),
    Fallback {
        fallback_cwd: String,
        code: WorktreeFallbackCode,
        reason: String,
    },
}

/// Review snapshot of a delegated worktree: dirty state, diff stat, bounded
/// unified patch against `base_sha`, and cleanup risks.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DelegatedWorktreeInspection {
    pub meta: DelegatedWorktreeMeta,
    pub exists: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_head: Option<String>,
    pub dirty: DelegatedWorktreeDirtySummary,
    pub diff_stat: String,
    pub diff_patch: String,
    pub diff_truncated: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub removal_risks: Vec<String>,
}

/// Result of [`cleanup_delegated_worktree`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DelegatedWorktreeCleanup {
    pub worktree_removed: bool,
    pub branch_deleted: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kept_branch_reason: Option<String>,
}

fn sanitize_worktree_slug(branch: &str) -> String {
    let slug: String = branch
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') {
                c
            } else {
                '-'
            }
        })
        .collect();
    let trimmed = slug.trim_matches('-');
    if trimmed.is_empty() {
        "subagent".to_string()
    } else {
        trimmed.to_string()
    }
}

fn delegated_worktree_dest(
    main_root: &Path,
    branch: &str,
    worktrees_root: Option<&Path>,
) -> PathBuf {
    match worktrees_root {
        Some(root) => {
            let repo_name = main_root
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| "repo".into());
            root.join(format!("{repo_name}-{}", sanitize_worktree_slug(branch)))
        }
        None => sibling_worktree_path(main_root, branch),
    }
}

fn truncate_utf8(s: &str, max_bytes: usize) -> (&str, bool) {
    if s.len() <= max_bytes {
        return (s, false);
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    (&s[..end], true)
}

fn porcelain_changed_files(stdout: &str) -> Vec<String> {
    let mut files = Vec::new();
    for line in stdout.lines() {
        if line.len() < 4 || line.starts_with("!!") {
            continue;
        }
        let raw = line[3..].trim();
        let path = raw
            .rsplit_once(" -> ")
            .map(|(_, new)| new)
            .unwrap_or(raw)
            .trim_matches('"');
        if !path.is_empty() {
            files.push(path.to_string());
            if files.len() >= MAX_DIRTY_FILES {
                break;
            }
        }
    }
    files
}

async fn probe_dirty_summary(wt_git: &LocalGit, base_sha: &str) -> DelegatedWorktreeDirtySummary {
    let status_out = wt_git
        .run_read(&["status", "--porcelain=v1", "-uall"])
        .await
        .unwrap_or_default();
    let (staged_or_modified, untracked) = porcelain_counts(status_out.as_bytes());
    let changed_files = porcelain_changed_files(&status_out);
    let range = format!("{base_sha}..HEAD");
    let commits_ahead = wt_git
        .run_read(&["rev-list", "--count", &range])
        .await
        .ok()
        .and_then(|s| s.trim().parse::<u32>().ok())
        .unwrap_or(0);
    DelegatedWorktreeDirtySummary {
        dirty: staged_or_modified > 0 || untracked > 0,
        staged_or_modified,
        untracked,
        commits_ahead,
        changed_files,
    }
}

/// Attempt to provision a clean, reviewable isolated git worktree for a
/// delegated subagent thread. Never modifies the parent checkout's HEAD or
/// working tree. When isolation is not possible (non-git directory, unborn or
/// detached HEAD, branch/path collision), returns
/// [`DelegatedWorktreeOutcome::Fallback`] with a clear conflict explanation.
pub async fn try_provision_delegated_worktree(
    spec: &DelegatedWorktreeSpec,
) -> DelegatedWorktreeOutcome {
    let fallback_cwd = spec.repo_path.to_string_lossy().into_owned();
    let fallback =
        |code: WorktreeFallbackCode, reason: String| DelegatedWorktreeOutcome::Fallback {
            fallback_cwd: fallback_cwd.clone(),
            code,
            reason,
        };

    let is_dir = tokio::fs::metadata(&spec.repo_path)
        .await
        .is_ok_and(|m| m.is_dir());
    if !is_dir {
        return fallback(
            WorktreeFallbackCode::NotAGitRepo,
            format!(
                "cannot provision isolated worktree: '{}' does not exist or is not a directory",
                spec.repo_path.display()
            ),
        );
    }

    let caller_git = LocalGit::new(&spec.repo_path);
    let toplevel_raw = match caller_git.run_read(&["rev-parse", "--show-toplevel"]).await {
        Ok(out) if !out.trim().is_empty() => out.trim().to_string(),
        _ => {
            return fallback(
                WorktreeFallbackCode::NotAGitRepo,
                format!(
                    "cannot provision isolated worktree: '{}' is not inside a git repository",
                    spec.repo_path.display()
                ),
            );
        }
    };
    let canon_toplevel = tokio::fs::canonicalize(&toplevel_raw)
        .await
        .unwrap_or_else(|_| PathBuf::from(&toplevel_raw));
    let canon_caller = tokio::fs::canonicalize(&spec.repo_path)
        .await
        .unwrap_or_else(|_| spec.repo_path.clone());
    let relative_cwd = canon_caller
        .strip_prefix(&canon_toplevel)
        .ok()
        .filter(|rel| !rel.as_os_str().is_empty())
        .map(|rel| rel.to_string_lossy().into_owned());

    let top_git = LocalGit::new(&canon_toplevel);
    let main_root = match top_git.worktree_list_light().await {
        Ok(rows) => match rows.into_iter().find(|w| w.is_main) {
            Some(w) => tokio::fs::canonicalize(&w.path)
                .await
                .unwrap_or_else(|_| PathBuf::from(w.path)),
            None => canon_toplevel.clone(),
        },
        Err(_) => canon_toplevel.clone(),
    };
    let main_git = LocalGit::new(&main_root);

    // Inspect HEAD in the caller's checkout before resolving base_sha so
    // unborn HEAD and detached HEAD produce clear, actionable explanations.
    let base_branch = match top_git
        .run_read(&["symbolic-ref", "--short", "-q", "HEAD"])
        .await
    {
        Ok(b) if !b.trim().is_empty() => Some(b.trim().to_string()),
        _ => None,
    };

    let explicit_base = spec
        .base_ref
        .as_deref()
        .map(str::trim)
        .filter(|b| !b.is_empty());

    if let Some(b) = explicit_base {
        if let Err(e) = LocalGit::guard_ref(b) {
            return fallback(WorktreeFallbackCode::GitError, err_text(&e));
        }
    } else {
        match top_git.rev_parse("HEAD^{commit}").await {
            Err(_) => {
                return fallback(
                    WorktreeFallbackCode::UnbornHead,
                    format!(
                        "cannot provision isolated worktree: repository '{}' has no commits yet \
                         (unborn HEAD) — create an initial commit first",
                        canon_toplevel.display()
                    ),
                );
            }
            Ok(head_sha) if base_branch.is_none() && !spec.allow_detached_head => {
                let short = &head_sha[..head_sha.len().min(8)];
                return fallback(
                    WorktreeFallbackCode::DetachedHead,
                    format!(
                        "cannot provision isolated worktree: '{}' is on a detached HEAD ({short}) \
                         — check out a branch or pass an explicit base_ref / allow_detached_head",
                        canon_toplevel.display()
                    ),
                );
            }
            Ok(_) => {}
        }
    }

    let base_expr = format!("{}^{{commit}}", explicit_base.unwrap_or("HEAD"));
    let base_sha = match top_git.rev_parse(&base_expr).await {
        Ok(sha) => sha,
        Err(e) => {
            return fallback(
                WorktreeFallbackCode::GitError,
                format!(
                    "cannot provision isolated worktree: could not resolve base '{}': {}",
                    explicit_base.unwrap_or("HEAD"),
                    err_text(&e)
                ),
            );
        }
    };

    let branch = spec
        .branch_override
        .as_deref()
        .map(str::trim)
        .filter(|b| !b.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| delegated_branch_name(&spec.session_id));

    if let Err(e) = LocalGit::guard_ref(&branch) {
        return fallback(WorktreeFallbackCode::InvalidBranch, err_text(&e));
    }
    let valid_branch = main_git
        .run_raw(&["check-ref-format", "--branch", &branch], &[])
        .await
        .is_ok_and(|(ok, _, _, _)| ok);
    if !valid_branch {
        return fallback(
            WorktreeFallbackCode::InvalidBranch,
            format!("cannot provision isolated worktree: '{branch}' is not a valid branch name"),
        );
    }

    if main_git.branch_exists(&branch).await {
        return fallback(
            WorktreeFallbackCode::BranchConflict,
            format!(
                "cannot provision isolated worktree: branch '{branch}' already exists — choose \
                 a new session id or clean up the previous subagent branch"
            ),
        );
    }

    let dest = delegated_worktree_dest(&main_root, &branch, spec.worktrees_root.as_deref());
    let dest_occupied = match tokio::fs::symlink_metadata(&dest).await {
        Ok(_) => true,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
        Err(_) => true,
    };
    if dest_occupied {
        return fallback(
            WorktreeFallbackCode::PathConflict,
            format!(
                "cannot provision isolated worktree: destination '{}' already exists",
                dest.display()
            ),
        );
    }

    if let Some(root) = spec.worktrees_root.as_deref() {
        if let Err(e) = tokio::fs::create_dir_all(root).await {
            return fallback(
                WorktreeFallbackCode::GitError,
                format!(
                    "cannot provision isolated worktree: could not create worktrees directory '{}': {e}",
                    root.display()
                ),
            );
        }
    }

    let dest_str = dest.to_string_lossy().into_owned();
    if let Err(e) = main_git
        .run(&["worktree", "add", "-b", &branch, "--", &dest_str, &base_sha])
        .await
    {
        // Never remove `dest` or delete `refs/heads/{branch}` when `worktree add`
        // fails: a concurrent provisioner (or user) may have won the race and
        // created the worktree or branch. Preserve anything of unclear ownership
        // and classify the observed conflict.
        let branch_now_exists = main_git
            .run_read(&[
                "rev-parse",
                "--verify",
                "--quiet",
                &format!("refs/heads/{branch}"),
            ])
            .await
            .is_ok_and(|out| !out.trim().is_empty());
        let dest_now_exists = tokio::fs::symlink_metadata(&dest).await.is_ok();
        let code = if branch_now_exists {
            WorktreeFallbackCode::BranchConflict
        } else if dest_now_exists {
            WorktreeFallbackCode::PathConflict
        } else {
            WorktreeFallbackCode::GitError
        };
        return fallback(
            code,
            format!("cannot provision isolated worktree: {}", err_text(&e)),
        );
    }

    let canon_dest = tokio::fs::canonicalize(&dest).await.unwrap_or(dest);
    // Apply `.worktreeinclude` copy/clone setup from the main checkout (where
    // real `.env`, local config, and `node_modules` live).
    let prepared = main_git.prepare_worktree(&canon_dest).await;
    let wt_git = LocalGit::new(&canon_dest);
    let dirty = probe_dirty_summary(&wt_git, &base_sha).await;

    let child_cwd = match relative_cwd.as_deref() {
        Some(rel) => {
            let sub = canon_dest.join(rel);
            if tokio::fs::metadata(&sub).await.is_ok_and(|m| m.is_dir()) {
                sub.to_string_lossy().into_owned()
            } else {
                canon_dest.to_string_lossy().into_owned()
            }
        }
        None => canon_dest.to_string_lossy().into_owned(),
    };

    let meta = DelegatedWorktreeMeta {
        worktree_path: canon_dest.to_string_lossy().into_owned(),
        branch,
        base_sha,
        base_branch,
        parent_repo: main_root.to_string_lossy().into_owned(),
        relative_cwd,
        created_at: chrono::Utc::now().to_rfc3339(),
    };

    DelegatedWorktreeOutcome::Provisioned(Box::new(ProvisionedDelegatedWorktree {
        meta,
        child_cwd,
        prepared,
        dirty,
    }))
}

/// Provision a clean, reviewable isolated git worktree for a delegated
/// subagent thread, returning `Error::Conflict` / `Error::Invalid` with an
/// actionable explanation when provisioning is not possible.
pub async fn provision_delegated_worktree(
    spec: &DelegatedWorktreeSpec,
) -> Result<ProvisionedDelegatedWorktree> {
    match try_provision_delegated_worktree(spec).await {
        DelegatedWorktreeOutcome::Provisioned(wt) => Ok(*wt),
        DelegatedWorktreeOutcome::Fallback { code, reason, .. } => match code {
            WorktreeFallbackCode::InvalidBranch => Err(Error::Invalid(reason)),
            WorktreeFallbackCode::NotAGitRepo
            | WorktreeFallbackCode::UnbornHead
            | WorktreeFallbackCode::DetachedHead
            | WorktreeFallbackCode::BranchConflict
            | WorktreeFallbackCode::PathConflict
            | WorktreeFallbackCode::GitError => Err(Error::Conflict(reason)),
        },
    }
}

/// Inspect a provisioned delegated worktree so the parent thread or a human
/// reviewer can examine its dirty state, diff stat, unified diff against
/// `base_sha`, and cleanup risks before merging or discarding.
pub async fn inspect_delegated_worktree(
    meta: &DelegatedWorktreeMeta,
    max_diff_bytes: usize,
) -> Result<DelegatedWorktreeInspection> {
    let wt_path = PathBuf::from(&meta.worktree_path);
    let exists = tokio::fs::metadata(&wt_path)
        .await
        .is_ok_and(|m| m.is_dir());
    if !exists {
        return Ok(DelegatedWorktreeInspection {
            meta: meta.clone(),
            exists: false,
            current_head: None,
            dirty: DelegatedWorktreeDirtySummary::default(),
            diff_stat: String::new(),
            diff_patch: String::new(),
            diff_truncated: false,
            removal_risks: Vec::new(),
        });
    }

    let wt_git = LocalGit::new(&wt_path);
    let current_head = wt_git.rev_parse("HEAD").await.ok();
    let dirty = probe_dirty_summary(&wt_git, &meta.base_sha).await;
    let mut diff_stat = wt_git
        .run_read(&["diff", "--stat", &meta.base_sha])
        .await
        .unwrap_or_default()
        .trim_end()
        .to_string();
    let mut raw_patch = wt_git
        .run_read(&["diff", &meta.base_sha])
        .await
        .unwrap_or_default();

    // Include untracked additions explicitly so a new untracked file alone
    // never yields an empty diff against `base_sha`.
    if dirty.untracked > 0 {
        let untracked_raw = wt_git
            .run_read(&["ls-files", "--others", "--exclude-standard", "-z"])
            .await
            .unwrap_or_default();
        let mut untracked_stat_lines = Vec::new();
        for rel in untracked_raw.split('\0').filter(|p| !p.is_empty()) {
            let full = wt_path.join(rel);
            let Ok(bytes) = tokio::fs::read(&full).await else {
                untracked_stat_lines.push(format!(" {rel} | (untracked, unreadable)"));
                continue;
            };
            if !raw_patch.is_empty() && !raw_patch.ends_with('\n') {
                raw_patch.push('\n');
            }
            if bytes.contains(&0) {
                untracked_stat_lines.push(format!(
                    " {rel} | Bin 0 -> {} bytes (untracked)",
                    bytes.len()
                ));
                raw_patch.push_str(&format!(
                    "diff --git a/{rel} b/{rel}\nnew file mode 100644\nBinary files /dev/null and b/{rel} differ\n"
                ));
            } else {
                let text = String::from_utf8_lossy(&bytes);
                let lines: Vec<&str> = text.lines().collect();
                let count = lines.len();
                untracked_stat_lines.push(format!(" {rel} | {count} + (untracked)"));
                raw_patch.push_str(&format!(
                    "diff --git a/{rel} b/{rel}\nnew file mode 100644\n--- /dev/null\n+++ b/{rel}\n"
                ));
                if count > 0 {
                    raw_patch.push_str(&format!("@@ -0,0 +1,{count} @@\n"));
                    for line in lines {
                        raw_patch.push('+');
                        raw_patch.push_str(line);
                        raw_patch.push('\n');
                    }
                }
            }
            if raw_patch.len() > max_diff_bytes.saturating_add(4096) {
                break;
            }
        }
        if !untracked_stat_lines.is_empty() {
            if !diff_stat.is_empty() {
                diff_stat.push('\n');
            }
            diff_stat.push_str(&untracked_stat_lines.join("\n"));
        }
    }

    let (patch_slice, diff_truncated) = truncate_utf8(&raw_patch, max_diff_bytes);

    let mut removal_risks = Vec::new();
    if dirty.staged_or_modified > 0 {
        removal_risks.push(format!(
            "{} uncommitted {}",
            dirty.staged_or_modified,
            if dirty.staged_or_modified == 1 {
                "change"
            } else {
                "changes"
            }
        ));
    }
    if dirty.untracked > 0 {
        removal_risks.push(format!(
            "{} untracked {}",
            dirty.untracked,
            if dirty.untracked == 1 {
                "file"
            } else {
                "files"
            }
        ));
    }
    if dirty.commits_ahead > 0 {
        let main_git = LocalGit::new(&meta.parent_repo);
        let merged = main_git
            .run_raw(&["merge-base", "--is-ancestor", &meta.branch, "HEAD"], &[])
            .await
            .is_ok_and(|(ok, _, _, _)| ok);
        if !merged {
            removal_risks.push(format!(
                "{} unmerged {} on {} ahead of {}",
                dirty.commits_ahead,
                if dirty.commits_ahead == 1 {
                    "commit"
                } else {
                    "commits"
                },
                meta.branch,
                &meta.base_sha[..meta.base_sha.len().min(8)]
            ));
        }
    }

    Ok(DelegatedWorktreeInspection {
        meta: meta.clone(),
        exists: true,
        current_head,
        dirty,
        diff_stat,
        diff_patch: patch_slice.to_string(),
        diff_truncated,
        removal_risks,
    })
}

/// Safely remove a delegated subagent's worktree (and optionally its branch).
///
/// When `force` is `false`, refuses with `Error::Conflict` if the worktree has
/// uncommitted changes, untracked files, or unmerged commits — preventing
/// silent loss of a subagent's work. When `delete_branch` is `true` and
/// `force` is `false`, uses `git branch -d` so an unmerged branch is kept
/// safely with `kept_branch_reason` populated; `force: true` uses `-D`.
pub async fn cleanup_delegated_worktree(
    meta: &DelegatedWorktreeMeta,
    force: bool,
    delete_branch: bool,
) -> Result<DelegatedWorktreeCleanup> {
    let main_git = LocalGit::new(&meta.parent_repo);
    let worktree_removed = match main_git
        .worktree_remove_safe(&meta.worktree_path, force)
        .await
    {
        Ok(_) => true,
        Err(Error::NotFound(_)) => false,
        Err(e) => return Err(e),
    };

    let mut branch_deleted = false;
    let mut kept_branch_reason = None;
    if delete_branch && main_git.branch_exists(&meta.branch).await {
        LocalGit::guard_ref(&meta.branch)?;
        let flag = if force { "-D" } else { "-d" };
        match main_git.run(&["branch", flag, "--", &meta.branch]).await {
            Ok(_) => branch_deleted = true,
            Err(e) if !force => {
                kept_branch_reason = Some(format!(
                    "kept branch '{}' because it has unmerged commits: {}",
                    meta.branch,
                    err_text(&e)
                ));
            }
            Err(e) => return Err(e),
        }
    }

    Ok(DelegatedWorktreeCleanup {
        worktree_removed,
        branch_deleted,
        kept_branch_reason,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn git_cmd(dir: &Path, args: &[&str]) -> String {
        let out = otto_git_cmd::test_git()
            .current_dir(dir)
            .env("GIT_TERMINAL_PROMPT", "0")
            .args(args)
            .output()
            .expect("spawn git");
        assert!(
            out.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).into_owned()
    }

    fn init_temp_repo() -> (tempfile::TempDir, PathBuf) {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let repo = root.join("repo");
        std::fs::create_dir(&repo).unwrap();
        git_cmd(&repo, &["init", "-q", "-b", "main"]);
        for (k, v) in [
            ("user.email", "otto@test.local"),
            ("user.name", "Otto Test"),
            ("commit.gpgsign", "false"),
        ] {
            git_cmd(&repo, &["config", k, v]);
        }
        std::fs::write(repo.join("README.md"), "hello\n").unwrap();
        std::fs::create_dir_all(repo.join("crates/app")).unwrap();
        std::fs::write(repo.join("crates/app/lib.rs"), "pub fn v() -> u32 { 1 }\n").unwrap();
        git_cmd(&repo, &["add", "."]);
        git_cmd(&repo, &["commit", "-qm", "initial commit"]);
        (tmp, repo)
    }

    #[test]
    fn delegated_branch_name_formats_short_id() {
        assert_eq!(
            delegated_branch_name("A1B2C3D4-E5F6-7890-ABCD"),
            "otto/subagent/a1b2c3d4-e5f"
        );
        assert_eq!(delegated_branch_name("sub_42"), "otto/subagent/sub_42");
        assert_eq!(delegated_branch_name("   ///   "), "otto/subagent/task");
    }

    #[tokio::test]
    async fn provision_delegated_worktree_creates_diffable_branch_and_applies_worktreeinclude() {
        let (_tmp, repo) = init_temp_repo();

        // Commit `.gitignore` BEFORE recording `base_sha` so the child worktree
        // inherits the ignore rule for `.env` in a hermetic git environment.
        std::fs::write(repo.join(".gitignore"), ".env\n").unwrap();
        git_cmd(&repo, &["add", ".gitignore"]);
        git_cmd(&repo, &["commit", "-qm", "ignore local env"]);
        let base_sha = git_cmd(&repo, &["rev-parse", "HEAD"]).trim().to_string();

        // Configure `.worktreeinclude` with a local ignored `.env` file to copy,
        // and leave uncommitted staged + unstaged edits in the parent checkout
        // so we prove provisioning isolates the child without disturbing parent edits.
        std::fs::write(repo.join(INCLUDE_FILE), ".env\n").unwrap();
        std::fs::write(repo.join(".env"), "LOCAL_SECRET=ok\n").unwrap();
        std::fs::write(repo.join("README.md"), "parent staged edit\n").unwrap();
        git_cmd(&repo, &["add", "README.md"]);
        std::fs::write(repo.join("README.md"), "parent unstaged edit on top\n").unwrap();

        let wt_root = repo.parent().unwrap().join("delegated");
        let mut spec = DelegatedWorktreeSpec::new(repo.join("crates/app"), "child-abc12345");
        spec.worktrees_root = Some(wt_root.clone());

        let provisioned = provision_delegated_worktree(&spec).await.unwrap();
        assert_eq!(provisioned.meta.branch, "otto/subagent/child-abc123");
        assert_eq!(provisioned.meta.base_sha, base_sha);
        assert_eq!(provisioned.meta.base_branch.as_deref(), Some("main"));
        assert_eq!(PathBuf::from(&provisioned.meta.parent_repo), repo);
        assert_eq!(provisioned.meta.relative_cwd.as_deref(), Some("crates/app"));
        assert_eq!(
            PathBuf::from(&provisioned.child_cwd),
            PathBuf::from(&provisioned.meta.worktree_path).join("crates/app")
        );
        assert_eq!(provisioned.prepared.copied, 1);
        assert_eq!(
            std::fs::read_to_string(Path::new(&provisioned.meta.worktree_path).join(".env"))
                .unwrap(),
            "LOCAL_SECRET=ok\n"
        );
        assert!(!provisioned.dirty.dirty);
        assert_eq!(provisioned.dirty.commits_ahead, 0);

        // Parent's staged & unstaged edits on README.md stay completely intact.
        assert_eq!(
            git_cmd(&repo, &["show", ":README.md"]),
            "parent staged edit\n"
        );
        assert_eq!(
            std::fs::read_to_string(repo.join("README.md")).unwrap(),
            "parent unstaged edit on top\n"
        );

        // Metadata round-trips cleanly for persistence in RuntimeSession::meta.
        let val = provisioned.meta.to_meta_value();
        assert_eq!(val["branch"], "otto/subagent/child-abc123");
        assert_eq!(val["base_sha"], base_sha);
        assert_eq!(
            DelegatedWorktreeMeta::from_meta_value(&val),
            Some(provisioned.meta.clone())
        );

        // Subagent edits and commits inside the isolated worktree without touching parent checkout.
        let wt_dir = PathBuf::from(&provisioned.meta.worktree_path);
        std::fs::write(
            wt_dir.join("crates/app/lib.rs"),
            "pub fn v() -> u32 { 2 }\n",
        )
        .unwrap();
        git_cmd(&wt_dir, &["add", "crates/app/lib.rs"]);
        git_cmd(&wt_dir, &["commit", "-qm", "bump version"]);
        // Also leave an untracked draft file so dirty inspection reports it.
        std::fs::write(wt_dir.join("notes.tmp"), "draft\n").unwrap();

        // Parent repo stayed completely untouched on `main` at `base_sha`.
        assert_eq!(
            std::fs::read_to_string(repo.join("crates/app/lib.rs")).unwrap(),
            "pub fn v() -> u32 { 1 }\n"
        );
        assert_eq!(git_cmd(&repo, &["rev-parse", "HEAD"]).trim(), base_sha);

        // Diff inspection shows the branch commit + diff against base_sha + untracked patch + risks.
        let inspected = inspect_delegated_worktree(&provisioned.meta, DEFAULT_INSPECT_DIFF_CAP)
            .await
            .unwrap();
        assert!(inspected.exists);
        assert!(inspected.dirty.dirty);
        assert_eq!(inspected.dirty.untracked, 1);
        assert_eq!(inspected.dirty.commits_ahead, 1);
        assert!(inspected
            .dirty
            .changed_files
            .contains(&"notes.tmp".to_string()));
        assert!(inspected.diff_stat.contains("crates/app/lib.rs"));
        assert!(inspected.diff_stat.contains("notes.tmp"));
        assert!(inspected.diff_patch.contains("-pub fn v() -> u32 { 1 }"));
        assert!(inspected.diff_patch.contains("+pub fn v() -> u32 { 2 }"));
        assert!(inspected.diff_patch.contains("+++ b/notes.tmp"));
        assert!(inspected.diff_patch.contains("+draft"));
        assert!(!inspected.diff_truncated);
        assert!(
            inspected.removal_risks.len() >= 2,
            "risks={:?}",
            inspected.removal_risks
        );

        // Non-forced cleanup refuses while dirty/unmerged.
        let refused = cleanup_delegated_worktree(&provisioned.meta, false, true).await;
        assert!(matches!(refused, Err(Error::Conflict(_))), "{refused:?}");

        // Forced discard removes both the worktree and branch cleanly.
        let cleaned = cleanup_delegated_worktree(&provisioned.meta, true, true)
            .await
            .unwrap();
        assert!(cleaned.worktree_removed);
        assert!(cleaned.branch_deleted);
        assert!(!wt_dir.exists());
        assert!(
            !LocalGit::new(&repo)
                .branch_exists(&provisioned.meta.branch)
                .await
        );
    }

    #[tokio::test]
    async fn inspect_delegated_worktree_includes_untracked_only_addition_in_bounded_patch() {
        let (_tmp, repo) = init_temp_repo();
        let wt_root = repo.parent().unwrap().join("delegated-untracked");
        let mut spec = DelegatedWorktreeSpec::new(&repo, "untracked-only");
        spec.worktrees_root = Some(wt_root);

        let provisioned = provision_delegated_worktree(&spec).await.unwrap();
        let wt_dir = PathBuf::from(&provisioned.meta.worktree_path);
        std::fs::write(
            wt_dir.join("new_module.rs"),
            "pub fn added() -> bool { true }\n",
        )
        .unwrap();

        let inspected = inspect_delegated_worktree(&provisioned.meta, DEFAULT_INSPECT_DIFF_CAP)
            .await
            .unwrap();
        assert!(inspected.exists);
        assert_eq!(inspected.dirty.untracked, 1);
        assert_eq!(inspected.dirty.staged_or_modified, 0);
        assert!(inspected.diff_stat.contains("new_module.rs"));
        assert!(inspected.diff_patch.contains("+++ b/new_module.rs"));
        assert!(inspected
            .diff_patch
            .contains("+pub fn added() -> bool { true }"));
    }

    #[tokio::test]
    async fn provision_delegated_worktree_falls_back_cleanly_on_non_git_and_detached_head() {
        // 1. Non-git directory -> NotAGitRepo fallback with clear explanation.
        let plain = tempfile::tempdir().unwrap();
        let outcome =
            try_provision_delegated_worktree(&DelegatedWorktreeSpec::new(plain.path(), "s1")).await;
        match outcome {
            DelegatedWorktreeOutcome::Fallback { code, reason, .. } => {
                assert_eq!(code, WorktreeFallbackCode::NotAGitRepo);
                assert!(reason.contains("not inside a git repository"), "{reason}");
            }
            other => panic!("expected NotAGitRepo fallback, got {other:?}"),
        }

        // 2. Unborn HEAD (empty git repo) -> UnbornHead fallback.
        let empty_tmp = tempfile::tempdir().unwrap();
        let empty_repo = empty_tmp.path().join("empty");
        std::fs::create_dir(&empty_repo).unwrap();
        git_cmd(&empty_repo, &["init", "-q", "-b", "main"]);
        let unborn =
            try_provision_delegated_worktree(&DelegatedWorktreeSpec::new(&empty_repo, "s2")).await;
        match unborn {
            DelegatedWorktreeOutcome::Fallback { code, reason, .. } => {
                assert_eq!(code, WorktreeFallbackCode::UnbornHead);
                assert!(reason.contains("unborn HEAD"), "{reason}");
            }
            other => panic!("expected UnbornHead fallback, got {other:?}"),
        }

        // 3. Detached HEAD -> DetachedHead fallback unless allow_detached_head is set.
        let (_tmp, repo) = init_temp_repo();
        let head = git_cmd(&repo, &["rev-parse", "HEAD"]).trim().to_string();
        git_cmd(&repo, &["checkout", "--detach", "-q", &head]);

        let detached =
            try_provision_delegated_worktree(&DelegatedWorktreeSpec::new(&repo, "s3")).await;
        match detached {
            DelegatedWorktreeOutcome::Fallback { code, reason, .. } => {
                assert_eq!(code, WorktreeFallbackCode::DetachedHead);
                assert!(reason.contains("detached HEAD"), "{reason}");
            }
            other => panic!("expected DetachedHead fallback, got {other:?}"),
        }

        // Explicitly allowing detached HEAD provisions cleanly from that SHA.
        let mut allowed = DelegatedWorktreeSpec::new(&repo, "s3");
        allowed.allow_detached_head = true;
        allowed.worktrees_root = Some(repo.parent().unwrap().join("wt-detached"));
        let ok = provision_delegated_worktree(&allowed).await.unwrap();
        assert_eq!(ok.meta.base_sha, head);
        assert_eq!(ok.meta.base_branch, None);
        assert_eq!(ok.meta.branch, "otto/subagent/s3");

        // Duplicate branch for the same session id returns BranchConflict.
        let dup = try_provision_delegated_worktree(&allowed).await;
        assert!(matches!(
            dup,
            DelegatedWorktreeOutcome::Fallback {
                code: WorktreeFallbackCode::BranchConflict,
                ..
            }
        ));
    }

    #[tokio::test]
    async fn clean_merged_delegated_worktree_cleans_up_without_force() {
        let (_tmp, repo) = init_temp_repo();
        let mut spec = DelegatedWorktreeSpec::new(&repo, "mergeable");
        spec.worktrees_root = Some(repo.parent().unwrap().join("wt-merge"));
        let wt = provision_delegated_worktree(&spec).await.unwrap();
        let wt_dir = PathBuf::from(&wt.meta.worktree_path);

        // Make a commit in the subagent worktree, then merge it into `main`.
        std::fs::write(wt_dir.join("feature.txt"), "done\n").unwrap();
        git_cmd(&wt_dir, &["add", "feature.txt"]);
        git_cmd(&wt_dir, &["commit", "-qm", "add feature"]);
        git_cmd(&repo, &["merge", "--ff-only", &wt.meta.branch]);

        // Now cleanup without force succeeds and deletes both worktree and merged branch.
        let cleaned = cleanup_delegated_worktree(&wt.meta, false, true)
            .await
            .unwrap();
        assert!(cleaned.worktree_removed);
        assert!(cleaned.branch_deleted);
        assert!(cleaned.kept_branch_reason.is_none());
        assert!(!wt_dir.exists());
    }

    #[tokio::test]
    async fn concurrent_provisioners_preserve_winners_worktree_sentinel_and_branch() {
        let (_tmp, repo) = init_temp_repo();
        let wt_root = repo.parent().unwrap().join("wt-race");
        let base_sha = git_cmd(&repo, &["rev-parse", "HEAD"]).trim().to_string();

        // Race two identical provisioners concurrently across several rounds so
        // both observe the destination absent before `git worktree add` runs.
        for round in 0..4 {
            let sid = format!("race-{round}");
            let mut spec_a = DelegatedWorktreeSpec::new(&repo, &sid);
            spec_a.worktrees_root = Some(wt_root.clone());
            let spec_b = spec_a.clone();

            let (out_a, out_b) = tokio::join!(
                try_provision_delegated_worktree(&spec_a),
                try_provision_delegated_worktree(&spec_b),
            );

            let (winner, loser_code) = match (out_a, out_b) {
                (
                    DelegatedWorktreeOutcome::Provisioned(w),
                    DelegatedWorktreeOutcome::Fallback { code, .. },
                )
                | (
                    DelegatedWorktreeOutcome::Fallback { code, .. },
                    DelegatedWorktreeOutcome::Provisioned(w),
                ) => (w, code),
                (a, b) => {
                    panic!("expected exactly one winner and one fallback, got ({a:?}, {b:?})")
                }
            };

            assert!(
                matches!(
                    loser_code,
                    WorktreeFallbackCode::BranchConflict
                        | WorktreeFallbackCode::PathConflict
                        | WorktreeFallbackCode::GitError
                ),
                "unexpected fallback code: {loser_code:?}"
            );

            // Winner's worktree and branch at base_sha must still exist untouched.
            let wt_dir = PathBuf::from(&winner.meta.worktree_path);
            assert!(
                wt_dir.is_dir(),
                "winner worktree was removed in round {round}"
            );
            let branch_ref = format!("refs/heads/{}", winner.meta.branch);
            let actual_sha = git_cmd(&repo, &["rev-parse", "--verify", &branch_ref])
                .trim()
                .to_string();
            assert_eq!(
                actual_sha, base_sha,
                "winner branch must remain at base_sha"
            );

            // Write a sentinel into the winning worktree and ensure a subsequent
            // competing provisioner targeting the same path/branch never removes it.
            let sentinel = wt_dir.join("winner.sentinel");
            std::fs::write(&sentinel, format!("owned-by-winner-{round}\n")).unwrap();
            let late = try_provision_delegated_worktree(&spec_a).await;
            assert!(matches!(late, DelegatedWorktreeOutcome::Fallback { .. }));
            assert_eq!(
                std::fs::read_to_string(&sentinel).unwrap(),
                format!("owned-by-winner-{round}\n")
            );
            assert_eq!(
                git_cmd(&repo, &["rev-parse", "--verify", &branch_ref]).trim(),
                base_sha
            );
        }
    }

    #[test]
    fn parses_copy_and_clone_sections() {
        let (copy, clone) = parse_include(
            "# local config\n.env\n.env.*\n\n[clone]\nnode_modules/\n[copy]\nconfig/local.json\n",
        );
        assert_eq!(copy, [".env", ".env.*", "config/local.json"]);
        assert_eq!(clone, ["node_modules/"]);
    }

    #[test]
    fn never_leaves_the_checkout() {
        assert!(inside(".env"));
        assert!(inside("node_modules/"));
        assert!(!inside("../secret"));
        assert!(!inside("/etc/passwd"));
        assert!(!inside("a/../../b"));
        assert!(!inside(""));
    }

    #[test]
    fn copies_within_the_cap_and_skips_links() {
        let (src, dest) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        std::fs::write(src.path().join(".env"), "A=1").unwrap();
        std::fs::create_dir_all(src.path().join("conf")).unwrap();
        std::fs::write(src.path().join("conf/x.json"), "{}").unwrap();
        std::os::unix::fs::symlink("/etc/hosts", src.path().join("conf/link")).unwrap();
        std::fs::create_dir_all(src.path().join("node_modules/pkg")).unwrap();
        std::fs::write(src.path().join("node_modules/pkg/index.js"), "x").unwrap();
        let got = place(
            src.path(),
            dest.path(),
            &[".env".into(), "conf/".into()],
            &["node_modules/".into()],
        );
        assert_eq!(got.copied, 2);
        assert_eq!(
            std::fs::read_to_string(dest.path().join(".env")).unwrap(),
            "A=1"
        );
        assert!(
            dest.path().join("conf/link").symlink_metadata().is_err(),
            "a link is not followed"
        );
        assert_eq!(got.cloned.len() + got.linked.len(), 1);
        assert_eq!(
            std::fs::read_to_string(dest.path().join("node_modules/pkg/index.js")).unwrap(),
            "x"
        );
        let mut budget = 1;
        let mut n = 0;
        let err = copy_tree(
            &src.path().join(".env"),
            &dest.path().join("again.env"),
            &mut budget,
            &mut n,
        )
        .unwrap_err();
        assert!(err.contains("copy limit"), "{err}");
    }

    /// A FIFO (or socket) in a copied folder is skipped: opening one to copy
    /// blocked the worktree's creation until something wrote to it.
    #[test]
    fn a_fifo_in_a_copied_folder_is_skipped_not_read() {
        let (src, dest) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        std::fs::create_dir_all(src.path().join("conf")).unwrap();
        let fifo = src.path().join("conf/pipe");
        assert!(std::process::Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .unwrap()
            .success());
        let (s, d) = (src.path().to_path_buf(), dest.path().to_path_buf());
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || tx.send(place(&s, &d, &["conf/".into()], &[])));
        let got = rx
            .recv_timeout(Duration::from_secs(5))
            .expect("copying a FIFO hung");
        assert_eq!((got.copied, got.skipped.len()), (0, 0), "{got:?}");
        assert!(dest.path().join("conf/pipe").symlink_metadata().is_err());
    }

    /// R1-038: a timed-out setup stops what its shell started, not only the
    /// shell (`sleep` here would otherwise run on and write its marker).
    #[tokio::test]
    async fn a_timed_out_setup_stops_its_whole_process_group() {
        let dir = tempfile::tempdir().unwrap();
        let r = run_setup_within(
            "slow",
            "sh -c 'sleep 0.5; touch left-running'; true",
            dir.path(),
            None,
            Duration::from_millis(200),
        )
        .await
        .unwrap();
        assert!(!r.ok);
        tokio::time::sleep(Duration::from_millis(700)).await;
        assert!(!dir.path().join("left-running").exists());
    }

    #[tokio::test]
    async fn setup_reports_failure_and_output() {
        let dir = tempfile::tempdir().unwrap();
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let ok = run_setup("hi", "echo ready", dir.path(), Some(tx))
            .await
            .unwrap();
        assert_eq!(
            rx.recv().await.as_deref(),
            Some("ready"),
            "the latest line streams"
        );
        assert!(ok.ok);
        assert!(ok.output.contains("ready"));
        let bad = run_setup("bad", "echo nope >&2; exit 3", dir.path(), None)
            .await
            .unwrap();
        assert!(!bad.ok);
        assert_eq!(bad.exit_code, Some(3));
        assert!(bad.output.contains("nope"));
    }

    #[tokio::test]
    async fn aborted_setup_kills_entire_process_group() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().to_path_buf();
        let handle = tokio::spawn(async move {
            let _ = run_setup_within(
                "cancel",
                "sh -c 'sleep 0.4; touch orphaned-marker'; true",
                &path,
                None,
                Duration::from_secs(10),
            )
            .await;
        });
        tokio::time::sleep(Duration::from_millis(120)).await;
        handle.abort();
        let _ = handle.await;
        tokio::time::sleep(Duration::from_millis(500)).await;
        assert!(
            !dir.path().join("orphaned-marker").exists(),
            "dropping/aborting setup must kill the whole process group"
        );
    }

    #[tokio::test]
    async fn setup_survives_non_utf8_output_lines() {
        let dir = tempfile::tempdir().unwrap();
        let r = run_setup(
            "bin",
            "printf '\\xff\\xfe bad\\nafter-binary\\n'",
            dir.path(),
            None,
        )
        .await
        .unwrap();
        assert!(r.ok);
        assert!(r.output.contains("after-binary"), "output={:?}", r.output);
    }
}
