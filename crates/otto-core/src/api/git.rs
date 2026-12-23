//! Git: accounts, repos, local ops; Git: local merge + conflict resolution; Git: pull requests.
//!
//! Split out of `api.rs` by area (re-exported from there, so every path is
//! still `otto_core::api::*`). Mirrored by `ui/src/lib/api/types/git.ts / git-merge.ts`.
use super::*;

// ---------------------------------------------------------------------------
// Git: accounts, repos, local ops
// ---------------------------------------------------------------------------

/// `POST /api/v1/git/accounts`
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateGitAccountReq {
    pub provider: GitProviderKind,
    pub label: String,
    pub username: String,
    /// Write-only; stored in Keychain.
    pub token: String,
    pub api_base_url: Option<String>,
    /// Namespace for remote-repo browsing: Bitbucket workspace, GitHub org,
    /// GitLab group. Optional.
    pub namespace: Option<String>,
    /// Optional user-entered token expiry (for providers that don't expose it,
    /// e.g. Bitbucket). Drives expiry notifications.
    #[serde(default)]
    pub token_expires_at: Option<DateTime<Utc>>,
}

/// `POST /api/v1/issue/accounts`
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateIssueAccountReq {
    pub provider: IssueProviderKind,
    pub label: String,
    pub email: String,
    pub base_url: String,
    /// Write-only; stored in Keychain.
    pub token: String,
    /// Optional user-entered token expiry. Drives expiry notifications.
    #[serde(default)]
    pub token_expires_at: Option<DateTime<Utc>>,
}

/// `PATCH /api/v1/git/accounts/{id}`
/// Any field present is updated; absent fields keep their current value.
/// `namespace` / `api_base_url`: empty string clears to NULL, non-empty sets, absent keeps.
/// `token`: non-empty rotates the Keychain secret; empty/absent keeps the existing secret.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpdateGitAccountReq {
    pub label: Option<String>,
    pub username: Option<String>,
    /// Empty string → clear to NULL; non-empty → set; absent (None) → keep current.
    pub namespace: Option<String>,
    /// Empty string → clear to NULL; non-empty → set; absent (None) → keep current.
    pub api_base_url: Option<String>,
    /// Non-empty → rotate Keychain secret; empty/absent → keep existing.
    pub token: Option<String>,
    /// Tri-state token expiry: absent → keep current, `null` → clear it, a
    /// timestamp → set it (EC-04: a plain `Option` read `null` as "keep", so a
    /// rotated, non-expiring token kept showing "expired" forever).
    #[serde(
        default,
        deserialize_with = "de_double_option",
        skip_serializing_if = "Option::is_none"
    )]
    pub token_expires_at: Option<Option<DateTime<Utc>>>,
}

/// `PATCH /api/v1/issue/accounts/{id}`
/// Any field present is updated; absent fields keep their current value.
/// `token`: non-empty rotates the Keychain secret; empty/absent keeps the existing secret.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpdateIssueAccountReq {
    pub label: Option<String>,
    pub email: Option<String>,
    pub base_url: Option<String>,
    /// Non-empty → rotate Keychain secret; empty/absent → keep existing.
    pub token: Option<String>,
    /// Tri-state user-entered token expiry: absent → keep current, `null` →
    /// clear it, a timestamp → set it. (A plain `Option` read `null` as "keep",
    /// so the "Token expired" chip could never be cleared.)
    #[serde(
        default,
        deserialize_with = "de_double_option",
        skip_serializing_if = "Option::is_none"
    )]
    pub token_expires_at: Option<Option<DateTime<Utc>>>,
}

/// `POST /api/v1/workspaces/{id}/repos` — register existing path or clone.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AddRepoReq {
    /// Existing local path to register; mutually exclusive with `clone_url`.
    pub path: Option<String>,
    /// Remote URL to clone into the workspace directory.
    pub clone_url: Option<String>,
    pub name: Option<String>,
    pub git_account_id: Option<Id>,
    /// Optional parent directory to clone INTO (the repo lands at
    /// `<clone_dir>/<name>`). A leading `~` is expanded. Defaults to the
    /// workspace `root_path` when absent. Only meaningful with `clone_url`.
    #[serde(default)]
    pub clone_dir: Option<String>,
}

/// `PATCH /api/v1/repos/{id}` — (re)bind a registered repo to a hosting
/// account. Registration resolves the account once, so a repo added before its
/// account existed needs this to reach a provider at all.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct UpdateRepoReq {
    /// Account to bind; `null` unbinds (ssh-agent remotes need no account).
    #[serde(default)]
    pub git_account_id: Option<Id>,
}

/// One changed file in `GET /repos/{id}/status`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FileChange {
    pub path: String,
    pub orig_path: Option<String>,
    /// "modified" | "added" | "deleted" | "renamed" | "untracked" | "conflicted"
    pub kind: String,
    pub staged: bool,
    pub unstaged: bool,
    /// Git's two status letters, index then worktree (`git status
    /// --porcelain=v2`: "AM", ".T" for a type change, "UD" deleted by them…).
    /// Absent for untracked files and older daemons.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub xy: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct RepoStatusResp {
    pub branch: String,
    pub upstream: Option<String>,
    pub ahead: u32,
    pub behind: u32,
    pub changes: Vec<FileChange>,
    /// Multi-step git operation currently in progress in this worktree:
    /// "merge" | "rebase" | "cherry_pick" | "revert" — detected from the git
    /// dir's state files (MERGE_HEAD, rebase-merge/, CHERRY_PICK_HEAD, …).
    /// `None` when no operation is underway. Conflicted files can still exist
    /// with `None` (e.g. a conflicting `stash pop` leaves no state file).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub op_in_progress: Option<String>,
    /// Total untracked paths git reported. Present only when the untracked
    /// rows in `changes` were capped (`untracked_truncated`), so a client can
    /// say "N more untracked" — a non-ignored build dir must not ship 200k rows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub untracked_total: Option<u32>,
    /// True when `changes` holds only the first `UNTRACKED_ROW_CAP` untracked
    /// rows (tracked/staged/conflicted rows are never capped).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub untracked_truncated: bool,
    /// Set on a WRITE's answer when the write succeeded but the status read
    /// after it failed: the other fields are empty, not the repo's state —
    /// keep the last status and re-read it. Absent otherwise.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status_error: Option<String>,
    /// On a discard's answer: the stash sha holding what was discarded
    /// (`POST /stash {op:"apply", sha}` undoes it). Absent otherwise.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backup_stash: Option<String>,
    /// Changed files on disk over 5 MiB, path → bytes (G-096): warned while
    /// they can still be left out, before a commit holds them. Only the
    /// first 2,000 changes are measured. Absent when there are none.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub large_files: std::collections::BTreeMap<String, u64>,
}

/// `POST /repos/{id}/reset` (G-163): the status after the reset plus what
/// its Undo needs — the HEAD before it and the recovery stash a hard reset
/// saved the uncommitted changes to.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ResetResp {
    pub status: RepoStatusResp,
    pub old_head: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backup: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BranchInfo {
    pub name: String,
    pub is_current: bool,
    pub upstream: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CommitInfo {
    pub sha: String,
    pub short_sha: String,
    pub author: String,
    pub date: DateTime<Utc>,
    pub subject: String,
    #[serde(default)]
    pub parents: Vec<String>,
    #[serde(default)]
    pub refs: Vec<String>,
}

/// One commit's full record (`GET /repos/{id}/commits/{sha}`): the list rows
/// (`CommitInfo`) carry only the subject.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CommitDetail {
    pub sha: String,
    pub subject: String,
    /// The message after the subject line and its blank separator ("" if none).
    pub body: String,
    pub author_name: String,
    pub author_email: String,
    pub author_date: DateTime<Utc>,
    pub committer_name: String,
    pub committer_email: String,
    pub committer_date: DateTime<Utc>,
    pub parents: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RefBranch {
    pub name: String,
    pub is_current: bool,
    pub upstream: Option<String>,
    /// A local branch's configured upstream no longer exists (deleted on the
    /// remote and pruned, typically after its PR merged): `ahead`/`behind`
    /// are then 0 without meaning "in sync". Omitted when false.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub upstream_gone: bool,
    pub remote: bool,
    /// Commits relative to this local branch's upstream (zero without a live
    /// upstream, and for remote refs). Computed without checking out the branch.
    #[serde(default)]
    pub ahead: u32,
    #[serde(default)]
    pub behind: u32,
    /// True when this branch's tip is already contained in the repo's cleanup
    /// base branch (`git merge-base --is-ancestor`, surfaced as a bulk
    /// `git branch --merged <base>`). A hint that the branch is safe to delete;
    /// the base branch itself is never flagged. Defaults false for older
    /// clients / responses that predate the field.
    #[serde(default)]
    pub merged_into_base: bool,
    /// Every integration branch (the cleanup base plus `develop` / `main` /
    /// `master` when present, local else `origin/`) whose history already holds
    /// this tip — so a git-flow repo shows a release "in develop" even while
    /// the base (`main`) doesn't hold it yet. Integration branches and their
    /// remote twins are never listed. Empty for older responses.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub merged_into: Vec<String>,
    /// Full sha this branch points at. Lets a client locate the branch in the
    /// graph WITHOUT the tip having to be in the loaded page of history — the
    /// tip of a long-dormant branch is exactly the one that isn't. Empty for
    /// responses that predate the field.
    #[serde(default)]
    pub sha: String,
    /// Commit time of a local branch's tip (unix seconds): sorts branches by
    /// recent work and shows their age (G-191). 0 for remote refs and older
    /// responses.
    #[serde(default)]
    pub tip_time: i64,
    /// Author of a local branch's tip commit. Empty for remote refs and older
    /// responses.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub tip_author: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RefTag {
    pub name: String,
    /// Full sha of the COMMIT the tag resolves to — an annotated tag is
    /// dereferenced (`%(*objectname)`), so this is never the tag object's own
    /// sha and always matches a commit in `git log`. Empty for responses that
    /// predate the field.
    #[serde(default)]
    pub sha: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RefsResp {
    pub local: Vec<RefBranch>,
    pub remote: Vec<RefBranch>,
    pub tags: Vec<RefTag>,
    /// The base branch that `merged_into_base` was computed against (the per-repo
    /// `cleanup_base_branch` override, else the detected default branch). `None`
    /// when the repo has no resolvable base (e.g. no branches yet) — then no
    /// branch is flagged merged.
    #[serde(default)]
    pub base_branch: Option<String>,
}

/// GET/PUT `/repos/{id}/cleanup-base` — the per-repo base branch used for the
/// "safe to delete (merged)" branch indicators. `base_branch` is the stored
/// override (`None` = follow the detected default); `resolved` is what it
/// currently resolves to (override if valid, else the detected default).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CleanupBaseResp {
    pub base_branch: Option<String>,
    pub resolved: Option<String>,
}

/// PUT `/repos/{id}/cleanup-base` body. A `None`/empty `base_branch` clears the
/// override so the repo follows its detected default branch again.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SetCleanupBaseReq {
    #[serde(default)]
    pub base_branch: Option<String>,
}

/// One entry from `git stash list`. Read-only; surfaced in the graph's STASHES
/// sidebar section and rendered as a dashed node in the commit graph when the
/// stash commit happens to be present in the (`--all`) log. `parents` are
/// `[base, index, (untracked)]` — the helper commits the frontend de-emphasises.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StashInfo {
    /// N in `stash@{N}` (0 = most recent).
    pub index: u32,
    /// Reflog selector, e.g. "stash@{0}".
    #[serde(rename = "ref")]
    pub r#ref: String,
    /// Full SHA of the stash (WIP) commit.
    pub sha: String,
    /// Parent SHAs: `[base, index, (untracked)]`.
    #[serde(default)]
    pub parents: Vec<String>,
    /// Author date, ISO 8601 (the frontend formats it).
    pub date: String,
    /// Reflog subject, e.g. "On main: my WIP work".
    pub message: String,
    /// Branch the stash was created on, parsed from the message (if present).
    pub branch: Option<String>,
    /// Files the stash touches (tracked + untracked). Filled by
    /// `GET /repos/{id}/stashes` only; `None` when not counted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub files: Option<u32>,
}

/// One file inside a stash (`GET /repos/{id}/stashes/{sha}`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StashFile {
    pub path: String,
    /// `added` | `modified` | `deleted` | `renamed` | `untracked` | other git letter.
    pub status: String,
    /// Line counts (`None` for binary files).
    pub additions: Option<u32>,
    pub deletions: Option<u32>,
}

/// A stash's content: its files plus the unified patch (tracked changes vs
/// the stash's base, then untracked files as additions).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StashDetail {
    pub sha: String,
    pub files: Vec<StashFile>,
    /// Unified diff text, capped; `truncated` says the cap was hit.
    pub patch: String,
    pub truncated: bool,
}

/// One branch to delete in `POST /repos/{id}/branches/delete`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BranchDeleteItem {
    /// Local branch name (also the remote branch name when `remote_branch`
    /// is absent).
    pub name: String,
    /// Delete the local branch (default true).
    #[serde(default)]
    pub local: Option<bool>,
    /// Also delete a branch on this remote (outward-facing).
    #[serde(default)]
    pub remote: Option<String>,
    /// The branch name on `remote` when it differs from `name`.
    #[serde(default)]
    pub remote_branch: Option<String>,
    /// `-D`: drop an unmerged local branch. Without it git's safe `-d` runs.
    #[serde(default)]
    pub force: Option<bool>,
}

/// Per-branch outcome of a bulk delete. Items run in order; one failure
/// never stops the rest.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BranchDeleteResult {
    pub name: String,
    pub remote: Option<String>,
    pub local_deleted: bool,
    pub remote_deleted: bool,
    /// Why (part of) this item failed or was skipped.
    pub error: Option<String>,
    /// The local delete was refused because the branch isn't fully merged;
    /// retry with `force` after the user agrees to drop those commits.
    #[serde(default)]
    pub needs_force: bool,
    /// The deleted local branch's tip: recreating it there undoes the delete.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tip: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BranchDeleteResp {
    pub results: Vec<BranchDeleteResult>,
    pub status: RepoStatusResp,
}

/// One entry from `git worktree list --porcelain`. Surfaced in the graph's
/// WORKTREES sidebar section so agent-created worktrees (swarm, Run-with-Otto,
/// goal loops, manual `git worktree add`) are visible and reapable from the UI.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct WorktreeInfo {
    /// Absolute path of the worktree.
    pub path: String,
    /// HEAD commit SHA ("" for a bare entry).
    #[serde(default)]
    pub head: String,
    /// Checked-out branch (short name); None when detached.
    pub branch: Option<String>,
    /// True for the main worktree (the repo itself) — never removable.
    pub is_main: bool,
    /// True when locked (`git worktree lock`).
    #[serde(default)]
    pub locked: bool,
    /// Lock reason, when one was recorded.
    pub lock_reason: Option<String>,
    /// True when git considers the entry stale (its directory is gone) —
    /// removable via `worktree prune` rather than `worktree remove`.
    #[serde(default)]
    pub prunable: bool,
    /// True when the worktree has uncommitted changes (best-effort; false when
    /// the check fails or the entry is prunable).
    #[serde(default)]
    pub dirty: bool,
    /// Whether the bounded status probe succeeded; unknown is never force-safe.
    #[serde(default)]
    pub dirty_known: bool,
    /// Tracked files with staged or unstaged changes (valid when `dirty_known`).
    #[serde(default)]
    pub changes: u32,
    /// Untracked (not ignored) files (valid when `dirty_known`).
    #[serde(default)]
    pub untracked: u32,
    /// The checked-out branch's upstream (`origin/feat`), when one is set.
    #[serde(default)]
    pub upstream: Option<String>,
    /// Commits ahead of / behind the upstream (0 without a live upstream).
    #[serde(default)]
    pub ahead: u32,
    #[serde(default)]
    pub behind: u32,
    /// An upstream is configured but its remote-tracking ref is gone.
    #[serde(default)]
    pub upstream_gone: bool,
    /// The branch exists on a remote (live upstream, or a same-named
    /// `refs/remotes/<remote>/<branch>`).
    #[serde(default)]
    pub on_remote: bool,
    /// The default branch the `unmerged` count compares against.
    #[serde(default)]
    pub base: Option<String>,
    /// Commits on this worktree's HEAD that `base` doesn't have. `None` when
    /// unknown (no base, prunable entry, or the count failed).
    #[serde(default)]
    pub unmerged: Option<u32>,
    /// Commits on this HEAD that exist nowhere else: not on any remote and
    /// not in `base` (for a detached HEAD: on no branch either, so removal
    /// orphans them). `None` when unknown.
    #[serde(default)]
    pub unpushed: Option<u32>,
    /// Plain-language reasons a removal needs explicit force (uncommitted
    /// changes, untracked files, unpushed commits, lock, unknown status…).
    /// Empty = a plain remove is safe.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub risks: Vec<String>,
}

/// One entry from `git submodule status`, enriched with `.gitmodules` config.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SubmoduleInfo {
    /// Path relative to the repo root (also the display name).
    pub path: String,
    /// Recorded/checked-out commit SHA (gitlink).
    pub sha: String,
    /// "ok" | "uninitialized" (-) | "modified" (+ checked-out ≠ recorded) |
    /// "conflict" (U merge conflicts).
    pub state: String,
    /// `git describe` output for the checked-out commit, when git printed one.
    pub describe: Option<String>,
    /// Remote URL from `.gitmodules` (if configured).
    pub url: Option<String>,
    /// Tracking branch from `.gitmodules` (if configured).
    pub branch: Option<String>,
}

/// One line origin in a diff hunk: "context" | "add" | "del".
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LineOrigin {
    Context,
    Add,
    Del,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiffLine {
    pub origin: LineOrigin,
    pub content: String,
    pub old_line: Option<u32>,
    pub new_line: Option<u32>,
    /// This line's ending, set only on a removed line and the added line
    /// paired with it when their endings differ (a CRLF↔LF conversion would
    /// otherwise read as identical lines removed and re-added).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub eol: Option<Eol>,
}

/// A line ending (`DiffLine.eol`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Eol {
    Crlf,
    Lf,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Hunk {
    pub header: String,
    pub lines: Vec<DiffLine>,
}

/// How a file changed — git's `A/D/M/R/C/T` status letters.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FileChangeStatus {
    Added,
    Deleted,
    Modified,
    Renamed,
    Copied,
    /// File type changed (regular file ↔ symlink ↔ submodule).
    Typechange,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FileDiff {
    /// SHA-256 of the byte-exact file diff; required by hunk mutations.
    #[serde(default)]
    pub fingerprint: String,
    pub path: String,
    pub old_path: Option<String>,
    pub is_binary: bool,
    pub hunks: Vec<Hunk>,
    /// True when the file diff hit the server's per-file cap (rendered text >
    /// 200 KB or > 5,000 lines): `hunks` is empty, counts are kept.
    #[serde(default)]
    pub too_large: Option<bool>,
    /// True when `hunks` was left out (summary mode, per-file cap or the
    /// whole-response budget) — fetch them with `?path=`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hunks_omitted: Option<bool>,
    /// Number of added lines (populated by the diff parser; `None` for binary).
    #[serde(default)]
    pub added: Option<u32>,
    /// Number of deleted lines (populated by the diff parser; `None` for binary).
    #[serde(default)]
    pub deleted: Option<u32>,
    /// A/D/M/R/C/T. `None` only where the source can't tell (provider diffs
    /// without headers).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<FileChangeStatus>,
    /// Detected language hint (e.g. "rust", "typescript").
    #[serde(default)]
    pub language: Option<String>,
}

/// `GET /repos/{id}/diff?target=worktree|staged|commit:<sha>|range:<a>..<b>|range:<a>...<b>`
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct DiffResp {
    pub files: Vec<FileDiff>,
    /// The whole-response budget was hit; later files carry `hunks_omitted`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub truncated: Option<bool>,
    /// Σ `files[].added` / `files[].deleted` (binary files count 0).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total_added: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total_deleted: Option<u64>,
    /// `true` when git skipped rename detection (more files than the
    /// `-l1000` limit): some renames are reported as a delete + an add.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub renames_incomplete: Option<bool>,
    /// Set only on a PR diff asked for with `ignore_whitespace=true`: `true`
    /// when whitespace-only changes were left out, `false` when the forge
    /// cannot do that (GitHub, GitLab) and this is the normal diff.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub whitespace_ignored: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StagePathsReq {
    pub paths: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CommitReq {
    pub message: String,
    #[serde(default)]
    pub amend: bool,
    /// `true` → `-S`, `false` → `--no-gpg-sign`, absent → repo config
    /// (`commit.gpgsign`). Lets the composer's Sign toggle override the repo
    /// default per commit without writing config.
    #[serde(default)]
    pub sign: Option<bool>,
    /// Commit even though the staged changes hold a potential secret (the
    /// person chose "Commit anyway"); absent, that is a 409 (G-007).
    #[serde(default)]
    pub allow_secrets: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CheckoutReq {
    pub branch: String,
    #[serde(default)]
    pub create: bool,
    /// Wrap the switch in stash -u → checkout → pop when the tree is dirty.
    /// Nothing is ever pulled or merged — that is `POST /pull`.
    #[serde(default)]
    pub auto_stash: bool,
}

// ---------------------------------------------------------------------------
// Git: local merge + conflict resolution (#4)
// ---------------------------------------------------------------------------

/// Strategy for a local branch merge.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LocalMergeStrategy {
    /// `git merge --no-ff` — always create a merge commit.
    MergeCommit,
    /// `git merge` — fast-forward when possible, otherwise a merge commit.
    Ff,
    /// `git merge --ff-only` — fail (no write) when not fast-forwardable.
    FfOnly,
    /// `git merge --squash` — stage the merge as a single commit (no merge parent).
    Squash,
}

pub(super) fn default_local_merge_strategy() -> LocalMergeStrategy {
    LocalMergeStrategy::MergeCommit
}

/// `POST /repos/{id}/merge` — merge `source` into `target` (target is checked
/// out first). Never auto-resolves conflicts.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MergeBranchReq {
    pub source: String,
    pub target: String,
    #[serde(default = "default_local_merge_strategy")]
    pub strategy: LocalMergeStrategy,
    /// When true and the working tree is dirty, auto-stash before the merge and
    /// pop the stash afterwards (stash → merge → pop). When false, a dirty tree
    /// is refused. Default false.
    #[serde(default)]
    pub auto_stash: bool,
}

/// `POST /repos/{id}/merge/preview` — dry-run a merge of `source` into `target`
/// using `git merge-tree` (writes only to the object DB; the working tree and
/// index are NOT touched). Lets the UI warn about conflicts BEFORE starting.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MergePreviewReq {
    pub source: String,
    pub target: String,
    /// Merge base to use instead of the computed one: `<sha>^` with
    /// `source = <sha>` predicts a cherry-pick of that commit (G-164).
    #[serde(default)]
    pub base: Option<String>,
}

/// Result of a merge dry-run.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MergePreview {
    /// True if merging would produce conflicts.
    pub conflicts: bool,
    /// Files that would conflict (best-effort; from `merge-tree --name-only`).
    #[serde(default)]
    pub conflicted_files: Vec<String>,
    /// True if the merge would be a no-op (source already in target).
    #[serde(default)]
    pub up_to_date: bool,
    /// Set when the dry-run could not tell (git's reason): `conflicts: false`
    /// then means "unknown", never "merges cleanly". Absent otherwise.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unknown: Option<String>,
}

/// Outcome of a local merge or merge-completion. Conflicts are a NORMAL 200
/// result (`status == "conflicts"`), not an error, so the resolver can read the
/// conflicted-file list.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MergeResult {
    /// "merged" | "conflicts" | "up_to_date" | "paused"
    pub status: String,
    /// New HEAD sha when merged; None for conflicts / up_to_date.
    pub commit: Option<String>,
    #[serde(default)]
    pub conflicted_files: Vec<String>,
    /// Fresh repo status after the operation.
    pub repo_status: RepoStatusResp,
    /// Optional human-readable note (e.g. auto-stash outcome) for the UI to
    /// surface as a toast. None for the common case.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// `GET /repos/{id}/merge/status`
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MergeConflictStatus {
    /// True when ANY resolvable operation is underway or conflicted files
    /// exist — the signal for "the resolver has work to do". (Historically
    /// merge-only; now also rebase/cherry-pick/revert and a conflicted
    /// stash-pop, so those stopped being invisible dead ends.)
    pub merging: bool,
    /// Which operation: "merge" | "rebase" | "cherry_pick" | "revert", or
    /// `None` for conflicts with no state file (stash pop / squash).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub op: Option<String>,
    /// Best-effort label of the incoming (theirs) side: the branch merged in,
    /// or the branch a rebase replays.
    pub source: Option<String>,
    /// Label of the ours side when it isn't the checked-out branch: what a
    /// rebase replays onto (HEAD is detached then).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ours: Option<String>,
    #[serde(default)]
    pub conflicted_files: Vec<String>,
    /// Where a paused rebase is (G-253); absent for other operations.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub step: Option<OpStep>,
}

/// A paused rebase's position: commit `index` of `total` (commit commands
/// only; `exec` / `break` lines are not counted) and why it stopped.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct OpStep {
    pub index: u32,
    pub total: u32,
    /// The commit being replayed, when git recorded it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subject: Option<String>,
    /// "conflict" | "edit" (a planned `edit` stop) | "stop" (break, exec, …).
    pub reason: String,
}

/// One segment of a conflicted file: either shared context or a conflict region
/// with both sides (and the merge base when diff3 data is available).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ConflictSegment {
    Context {
        lines: Vec<String>,
    },
    Conflict {
        ours: Vec<String>,
        theirs: Vec<String>,
        #[serde(default)]
        base: Vec<String>,
    },
}

/// `GET /repos/{id}/conflict?path=<p>` — a conflicted file split into segments
/// so the client can render each conflict and deterministically rebuild the file.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConflictFile {
    #[serde(default)]
    pub ours_present: bool,
    #[serde(default)]
    pub theirs_present: bool,
    #[serde(default)]
    pub worktree_present: bool,
    #[serde(default)]
    pub trailing_newline: bool,
    pub path: String,
    pub is_binary: bool,
    pub segments: Vec<ConflictSegment>,
    /// The three sides as git's index holds them (stage 1 base, 2 ours,
    /// 3 theirs), independent of the markers in the working file (G-254).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stages: Option<ConflictStages>,
}

/// One conflicted path's index stages as text. A side is `None` when that
/// stage is absent (added/deleted on one side), binary or over 1 MiB.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct ConflictStages {
    pub base: Option<String>,
    pub ours: Option<String>,
    pub theirs: Option<String>,
}

/// `POST /repos/{id}/conflict/resolve` — resolve one conflicted file and stage
/// it: either write `content` (the fully-rebuilt file, markers removed), or
/// take a whole side with `side: "ours" | "theirs"` (`git checkout --ours/
/// --theirs` + `add`; `content` is ignored then).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ResolveConflictReq {
    pub path: String,
    #[serde(default)]
    pub content: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub side: Option<String>,
}

/// `POST /repos/{id}/merge/commit` — finish an in-progress merge.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MergeCommitReq {
    /// Commit message; when omitted, the prepared MERGE_MSG / `--no-edit` is used.
    #[serde(default)]
    pub message: Option<String>,
}

// ---------------------------------------------------------------------------
// Git: pull requests
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PrState {
    Open,
    Merged,
    Declined,
    All,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PrSummary {
    /// Provider-native id used in follow-up calls (number for GH/GL, id for BB).
    pub number: u64,
    pub title: String,
    pub author: String,
    pub state: PrState,
    pub source_branch: String,
    pub target_branch: String,
    pub updated_at: DateTime<Utc>,
    /// When the PR was opened (absent when the provider omits it). Feeds the
    /// PR list's "newest" sort and the timeline's "opened" event.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_at: Option<DateTime<Utc>>,
    pub url: String,
    /// True if this is a draft PR.
    #[serde(default)]
    pub draft: Option<bool>,
    /// Simplified CI/check status: "passing" | "failing" | "pending" | "unknown".
    #[serde(default)]
    pub ci_status: Option<String>,
    /// Labels on the PR (empty when provider doesn't expose them).
    #[serde(default)]
    pub labels: Vec<String>,
    /// Warnings from PR creation (e.g. a reviewer request that failed after the
    /// PR was opened). Only ever populated on the create response; empty (and
    /// omitted from JSON) everywhere else.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reviewer_warnings: Vec<String>,
    /// The source branch's head commit as the provider reports it (Bitbucket
    /// abbreviates it). Opaque: clients pass it back as the PR diff's `rev=`
    /// so a push re-keys the diff memo instead of serving the old diff.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub head_sha: Option<String>,
    /// The PR's author is the forge account the request was made with —
    /// compared by the forge's stable user id, never a display name. False
    /// when that identity could not be looked up.
    #[serde(default)]
    pub is_mine: bool,
    /// The PR asks that same account for a review it has not given yet
    /// (GitHub `requested_reviewers`; Bitbucket a REVIEWER participant with no
    /// verdict; GitLab a listed reviewer) — the PR list's "Needs you". From
    /// the list call itself: no extra request.
    #[serde(default)]
    pub asks_me: bool,
    /// The review verdict, from what the provider's list call returns
    /// (GitHub: one GraphQL read per page). Absent when nobody reviews it or
    /// the provider says nothing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub review: Option<PrReviewSummary>,
}

/// A PR row's review verdict: changes requested beats approvals, approvals
/// beat a pending request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrReviewSummary {
    /// `approved` | `changes_requested` | `waiting`.
    pub status: String,
    /// Reviewers whose latest verdict is an approval.
    pub approvals: u32,
}

impl PrReviewSummary {
    /// `None` when there is no verdict and no reviewer is waited on.
    pub fn from_counts(changes_requested: bool, approvals: u32, waiting: bool) -> Option<Self> {
        let status = if changes_requested {
            "changes_requested"
        } else if approvals > 0 {
            "approved"
        } else if waiting {
            "waiting"
        } else {
            return None;
        };
        Some(Self {
            status: status.into(),
            approvals,
        })
    }
}

/// One page of `GET /repos/{id}/prs`. `has_more` is the provider's own
/// next-page signal (never `items.len() == per_page`, which lies on a full last
/// page); `page`/`per_page` echo the CLAMPED request so a client can build the
/// next call without re-deriving the bounds.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PrListResp {
    pub items: Vec<PrSummary>,
    pub has_more: bool,
    pub page: u32,
    pub per_page: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PrComment {
    pub id: String,
    pub author: String,
    pub body: String,
    /// File path + line for inline comments; None for general comments.
    pub path: Option<String>,
    pub line: Option<u32>,
    pub created_at: DateTime<Utc>,
    pub replies: Vec<PrComment>,
    /// Thread resolution status (meaningful on thread heads only; replies
    /// inherit the head's state and default to `false`).
    #[serde(default)]
    pub resolved: bool,
    /// Provider id to pass to the resolve/unresolve endpoint. Bitbucket: the
    /// top-level comment id; GitLab: the discussion id; GitHub: the GraphQL
    /// review-thread node id (NOT the REST comment id). None on replies and
    /// on non-resolvable comments.
    #[serde(default)]
    pub thread_id: Option<String>,
    /// Which side of the diff `line` counts on — `old` for a comment on a
    /// deleted line, `new` (or absent) otherwise. Lets the UI render the
    /// comment under exactly one row instead of every row whose old OR new
    /// number happens to match.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub side: Option<PrCommentSide>,
    /// The forge no longer maps the comment onto the current diff (GitHub
    /// `line: null`, GitLab/Bitbucket outdated positions). `line` then holds
    /// the original line; the UI lists it under "File comments" with an
    /// "outdated" chip rather than pinning it to an unrelated row.
    #[serde(default)]
    pub outdated: bool,
    /// The comment's author is the forge account the request was made with
    /// (stable id match), so `PATCH`/`DELETE …/comments/{id}` may act on it.
    /// Always false for a GitHub review summary (`review_state` set).
    #[serde(default)]
    pub can_edit: bool,
    /// Set when this general comment is a GitHub review's summary body:
    /// `approved` | `changes_requested` | `commented` | `dismissed`. Its `id`
    /// is `review-<id>`; a reply to it is posted as a quoting comment.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub review_state: Option<String>,
    /// Id of the comment this reply answers, when the forge threads replies
    /// to replies (Bitbucket). A deep chain is flattened under its root, so
    /// this keeps who answered whom. None on thread heads.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub in_reply_to: Option<String>,
    /// Reactions on this comment, one row per kind present (GitHub reactions,
    /// GitLab award emoji). Empty on Bitbucket, which has none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reactions: Vec<PrReaction>,
    /// `PUT/DELETE …/comments/{id}/reactions/{key}` works on this comment:
    /// false on Bitbucket and on a GitHub review summary (`review-<id>`).
    #[serde(default)]
    pub can_react: bool,
}

/// The reaction kinds Otto exposes — the set GitHub and GitLab share.
/// GitHub content `+1`/`-1`/`laugh`/`hooray`/…; GitLab award names
/// `thumbsup`/`thumbsdown`/`laughing`/`tada`/….
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReactionKey {
    ThumbsUp,
    ThumbsDown,
    Laugh,
    Hooray,
    Confused,
    Heart,
    Rocket,
    Eyes,
}

impl ReactionKey {
    /// Every key, in the order the UI lists them.
    pub const ALL: [ReactionKey; 8] = [
        Self::ThumbsUp,
        Self::ThumbsDown,
        Self::Laugh,
        Self::Hooray,
        Self::Confused,
        Self::Heart,
        Self::Rocket,
        Self::Eyes,
    ];

    /// The wire name (`thumbs_up`, …) — the serde spelling.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ThumbsUp => "thumbs_up",
            Self::ThumbsDown => "thumbs_down",
            Self::Laugh => "laugh",
            Self::Hooray => "hooray",
            Self::Confused => "confused",
            Self::Heart => "heart",
            Self::Rocket => "rocket",
            Self::Eyes => "eyes",
        }
    }

    /// The key a wire name names; `None` for anything else.
    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|k| k.as_str() == s)
    }
}

/// One reaction kind on a PR comment. `me`: the forge account the request
/// was made with is among the reactors (false when that is unknown).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrReaction {
    pub key: ReactionKey,
    pub count: u32,
    #[serde(default)]
    pub me: bool,
}

/// One merge requirement the forge evaluates for a PR (Bitbucket merge
/// checks from branch restrictions, GitHub `mergeable_state`, GitLab
/// `detailed_merge_status`). Only requirements the forge really enforces
/// are listed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MergeCheck {
    /// Stable id (`approvals`, `no_changes_requested`, `tasks`, `builds`, …).
    pub key: String,
    /// The forge's own wording ("At least 2 approvals").
    pub label: String,
    pub passed: bool,
    /// Progress or reason ("1 of 2", "Required reviews are missing").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

/// Bitbucket PR tasks by state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskCount {
    pub open: u32,
    pub resolved: u32,
}

/// Side of a unified diff an inline PR comment anchors to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum PrCommentSide {
    /// The base (left) side — a deleted line; `line` is the OLD line number.
    Old,
    /// The head (right) side — an added or unchanged line; `line` is the NEW
    /// line number.
    #[default]
    New,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PrDetail {
    #[serde(flatten)]
    pub summary: PrSummary,
    pub description_md: String,
    pub comments: Vec<PrComment>,
    /// Display names of approvers (kept for back-compat; see `reviewers`).
    pub approved_by: Vec<String>,
    /// Structured reviewers with approval state and best-effort avatar/timestamp.
    #[serde(default)]
    pub reviewers: Vec<PrReviewer>,
    pub mergeable: Option<bool>,
    /// The forge has a reactions API (GitHub, GitLab); false on Bitbucket.
    #[serde(default)]
    pub reactions_supported: bool,
    /// The merge requirements the forge enforces, each passed or not.
    /// Empty (omitted) when none are known.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub merge_checks: Vec<MergeCheck>,
    /// Open/resolved PR tasks (Bitbucket), when the tasks list was readable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_count: Option<TaskCount>,
}

/// A minimal hosted **issue** (not a PR). Used by Run with Otto's GitHub-issue
/// source adapter; only GitHub implements `GitProvider::get_issue` today.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IssueLite {
    pub number: u64,
    pub title: String,
    pub body: String,
    pub url: String,
    /// `open` | `closed`.
    pub state: String,
}

/// A PR reviewer/participant with their approval state. `avatar_url` and
/// `reviewed_at` are best-effort (provider-dependent; None when unavailable).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PrReviewer {
    pub name: String,
    pub approved: bool,
    /// The reviewer's current opinion is "changes requested" (GitHub
    /// `CHANGES_REQUESTED` review, Bitbucket participant `state`). GitLab
    /// has no such reviewer state in its REST API: always false there.
    #[serde(default)]
    pub changes_requested: bool,
    #[serde(default)]
    pub avatar_url: Option<String>,
    #[serde(default)]
    pub reviewed_at: Option<DateTime<Utc>>,
    /// This reviewer is the forge account the request was made with —
    /// compared by the forge's stable user id (Bitbucket uuid/account_id,
    /// GitHub login/id, GitLab id), never a display name.
    #[serde(default)]
    pub is_me: bool,
}

/// One commit on a pull/merge request.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PrCommit {
    pub sha: String,
    pub short_sha: String,
    pub author: String,
    pub date: DateTime<Utc>,
    pub subject: String,
}

/// One entry from `GET /repos/{id}/collaborators?q=` — a person the bound
/// forge account can request as a reviewer. `name` is the provider-native
/// handle submitted back in `CreatePrReq::reviewers`; `display_name` is for
/// the typeahead UI only.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Collaborator {
    pub name: String,
    pub display_name: String,
}

/// `POST /git/accounts/test` — verify a not-yet-saved account form. The token
/// travels in the body exactly once and is never persisted or logged. The
/// stored-token variant (`POST /git/accounts/{id}/test`) takes no body.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct TestGitAccountReq {
    #[serde(default)]
    pub provider: Option<crate::domain::GitProviderKind>,
    #[serde(default)]
    pub username: Option<String>,
    #[serde(default)]
    pub token: Option<String>,
    #[serde(default)]
    pub api_base_url: Option<String>,
}

/// Result of a git-account connection test. Auth/provider failures come back
/// as `ok: false` + `error` (HTTP 200) so the form can render them inline.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct GitAccountTestResp {
    pub ok: bool,
    /// Login the provider authenticated us as (when `ok`).
    #[serde(default)]
    pub login: Option<String>,
    /// Token scopes echoed from response headers where the provider exposes
    /// them (`X-OAuth-Scopes` on GitHub/Bitbucket); empty otherwise.
    #[serde(default)]
    pub scopes: Vec<String>,
    #[serde(default)]
    pub error: Option<String>,
    /// Set when `ok` but the scopes show the token cannot write (no `repo`
    /// on a classic GitHub token, no `api` on GitLab).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub warning: Option<String>,
}

/// `POST /repos/{id}/prs/{number}/request-changes`
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RequestChangesReq {
    #[serde(default)]
    pub body: Option<String>,
}

/// `GET /prs/...` diff reuses `DiffResp`.

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreatePrReq {
    pub title: String,
    pub description: String,
    pub source_branch: String,
    pub target_branch: String,
    /// Open the PR as a draft. GitHub: native `draft` flag; GitLab: `Draft: `
    /// title prefix (the API-blessed convention); Bitbucket Cloud: `draft` on
    /// the create payload. Absent/None = today's ready-for-review behavior.
    #[serde(default)]
    pub draft: Option<bool>,
    /// Reviewers to request at creation (provider-native usernames). GitHub
    /// requests them in a best-effort second call after create; GitLab resolves
    /// usernames to `reviewer_ids`; Bitbucket resolves workspace members to
    /// `{uuid}` entries. Names that can't be requested/resolved surface in
    /// `PrSummary::reviewer_warnings` — they never fail the PR creation.
    #[serde(default)]
    pub reviewers: Option<Vec<String>>,
}

/// `POST /repos/{id}/pr/draft` — ask an agent to draft a PR title + description
/// from a branch's diff against `base`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DraftPrReq {
    pub base: String,
    /// The PR's source branch. When set the draft describes
    /// `merge-base(base, head)..head` — that branch's committed work — and
    /// `DraftPrResp::source_branch` echoes it. Absent/empty ⇒ the checked-out
    /// branch (plus its working tree), as before.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub head: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DraftPrResp {
    pub title: String,
    pub description: String,
    pub source_branch: String,
    pub target_branch: String,
    /// Always `None` since 0.5.1: drafts run headless (`claude -p`), not as
    /// a session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<Id>,
}

/// `POST /repos/{id}/draft-commit-message` — ask an agent to draft a commit
/// message from the staged diff (falls back to the full working diff when
/// nothing is staged). The body may be `{}`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct DraftCommitMessageReq {
    /// Answer as NDJSON while the model writes: `{"delta": text}` lines, then
    /// `{"done": DraftCommitMessageResp}` or `{"error": why}`.
    #[serde(default)]
    pub stream: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DraftCommitMessageResp {
    pub message: String,
    /// Whether the message was drafted from the staged diff (`true`) or fell
    /// back to the full working diff because nothing was staged (`false`).
    pub from_staged: bool,
    /// Always `None` since 0.5.1: drafts run headless (`claude -p`), not as
    /// a session.
    #[serde(default)]
    pub session_id: Option<Id>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpdatePrReq {
    pub title: Option<String>,
    pub description: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NewPrCommentReq {
    pub body: String,
    pub path: Option<String>,
    pub line: Option<u32>,
    /// Reply to an existing comment id, if any.
    pub in_reply_to: Option<String>,
    /// Diff side `line` counts on (default `new`). A comment on a deleted
    /// line sends `old` with `line` = its OLD line number.
    #[serde(default)]
    pub side: Option<PrCommentSide>,
    /// The OLD line number of the anchored row when it has one (deleted and
    /// unchanged rows). GitLab requires both `old_line` and `new_line` for a
    /// comment on an unchanged context line.
    #[serde(default)]
    pub old_line: Option<u32>,
    /// Head commit the reviewer was looking at. Anchors the inline comment
    /// to that diff and saves the daemon a PR round-trip for the head sha
    /// (GitHub); ignored by forges that don't need it.
    #[serde(default)]
    pub commit_id: Option<String>,
    /// A renamed file's origin path (default `path`). GitLab matches an
    /// inline note by the (old_path, new_path) pair.
    #[serde(default)]
    pub old_path: Option<String>,
}

/// `PATCH /repos/{id}/prs/{number}/comments/{cid}` — replace a comment's
/// text. `{cid}` is the `PrComment.id` (on GitLab a thread head's id is its
/// discussion id; the daemon resolves the note).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EditPrCommentReq {
    pub body: String,
}

/// Body for `POST /repos/{id}/prs/{number}/comments/{cid}/resolve` — `{cid}`
/// is the thread's `PrComment.thread_id`. `resolved: false` reopens.
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct ResolvePrThreadReq {
    pub resolved: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MergeStrategy {
    Merge,
    Squash,
    Rebase,
}

/// `POST /repos/{id}/prs/{number}/approve?expected_head_sha=` — the head the
/// reviewer read; a head pushed since is refused (see `approve_pinned`).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ApprovePrQuery {
    #[serde(default)]
    pub expected_head_sha: Option<String>,
}

impl ApprovePrQuery {
    /// The pin, trimmed; blank ⇒ unpinned.
    pub fn head(&self) -> Option<&str> {
        self.expected_head_sha
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MergePrReq {
    #[serde(default = "default_merge_strategy")]
    pub strategy: MergeStrategy,
    /// Ask the provider to delete the PR's source branch as part of the merge
    /// (GitHub: a follow-up ref delete; GitLab: `should_remove_source_branch`;
    /// Bitbucket: `close_source_branch`). Additive — absent means "keep it".
    #[serde(default)]
    pub delete_source_branch: bool,
    /// The PR head the caller reviewed (`PrSummary::head_sha` at dialog load).
    /// When set, a PR whose head has moved since is refused with 409 "PR
    /// changed — re-check" (GitHub/GitLab: forwarded as the forge's `sha` pin;
    /// Bitbucket: compared by prefix before merging). Absent ⇒ unpinned.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_head_sha: Option<String>,
}

pub(super) fn default_merge_strategy() -> MergeStrategy {
    MergeStrategy::Merge
}
