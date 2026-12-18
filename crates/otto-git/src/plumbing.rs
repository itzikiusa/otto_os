//! Shared read-only `git2` plumbing executed off the Tokio runtime.
//!
//! Replaces dozens of serial `git rev-parse`, `git cat-file`, `git config`,
//! `git for-each-ref`, `git rev-list`, and `git ls-tree` subprocess spawns
//! with single-open in-process `libgit2` reads. Strictly read-only — never
//! mutates refs, index, or config; write operations keep going through
//! hardened system `git` under `repo_lock`.

use std::collections::{HashMap, HashSet, VecDeque};
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use chrono::{FixedOffset, TimeZone};
use git2::{BranchType, ObjectType, Oid, Repository, Sort, TreeWalkMode, TreeWalkResult};
use otto_core::api::{
    CommitInfo, ConflictStages, OpStep, RefBranch, RefTag, RefsResp, StashInfo, WorktreeInfo,
};
use otto_core::{Error, Result};

use crate::local::{is_full_oid, off_runtime, LocalGit, ResolvedBase};
use crate::ops::CommitConfig;

/// Resolve a worktree's `.git` directory purely via filesystem (0 spawns).
pub(crate) fn git_dir_fs(root: &Path) -> Option<PathBuf> {
    let dot = root.join(".git");
    let meta = std::fs::metadata(&dot).ok()?;
    if meta.is_dir() {
        return Some(dot);
    }
    let text = std::fs::read_to_string(&dot).ok()?;
    let rel = text.lines().next()?.trim().strip_prefix("gitdir:")?.trim();
    if rel.is_empty() {
        return None;
    }
    let p = Path::new(rel);
    Some(if p.is_absolute() {
        p.to_path_buf()
    } else {
        root.join(p)
    })
}

/// Resolve a repository's canonical common `.git` directory via filesystem
/// (`<git_dir>` + `<git_dir>/commondir`), zero subprocess spawns.
pub(crate) fn common_dir_fs(root: &Path) -> Option<PathBuf> {
    let gd = git_dir_fs(root)?;
    let raw = match std::fs::read_to_string(gd.join("commondir")) {
        Ok(rel) if !rel.trim().is_empty() => {
            let p = Path::new(rel.trim());
            if p.is_absolute() {
                p.to_path_buf()
            } else {
                gd.join(p)
            }
        }
        _ => gd,
    };
    std::fs::canonicalize(&raw).ok().or(Some(raw))
}

struct BoundedLru<K, V> {
    cap: usize,
    tick: u64,
    entries: HashMap<K, (u64, V)>,
}

impl<K: Eq + Hash + Clone, V: Copy> BoundedLru<K, V> {
    fn new(cap: usize) -> Self {
        Self {
            cap,
            tick: 0,
            entries: HashMap::new(),
        }
    }

    fn get(&mut self, key: &K) -> Option<V> {
        let entry = self.entries.get_mut(key)?;
        self.tick = self.tick.wrapping_add(1);
        entry.0 = self.tick;
        Some(entry.1)
    }

    fn put(&mut self, key: K, val: V) {
        self.tick = self.tick.wrapping_add(1);
        if self.entries.len() >= self.cap && !self.entries.contains_key(&key) {
            // Evict the oldest quarter in one pass to amortize eviction cost.
            let mut ticks: Vec<u64> = self.entries.values().map(|(t, _)| *t).collect();
            let cut_idx = (ticks.len() / 4).max(1);
            let (_, &mut cutoff, _) = ticks.select_nth_unstable(cut_idx);
            self.entries.retain(|_, (t, _)| *t > cutoff);
        }
        self.entries.insert(key, (self.tick, val));
    }
}

type AheadBehindLru = BoundedLru<(Oid, Oid), (usize, usize)>;

fn ahead_behind_cache() -> &'static Mutex<AheadBehindLru> {
    static C: OnceLock<Mutex<AheadBehindLru>> = OnceLock::new();
    C.get_or_init(|| Mutex::new(BoundedLru::new(4096)))
}

fn ancestry_cache() -> &'static Mutex<BoundedLru<(Oid, Oid), bool>> {
    static C: OnceLock<Mutex<BoundedLru<(Oid, Oid), bool>>> = OnceLock::new();
    C.get_or_init(|| Mutex::new(BoundedLru::new(8192)))
}

fn stash_count_cache() -> &'static Mutex<BoundedLru<Oid, u32>> {
    static C: OnceLock<Mutex<BoundedLru<Oid, u32>>> = OnceLock::new();
    C.get_or_init(|| Mutex::new(BoundedLru::new(512)))
}

fn cached_ahead_behind(repo: &Repository, local: Oid, upstream: Oid) -> Option<(usize, usize)> {
    if local == upstream {
        return Some((0, 0));
    }
    let shallow = repo.is_shallow();
    if !shallow {
        let mut cache = ahead_behind_cache()
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        if let Some(hit) = cache.get(&(local, upstream)) {
            return Some(hit);
        }
        if let Some((b, a)) = cache.get(&(upstream, local)) {
            return Some((a, b));
        }
    }
    let res = repo.graph_ahead_behind(local, upstream).ok()?;
    if !shallow {
        ahead_behind_cache()
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .put((local, upstream), res);
    }
    Some(res)
}

fn is_ancestor_oid(repo: &Repository, anc: Oid, desc: Oid) -> bool {
    if anc == desc {
        return true;
    }
    let shallow = repo.is_shallow();
    if !shallow {
        if let Some(hit) = ancestry_cache()
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(&(anc, desc))
        {
            return hit;
        }
    }
    let res = repo.graph_descendant_of(desc, anc).unwrap_or(false);
    if !shallow {
        ancestry_cache()
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .put((anc, desc), res);
    }
    res
}

fn peel_rev_to_commit_oid(repo: &Repository, rev: &str) -> Option<Oid> {
    if rev.len() == 40 && rev.bytes().all(|b| b.is_ascii_hexdigit()) {
        if let Ok(oid) = Oid::from_str(rev) {
            if repo.find_commit(oid).is_ok() {
                return Some(oid);
            }
        }
    }
    repo.revparse_single(rev)
        .ok()
        .and_then(|obj| obj.peel_to_commit().ok())
        .map(|c| c.id())
}

fn default_branch_in_repo(repo: &Repository) -> Option<String> {
    if let Ok(r) = repo.find_reference("refs/remotes/origin/HEAD") {
        if let Ok(Some(target)) = r.symbolic_target() {
            if let Some(b) = target.strip_prefix("refs/remotes/origin/") {
                if !b.is_empty() {
                    return Some(b.to_string());
                }
            }
        }
    }
    for cand in ["main", "master", "develop", "trunk"] {
        if repo.find_branch(cand, BranchType::Local).is_ok() {
            return Some(cand.to_string());
        }
    }
    for cand in ["origin/main", "origin/master"] {
        if repo
            .find_reference(&format!("refs/remotes/{cand}"))
            .and_then(|r| r.peel_to_commit())
            .is_ok()
        {
            return Some(cand.trim_start_matches("origin/").to_string());
        }
    }
    None
}

/// Single-open `libgit2` check for incremental delta reviews: resolves `head`
/// and `prev` to full commit OIDs and checks whether `prev` is an ancestor of
/// `head` in ONE repo open (0 git spawns).
///
/// Returns:
/// - `Some(Ok((resolved_head, Some((resolved_prev, fast_forward)))))` when both
///   resolve;
/// - `Some(Ok((resolved_head, None)))` when `head` resolves but `prev` is
///   missing/unreachable (force-pushed away);
/// - `Some(Err(()))` when `head` does not resolve to a commit;
/// - `None` when `libgit2` cannot open the repo (e.g. SHA-256), signalling the
///   caller to fall back to system `git`.
pub async fn delta_commits_check(
    root: PathBuf,
    prev: String,
    head: String,
) -> Option<std::result::Result<(String, Option<(String, bool)>), ()>> {
    off_runtime(usize::MAX, move || {
        let Ok(repo) = Repository::open(&root) else {
            return None;
        };
        let Some(head_oid) = peel_rev_to_commit_oid(&repo, &head) else {
            return Some(Err(()));
        };
        let resolved_head = head_oid.to_string();
        let Some(prev_oid) = peel_rev_to_commit_oid(&repo, &prev) else {
            return Some(Ok((resolved_head, None)));
        };
        let resolved_prev = prev_oid.to_string();
        let ff = prev_oid == head_oid || is_ancestor_oid(&repo, prev_oid, head_oid);
        Some(Ok((resolved_head, Some((resolved_prev, ff)))))
    })
    .await
    .ok()
    .flatten()
}

/// Resolve multiple revisions to full commit SHAs in ONE `git2` open.
/// Inputs that are already 40-char hex SHAs skip `revparse_single` and check
/// `find_commit` directly.
pub async fn resolve_commits(root: PathBuf, revs: Vec<String>) -> Result<Vec<Option<String>>> {
    if revs.is_empty() {
        return Ok(Vec::new());
    }
    off_runtime(usize::MAX, move || {
        let repo =
            Repository::open(&root).map_err(|e| Error::Upstream(format!("open git repo: {e}")))?;
        let mut out = Vec::with_capacity(revs.len());
        for rev in &revs {
            if is_full_oid(rev) {
                if rev.len() == 40 {
                    let exists = Oid::from_str(rev)
                        .ok()
                        .is_some_and(|oid| repo.find_commit(oid).is_ok());
                    out.push(exists.then(|| rev.to_ascii_lowercase()));
                } else {
                    out.push(Some(rev.to_ascii_lowercase()));
                }
                continue;
            }
            out.push(peel_rev_to_commit_oid(&repo, rev).map(|oid| oid.to_string()));
        }
        Ok(out)
    })
    .await?
}

/// Resolve `HEAD` to `(sha, subject)` in a single `git2` open.
pub(crate) async fn head_sha_and_subject(root: PathBuf) -> Option<(String, String)> {
    off_runtime(usize::MAX, move || {
        let repo = Repository::open(&root).ok()?;
        let commit = repo.head().ok()?.peel_to_commit().ok()?;
        let sha = commit.id().to_string();
        let subject = commit
            .summary_bytes()
            .map(|b| String::from_utf8_lossy(b).trim().to_string())
            .unwrap_or_default();
        Some((sha, subject))
    })
    .await
    .ok()
    .flatten()
}

/// Well-known SHA-1 empty tree OID (`git hash-object -t tree /dev/null`).
pub(crate) const SHA1_EMPTY_TREE_OID: &str = "4b825dc642cb6eb9a060e54bf8d69288fbee4904";

/// Returns `true` when `root` opens as a standard SHA-1 repository in `libgit2`
/// (which does not support SHA-256 object format). Used to avoid spawning
/// `git hash-object -t tree --stdin` on SHA-1 repos while keeping SHA-256 fallback.
pub(crate) async fn is_sha1_repo(root: PathBuf) -> bool {
    off_runtime(usize::MAX, move || Repository::open(&root).is_ok())
        .await
        .unwrap_or(false)
}

/// Detect any active multi-step git operation (`rebase` / `merge` /
/// `cherry_pick` / `revert`) in ONE blocking filesystem hop instead of
/// 6 sequential `tokio::fs::metadata` hops.
pub(crate) async fn op_in_progress_fs(root: PathBuf) -> Option<&'static str> {
    off_runtime(usize::MAX, move || {
        let gd = git_dir_fs(&root)?;
        for (file, op) in [
            ("rebase-merge", "rebase"),
            ("rebase-apply", "rebase"),
            ("MERGE_HEAD", "merge"),
            ("CHERRY_PICK_HEAD", "cherry_pick"),
            ("REVERT_HEAD", "revert"),
        ] {
            if std::fs::metadata(gd.join(file)).is_ok() {
                return Some(op);
            }
        }
        None
    })
    .await
    .ok()
    .flatten()
}

/// Where a paused rebase is (G-253): commit commands done / total from the
/// todo files (`rebase-merge`), or `next` / `last` (`rebase-apply`), the
/// stopped commit and why it stopped. `None` when no rebase is underway.
pub(crate) async fn rebase_step(root: PathBuf, conflicted: bool) -> Option<OpStep> {
    off_runtime(usize::MAX, move || {
        let gd = git_dir_fs(&root)?;
        let dir = ["rebase-merge", "rebase-apply"]
            .map(|d| gd.join(d))
            .into_iter()
            .find(|d| d.is_dir())?;
        let read = |f: &str| std::fs::read_to_string(dir.join(f)).ok();
        let commits = |text: Option<String>| {
            let is_commit = |l: &&str| {
                matches!(
                    l.split_whitespace().next(),
                    Some(
                        "pick"
                            | "p"
                            | "reword"
                            | "r"
                            | "edit"
                            | "e"
                            | "squash"
                            | "s"
                            | "fixup"
                            | "f"
                    )
                )
            };
            text.map_or(0, |t| t.lines().filter(is_commit).count() as u32)
        };
        let (index, total) = match read("done") {
            Some(done) => {
                let index = commits(Some(done));
                (index, index + commits(read("git-rebase-todo")))
            }
            None => (
                read("next")?.trim().parse().ok()?,
                read("last")?.trim().parse().ok()?,
            ),
        };
        let sha = read("stopped-sha")
            .or_else(|| read("original-commit"))
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        let subject = sha.as_deref().and_then(|s| {
            let repo = Repository::open(&root).ok()?;
            let c = repo.revparse_single(s).ok()?.peel_to_commit().ok()?;
            c.summary_bytes()
                .map(|b| String::from_utf8_lossy(b).into_owned())
        });
        let reason = if conflicted {
            "conflict"
        } else if dir.join("amend").exists() {
            "edit"
        } else {
            "stop"
        };
        Some(OpStep {
            index,
            total,
            sha,
            subject,
            reason: reason.to_string(),
        })
    })
    .await
    .ok()
    .flatten()
}

/// A conflicted path's index stages as text (G-254), read with libgit2 so the
/// sides survive hand-edited or deleted markers. `None` when `path` is not
/// conflicted.
pub(crate) async fn conflict_stages(root: PathBuf, path: String) -> Option<ConflictStages> {
    const CAP: usize = 1 << 20;
    off_runtime(usize::MAX, move || {
        let repo = Repository::open(&root).ok()?;
        let index = repo.index().ok()?;
        let c = index.conflicts().ok()?.flatten().find(|c| {
            [&c.ancestor, &c.our, &c.their]
                .into_iter()
                .flatten()
                .any(|e| e.path == path.as_bytes())
        })?;
        let text = |e: &Option<git2::IndexEntry>| {
            let blob = repo.find_blob(e.as_ref()?.id).ok()?;
            let bytes = blob.content();
            (bytes.len() <= CAP && !bytes.contains(&0))
                .then(|| std::str::from_utf8(bytes).ok().map(str::to_string))
                .flatten()
        };
        Some(ConflictStages {
            base: text(&c.ancestor),
            ours: text(&c.our),
            theirs: text(&c.their),
        })
    })
    .await
    .ok()
    .flatten()
}

/// Read the branch HEAD symbolically points to (`Ok(Some(branch))`), detached
/// (`Ok(None)`), or `Err(())` when `libgit2` cannot answer (e.g. SHA-256 repo),
/// signalling the caller to fall back to `git symbolic-ref`.
pub(crate) async fn symbolic_head(root: PathBuf) -> std::result::Result<Option<String>, ()> {
    off_runtime(usize::MAX, move || {
        let repo = Repository::open(&root).map_err(|_| ())?;
        let head = repo.find_reference("HEAD").map_err(|_| ())?;
        match head.kind() {
            Some(git2::ReferenceType::Symbolic) => {
                let target = head.symbolic_target().map_err(|_| ())?.ok_or(())?;
                if let Some(short) = target.strip_prefix("refs/heads/") {
                    if !short.is_empty() {
                        return Ok(Some(short.to_string()));
                    }
                }
                Err(())
            }
            Some(git2::ReferenceType::Direct) => Ok(None),
            None => Err(()),
        }
    })
    .await
    .map_err(|_| ())?
}

/// Checked-out branch name (including unborn branches), or `"HEAD"` when
/// detached. `Err(())` tells the caller to fall back to `git`.
pub(crate) async fn current_branch(root: PathBuf) -> std::result::Result<String, ()> {
    off_runtime(usize::MAX, move || {
        let repo = Repository::open(&root).map_err(|_| ())?;
        let head = repo.find_reference("HEAD").map_err(|_| ())?;
        match head.kind() {
            Some(git2::ReferenceType::Symbolic) => {
                let target = head.symbolic_target().map_err(|_| ())?.ok_or(())?;
                if let Some(short) = target.strip_prefix("refs/heads/") {
                    if !short.is_empty() {
                        return Ok(short.to_string());
                    }
                }
                Err(())
            }
            Some(git2::ReferenceType::Direct) if head.target().is_some() => Ok("HEAD".to_string()),
            _ => Err(()),
        }
    })
    .await
    .map_err(|_| ())?
}

/// In-process `git rev-parse <reference>` via `git2`. Returns `None` on any
/// error or unrecognized revspec so `LocalGit::rev_parse` falls back to `git`
/// and preserves exact error messages and SHA-256 support.
pub(crate) async fn rev_parse(root: PathBuf, reference: String) -> Option<String> {
    off_runtime(usize::MAX, move || {
        let repo = Repository::open(&root).ok()?;
        let obj = repo.revparse_single(&reference).ok()?;
        Some(obj.id().to_string())
    })
    .await
    .ok()
    .flatten()
}

/// In-process `git rev-parse --verify --quiet refs/heads/<branch>` via `git2`.
/// Returns `None` if `libgit2` cannot open the repo (e.g. SHA-256), letting
/// `LocalGit::branch_exists` fall back to `git`.
pub(crate) async fn branch_exists(root: PathBuf, branch: String) -> Option<bool> {
    off_runtime(usize::MAX, move || {
        let repo = Repository::open(&root).ok()?;
        let refname = format!("refs/heads/{branch}");
        let exists = repo
            .find_reference(&refname)
            .and_then(|r| r.resolve())
            .is_ok_and(|r| r.target().is_some());
        Some(exists)
    })
    .await
    .ok()
    .flatten()
}

/// In-process `git rev-parse --verify --quiet <r>^{commit}` via `git2`.
/// Returns `None` for revspecs with `@`/`:`/leading `-` or non-SHA-1 repos so
/// the caller falls back to `git`.
pub(crate) async fn verify_commit_ref(root: PathBuf, reference: String) -> Option<bool> {
    if reference.starts_with('-') || reference.contains('@') || reference.contains(':') {
        return None;
    }
    off_runtime(usize::MAX, move || {
        let repo = Repository::open(&root).ok()?;
        Some(peel_rev_to_commit_oid(&repo, &reference).is_some())
    })
    .await
    .ok()
    .flatten()
}

/// Read a blob at `rev:rel_path`, capped at `max_bytes`. Returns:
/// - `Ok(Some((bytes, truncated)))` if found as a blob,
/// - `Ok(None)` if revision/path is missing or not a blob (e.g. a tree),
/// - `Err(_)` if the repo itself cannot be opened by `libgit2` (e.g. SHA-256).
pub(crate) async fn cat_file_blob(
    root: PathBuf,
    rev: String,
    rel_path: String,
    max_bytes: usize,
) -> Result<Option<(Vec<u8>, bool)>> {
    off_runtime(usize::MAX, move || {
        let repo =
            Repository::open(&root).map_err(|e| Error::Upstream(format!("open git repo: {e}")))?;
        let Ok(obj) = repo.revparse_single(&rev) else {
            return Ok(None);
        };
        let Ok(tree) = obj.peel_to_tree() else {
            return Ok(None);
        };
        let Ok(entry) = tree.get_path(Path::new(&rel_path)) else {
            return Ok(None);
        };
        if entry.kind() != Some(ObjectType::Blob) {
            return Ok(None);
        }
        let Ok(blob) = repo.find_blob(entry.id()) else {
            return Ok(None);
        };
        let raw = blob.content();
        let truncated = raw.len() > max_bytes;
        let bytes = raw[..raw.len().min(max_bytes)].to_vec();
        Ok(Some((bytes, truncated)))
    })
    .await?
}

/// Per-worktree input for [`worktree_counts_batch`].
pub(crate) struct WorktreeCountQuery {
    pub head: String,
    pub is_base: bool,
    pub detached: bool,
    pub skip_unpushed: bool,
}

/// Compute `(unmerged, unpushed)` for every worktree in ONE `git2` open.
pub(crate) async fn worktree_counts_batch(
    root: PathBuf,
    queries: Vec<WorktreeCountQuery>,
    base_ref: Option<String>,
) -> Vec<Option<(Option<u32>, Option<u32>)>> {
    let fallback_len = queries.len();
    off_runtime(usize::MAX, move || {
        let Ok(repo) = Repository::open(&root) else {
            return vec![None; fallback_len];
        };
        let base_oid = base_ref
            .as_deref()
            .and_then(|b| peel_rev_to_commit_oid(&repo, b));

        // Pre-collect remote and local branch tip OIDs once for all worktrees.
        let mut remote_oids: Vec<Oid> = Vec::new();
        let mut local_oids: Vec<Oid> = Vec::new();
        if let Ok(refs) = repo.references() {
            for r in refs.flatten() {
                let Ok(name) = r.name() else { continue };
                if name.starts_with("refs/remotes/") {
                    if let Ok(c) = r.peel_to_commit() {
                        remote_oids.push(c.id());
                    }
                } else if name.starts_with("refs/heads/") {
                    if let Ok(c) = r.peel_to_commit() {
                        local_oids.push(c.id());
                    }
                }
            }
        }

        queries
            .into_iter()
            .map(|q| {
                if q.head.is_empty() {
                    return None;
                }
                let head_oid = Oid::from_str(&q.head)
                    .ok()
                    .or_else(|| peel_rev_to_commit_oid(&repo, &q.head))?;

                let unmerged = if q.is_base {
                    Some(0)
                } else if let Some(b_oid) = base_oid {
                    cached_ahead_behind(&repo, head_oid, b_oid).map(|(ahead, _)| ahead as u32)
                } else {
                    None
                };

                let unpushed = if q.skip_unpushed {
                    Some(0)
                } else {
                    let count = (|| -> std::result::Result<u32, git2::Error> {
                        let mut walk = repo.revwalk()?;
                        walk.push(head_oid)?;
                        for &oid in &remote_oids {
                            let _ = walk.hide(oid);
                        }
                        if let Some(b_oid) = base_oid {
                            let _ = walk.hide(b_oid);
                        }
                        if q.detached {
                            for &oid in &local_oids {
                                let _ = walk.hide(oid);
                            }
                        }
                        Ok(walk.count() as u32)
                    })();
                    count.ok()
                };

                Some((unmerged, unpushed))
            })
            .collect()
    })
    .await
    .unwrap_or_else(|_| vec![None; fallback_len])
}

/// Compute `(ahead, behind)` for a batch of `(head_oid, base_ref)` pairs in
/// one `git2` open.
pub async fn ahead_behind_batch(
    root: PathBuf,
    pairs: Vec<(String, String)>,
) -> Vec<Option<(usize, usize)>> {
    let n = pairs.len();
    off_runtime(usize::MAX, move || {
        let Ok(repo) = Repository::open(&root) else {
            return vec![None; n];
        };
        pairs
            .into_iter()
            .map(|(head, base)| {
                let h = peel_rev_to_commit_oid(&repo, &head)?;
                let b = peel_rev_to_commit_oid(&repo, &base)?;
                cached_ahead_behind(&repo, h, b)
            })
            .collect()
    })
    .await
    .unwrap_or_else(|_| vec![None; n])
}

/// Single-open `local_branch_facts` for PR merge-readiness:
/// - `freshness`: `"fresh"` if `origin/<target>` is an ancestor of `source`,
///   `"behind"` if both exist and not an ancestor, `"unknown"` otherwise.
/// - `unpushed`: commits on local `source` not on `origin/<source>` (`None`
///   when `source` is not a local branch or `origin/<source>` is absent).
pub async fn local_branch_facts(
    root: PathBuf,
    source: String,
    target: String,
) -> (Option<u64>, &'static str) {
    if LocalGit::guard_ref(&source).is_err() || LocalGit::guard_ref(&target).is_err() {
        return (None, "unknown");
    }
    off_runtime(usize::MAX, move || {
        let Ok(repo) = Repository::open(&root) else {
            return (None, "unknown");
        };
        let target_ref = format!("origin/{target}");
        let fresh = match (
            peel_rev_to_commit_oid(&repo, &target_ref),
            peel_rev_to_commit_oid(&repo, &source),
        ) {
            (Some(t_oid), Some(s_oid)) => {
                if is_ancestor_oid(&repo, t_oid, s_oid) {
                    "fresh"
                } else {
                    "behind"
                }
            }
            _ => "unknown",
        };
        let Ok(local_branch) = repo.find_branch(&source, BranchType::Local) else {
            return (None, "unknown");
        };
        let Ok(local_oid) = local_branch.get().peel_to_commit().map(|c| c.id()) else {
            return (None, fresh);
        };
        let unpushed = peel_rev_to_commit_oid(&repo, &format!("origin/{source}"))
            .and_then(|up_oid| cached_ahead_behind(&repo, local_oid, up_oid))
            .map(|(ahead, _)| ahead as u64);
        (unpushed, fresh)
    })
    .await
    .unwrap_or((None, "unknown"))
}

fn format_git_time_iso8601(t: git2::Time) -> String {
    let offset_secs = t.offset_minutes().saturating_mul(60);
    if let Some(offset) = FixedOffset::east_opt(offset_secs) {
        if let Some(dt) = offset.timestamp_opt(t.seconds(), 0).single() {
            return dt.to_rfc3339_opts(chrono::SecondsFormat::Secs, false);
        }
    }
    chrono::DateTime::from_timestamp(t.seconds(), 0)
        .map(|dt| dt.to_rfc3339_opts(chrono::SecondsFormat::Secs, false))
        .unwrap_or_default()
}

/// Read `refs/stash` reflog and compute tracked + untracked (`^3`) file counts
/// for up to `count_cap` entries in a SINGLE `git2` open (0 git spawns).
pub(crate) async fn stash_list_counted(root: PathBuf, count_cap: usize) -> Result<Vec<StashInfo>> {
    off_runtime(usize::MAX, move || {
        let repo =
            Repository::open(&root).map_err(|e| Error::Upstream(format!("open git repo: {e}")))?;
        match repo.find_reference("refs/stash") {
            Ok(r) => {
                r.peel_to_commit()
                    .map_err(|e| Error::Upstream(format!("peel refs/stash: {e}")))?;
            }
            Err(e) if e.code() == git2::ErrorCode::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(Error::Upstream(format!("read refs/stash: {e}"))),
        }
        let reflog = match repo.reflog("refs/stash") {
            Ok(r) => r,
            Err(e) if e.code() == git2::ErrorCode::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(Error::Upstream(format!("read stash reflog: {e}"))),
        };
        let mut out = Vec::with_capacity(reflog.len());
        for (idx, entry) in reflog.iter().enumerate() {
            let oid = entry.id_new();
            let Ok(commit) = repo.find_commit(oid) else {
                continue;
            };
            let parents: Vec<String> = commit.parent_ids().map(|p| p.to_string()).collect();
            let date = format_git_time_iso8601(commit.author().when());
            let message = entry
                .message_bytes()
                .map(|b| String::from_utf8_lossy(b).trim().to_string())
                .unwrap_or_default();
            let branch = crate::parse::parse_stash_branch(&message);
            let files = if idx < count_cap {
                let cached = stash_count_cache()
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .get(&oid);
                if let Some(n) = cached {
                    Some(n)
                } else {
                    let mut touched: HashSet<String> = HashSet::new();
                    if let (Ok(p0), Ok(stash_tree)) =
                        (commit.parent(0).and_then(|c| c.tree()), commit.tree())
                    {
                        if let Ok(diff) = repo.diff_tree_to_tree(Some(&p0), Some(&stash_tree), None)
                        {
                            for delta in diff.deltas() {
                                if let Some(p) =
                                    delta.new_file().path().or_else(|| delta.old_file().path())
                                {
                                    touched.insert(p.to_string_lossy().into_owned());
                                }
                            }
                        }
                    }
                    if commit.parent_count() >= 3 {
                        if let Ok(u_tree) = commit.parent(2).and_then(|c| c.tree()) {
                            let _ = u_tree.walk(TreeWalkMode::PreOrder, |prefix, te| {
                                if te.kind() == Some(ObjectType::Blob) {
                                    let name = String::from_utf8_lossy(te.name_bytes());
                                    if prefix.is_empty() {
                                        touched.insert(name.into_owned());
                                    } else {
                                        touched.insert(format!("{prefix}{name}"));
                                    }
                                }
                                TreeWalkResult::Ok
                            });
                        }
                    }
                    let count = touched.len() as u32;
                    stash_count_cache()
                        .lock()
                        .unwrap_or_else(|p| p.into_inner())
                        .put(oid, count);
                    Some(count)
                }
            } else {
                None
            };
            out.push(StashInfo {
                index: idx as u32,
                r#ref: format!("stash@{{{idx}}}"),
                sha: oid.to_string(),
                parents,
                date,
                message,
                branch,
                files,
            });
        }
        Ok(out)
    })
    .await?
}

/// Detect the repository's default branch in ONE `git2` open.
pub(crate) async fn default_branch(root: PathBuf) -> Option<String> {
    off_runtime(usize::MAX, move || {
        let repo = Repository::open(&root).ok()?;
        default_branch_in_repo(&repo)
    })
    .await
    .ok()
    .flatten()
}

/// Outcome of local-only base resolution (before optional remote fetch).
pub(crate) enum BaseResolveOutcome {
    Resolved(ResolvedBase),
    /// `want` (and `origin/<logical>`) did not exist locally; caller may fetch
    /// `logical` from origin and retry once.
    MissingWant {
        logical: String,
        fallback: std::result::Result<ResolvedBase, Vec<String>>,
    },
    Failed(Vec<String>),
}

/// Resolve base branch locally in ONE `git2` open, returning `MissingWant` if
/// an explicit `want` branch wasn't present locally (so the caller can trigger
/// a targeted `fetch_origin_branch` before falling back).
pub(crate) async fn resolve_base_local(
    root: PathBuf,
    want: Option<String>,
    allow_missing_signal: bool,
) -> BaseResolveOutcome {
    off_runtime(usize::MAX, move || {
        let Ok(repo) = Repository::open(&root) else {
            return BaseResolveOutcome::Failed(Vec::new());
        };
        let mut cands: Vec<(String, String)> = Vec::new();
        let mut missing_want: Option<String> = None;

        if let Some(w) = want.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            let logical = w.trim_start_matches("origin/").to_string();
            let remote_cand = format!("origin/{logical}");
            if allow_missing_signal
                && !crate::branch_sync::looks_like_sha(&logical)
                && crate::branch_sync::is_syncable_branch_name(&logical)
                && peel_rev_to_commit_oid(&repo, w).is_none()
                && peel_rev_to_commit_oid(&repo, &remote_cand).is_none()
            {
                missing_want = Some(logical.clone());
            }
            cands.push((w.to_string(), logical.clone()));
            if !w.starts_with("origin/") {
                cands.push((format!("origin/{w}"), logical));
            }
        }
        if let Some(d) = default_branch_in_repo(&repo) {
            cands.push((d.clone(), d.clone()));
            cands.push((format!("origin/{d}"), d));
        }

        let head_oid = repo
            .head()
            .ok()
            .and_then(|h| h.peel_to_commit().ok())
            .map(|c| c.id());
        let mut tried: Vec<String> = Vec::new();
        let mut head_equal: Option<ResolvedBase> = None;
        let mut resolved: Option<ResolvedBase> = None;

        for (diff_ref, branch) in cands {
            if tried.contains(&diff_ref) {
                continue;
            }
            if let Some(oid) = peel_rev_to_commit_oid(&repo, &diff_ref) {
                let same_as_head = head_oid.is_some_and(|h| h == oid);
                if !same_as_head {
                    resolved = Some(ResolvedBase { diff_ref, branch });
                    break;
                }
                head_equal.get_or_insert_with(|| ResolvedBase {
                    diff_ref: diff_ref.clone(),
                    branch,
                });
            }
            tried.push(diff_ref);
        }

        let outcome = resolved.or(head_equal).ok_or(tried);
        if let Some(logical) = missing_want {
            return BaseResolveOutcome::MissingWant {
                logical,
                fallback: outcome,
            };
        }
        match outcome {
            Ok(rb) => BaseResolveOutcome::Resolved(rb),
            Err(tried) => BaseResolveOutcome::Failed(tried),
        }
    })
    .await
    .unwrap_or_else(|_| BaseResolveOutcome::Failed(Vec::new()))
}

fn try_incremental_merged_oids(
    repo: &Repository,
    root: &Path,
    base_oid: Oid,
    all_candidates: &HashSet<Oid>,
    remaining: &mut HashSet<Oid>,
    merged_oids: &mut HashSet<Oid>,
) -> bool {
    const MERGED_WALK_CAP: usize = 50_000;
    let snaps = crate::fast_cache::get_merged_snapshots(root);
    if let Some(exact) = snaps.iter().find(|s| s.base_oid == base_oid) {
        if all_candidates.is_subset(&exact.checked_oids) {
            for &oid in remaining.iter() {
                if exact.merged_oids.contains(&oid) {
                    merged_oids.insert(oid);
                }
            }
            remaining.clear();
            return true;
        }
    }
    let Some(prev) = snaps
        .iter()
        .find(|s| s.base_oid != base_oid && is_ancestor_oid(repo, s.base_oid, base_oid))
    else {
        return false;
    };
    let mut delta_check: HashSet<Oid> = HashSet::new();
    let mut brand_new: HashSet<Oid> = HashSet::new();
    for oid in remaining.drain() {
        if prev.merged_oids.contains(&oid) {
            merged_oids.insert(oid);
        } else if prev.checked_oids.contains(&oid) {
            delta_check.insert(oid);
        } else {
            brand_new.insert(oid);
        }
    }
    if !delta_check.is_empty() {
        let mut truncated = false;
        let mut newly_merged: Vec<Oid> = Vec::new();
        if let Ok(mut walk) = repo.revwalk() {
            let _ = walk.set_sorting(Sort::NONE);
            if walk.push(base_oid).is_ok() && walk.hide(prev.base_oid).is_ok() {
                let mut steps = 0usize;
                for oid in walk.flatten() {
                    if delta_check.remove(&oid) {
                        merged_oids.insert(oid);
                        newly_merged.push(oid);
                        if delta_check.is_empty() {
                            break;
                        }
                    }
                    steps += 1;
                    if steps >= MERGED_WALK_CAP {
                        truncated = true;
                        break;
                    }
                }
            } else {
                truncated = true;
            }
        } else {
            truncated = true;
        }
        if !newly_merged.is_empty() || (!truncated && !delta_check.is_empty()) {
            let mut cache = ancestry_cache().lock().unwrap_or_else(|p| p.into_inner());
            for oid in newly_merged {
                cache.put((oid, base_oid), true);
            }
            if !truncated {
                for &oid in &delta_check {
                    cache.put((oid, base_oid), false);
                }
            }
        }
        if truncated {
            brand_new.extend(delta_check);
        }
    }
    *remaining = brand_new;
    remaining.is_empty()
}

pub(crate) fn compute_merged_oids(
    repo: &Repository,
    root: &Path,
    base_oid: Oid,
    candidates: impl Iterator<Item = Oid>,
    cap: usize,
) -> HashSet<Oid> {
    const MERGED_WALK_CAP: usize = 50_000;
    let mut remaining: HashSet<Oid> = HashSet::with_capacity(cap);
    remaining.extend(candidates);
    let all_candidates = remaining.clone();
    let mut merged_oids: HashSet<Oid> = HashSet::new();
    if remaining.remove(&base_oid) {
        merged_oids.insert(base_oid);
    }
    let shallow = repo.is_shallow();
    if !shallow
        && !remaining.is_empty()
        && try_incremental_merged_oids(
            repo,
            root,
            base_oid,
            &all_candidates,
            &mut remaining,
            &mut merged_oids,
        )
    {
        crate::fast_cache::put_merged_snapshot(
            root,
            crate::fast_cache::MergedSnapshot {
                base_oid,
                checked_oids: all_candidates,
                merged_oids: merged_oids.clone(),
            },
        );
        return merged_oids;
    }
    if !shallow && !remaining.is_empty() {
        let mut cache = ancestry_cache().lock().unwrap_or_else(|p| p.into_inner());
        remaining.retain(|&oid| match cache.get(&(oid, base_oid)) {
            Some(true) => {
                merged_oids.insert(oid);
                false
            }
            Some(false) => false,
            None => true,
        });
    }
    if remaining.is_empty() {
        if !shallow {
            crate::fast_cache::put_merged_snapshot(
                root,
                crate::fast_cache::MergedSnapshot {
                    base_oid,
                    checked_oids: all_candidates,
                    merged_oids: merged_oids.clone(),
                },
            );
        }
        return merged_oids;
    }
    if remaining.len() <= 4 {
        for oid in remaining {
            if is_ancestor_oid(repo, oid, base_oid) {
                merged_oids.insert(oid);
            }
        }
        if !shallow {
            crate::fast_cache::put_merged_snapshot(
                root,
                crate::fast_cache::MergedSnapshot {
                    base_oid,
                    checked_oids: all_candidates,
                    merged_oids: merged_oids.clone(),
                },
            );
        }
        return merged_oids;
    }
    let mut truncated = false;
    let mut newly_merged: Vec<Oid> = Vec::new();
    if let Ok(mut walk) = repo.revwalk() {
        let _ = walk.set_sorting(Sort::NONE);
        if walk.push(base_oid).is_ok() {
            let mut steps = 0usize;
            for oid in walk.flatten() {
                if remaining.remove(&oid) {
                    merged_oids.insert(oid);
                    newly_merged.push(oid);
                    if remaining.is_empty() {
                        break;
                    }
                }
                steps += 1;
                if steps >= MERGED_WALK_CAP {
                    truncated = true;
                    break;
                }
            }
        } else {
            truncated = true;
        }
    } else {
        truncated = true;
    }
    if !shallow && (!newly_merged.is_empty() || (!truncated && !remaining.is_empty())) {
        let mut cache = ancestry_cache().lock().unwrap_or_else(|p| p.into_inner());
        for oid in newly_merged {
            cache.put((oid, base_oid), true);
        }
        if !truncated {
            for &oid in &remaining {
                cache.put((oid, base_oid), false);
            }
        }
    }
    if truncated {
        for oid in remaining {
            if is_ancestor_oid(repo, oid, base_oid) {
                merged_oids.insert(oid);
            }
        }
    }
    if !shallow {
        crate::fast_cache::put_merged_snapshot(
            root,
            crate::fast_cache::MergedSnapshot {
                base_oid,
                checked_oids: all_candidates,
                merged_oids: merged_oids.clone(),
            },
        );
    }
    merged_oids
}

/// Full `RefsResp` (local branches with tracking/ahead/behind, remote branches,
/// tags sorted newest-first, cleanup base, and `merged_into` / `merged_into_base`
/// flags) computed in ONE `git2` open with per-(repo, base) memoization.
pub(crate) async fn refs_summary(root: PathBuf, base_override: Option<String>) -> Result<RefsResp> {
    type MergedSets = Arc<(HashSet<String>, HashSet<String>)>;
    type Memo = HashMap<(PathBuf, String), (u64, u64, MergedSets)>;
    static MEMO: OnceLock<Mutex<Memo>> = OnceLock::new();
    static MEMO_TICK: AtomicU64 = AtomicU64::new(0);

    off_runtime(usize::MAX, move || {
        let stat_stamp = match crate::fast_cache::get_refs_cached(&root, base_override.as_deref()) {
            Ok(hit) => return Ok(hit),
            Err(stamp) => stamp,
        };
        let repo =
            Repository::open(&root).map_err(|e| Error::Upstream(format!("open git repo: {e}")))?;

        let head_ref_name = if repo.head_detached().unwrap_or(true) {
            None
        } else {
            repo.head()
                .ok()
                .and_then(|h| h.name().ok().map(str::to_string))
        };

        struct LocalRow {
            name: String,
            is_current: bool,
            upstream: Option<String>,
            upstream_gone: bool,
            ahead: u32,
            behind: u32,
            oid: Oid,
            sha: String,
            tip_time: i64,
            tip_author: String,
        }
        struct RemoteRow {
            name: String,
            oid: Oid,
            sha: String,
        }
        struct TagRow {
            name: String,
            sha: String,
            creator_ts: i64,
        }

        let mut locals: Vec<LocalRow> = Vec::new();
        let mut remotes: Vec<RemoteRow> = Vec::new();
        let mut tags: Vec<TagRow> = Vec::new();

        if let Ok(refs) = repo.references() {
            for r in refs.flatten() {
                let Ok(full) = r.name().map(str::to_string) else {
                    continue;
                };
                if let Some(name) = full.strip_prefix("refs/heads/") {
                    let Ok(commit) = r.peel_to_commit() else {
                        continue;
                    };
                    let oid = commit.id();
                    let tip_time = commit.time().seconds();
                    let tip_author = commit.author().name().unwrap_or("").to_string();
                    let is_current = head_ref_name.as_deref() == Some(full.as_str());
                    let branch = git2::Branch::wrap(r);
                    let (upstream, ahead, behind, upstream_gone) = match branch.upstream() {
                        Ok(up) => {
                            let up_full = up.get().name().unwrap_or("");
                            let up_short = up_full
                                .strip_prefix("refs/remotes/")
                                .or_else(|| up_full.strip_prefix("refs/heads/"))
                                .unwrap_or(up_full)
                                .to_string();
                            let (a, b) = up
                                .get()
                                .peel_to_commit()
                                .ok()
                                .and_then(|c| cached_ahead_behind(&repo, oid, c.id()))
                                .map(|(a, b)| (a as u32, b as u32))
                                .unwrap_or((0, 0));
                            ((!up_short.is_empty()).then_some(up_short), a, b, false)
                        }
                        Err(_) => {
                            // Upstream configured in `.git/config` whose remote ref is gone.
                            let up_short = repo.branch_upstream_name(&full).ok().and_then(|buf| {
                                let s = buf.as_str().ok()?;
                                let short = s
                                    .strip_prefix("refs/remotes/")
                                    .or_else(|| s.strip_prefix("refs/heads/"))
                                    .unwrap_or(s);
                                (!short.is_empty()).then(|| short.to_string())
                            });
                            let gone = up_short.is_some();
                            (up_short, 0, 0, gone)
                        }
                    };
                    locals.push(LocalRow {
                        name: name.to_string(),
                        is_current,
                        upstream,
                        upstream_gone,
                        ahead,
                        behind,
                        oid,
                        sha: oid.to_string(),
                        tip_time,
                        tip_author,
                    });
                } else if let Some(name) = full.strip_prefix("refs/remotes/") {
                    if full.ends_with("/HEAD") {
                        continue;
                    }
                    let Ok(commit) = r.peel_to_commit() else {
                        continue;
                    };
                    let oid = commit.id();
                    remotes.push(RemoteRow {
                        name: name.to_string(),
                        oid,
                        sha: oid.to_string(),
                    });
                } else if let Some(name) = full.strip_prefix("refs/tags/") {
                    let Some(obj) = r
                        .target()
                        .and_then(|oid| repo.find_object(oid, None).ok())
                        .or_else(|| r.peel(ObjectType::Any).ok())
                    else {
                        continue;
                    };
                    let (sha, creator_ts) = if let Some(tag) = obj.as_tag() {
                        let ts = tag.tagger().map(|s| s.when().seconds()).unwrap_or(0);
                        let target_sha = obj
                            .peel_to_commit()
                            .map(|c| c.id().to_string())
                            .unwrap_or_else(|_| tag.target_id().to_string());
                        (target_sha, ts)
                    } else if let Some(commit) = obj.as_commit() {
                        (commit.id().to_string(), commit.committer().when().seconds())
                    } else {
                        (obj.id().to_string(), 0)
                    };
                    tags.push(TagRow {
                        name: name.to_string(),
                        sha,
                        creator_ts,
                    });
                }
            }
        }

        locals.sort_by(|a, b| a.name.cmp(&b.name));
        remotes.sort_by(|a, b| a.name.cmp(&b.name));
        tags.sort_by(|a, b| {
            b.creator_ts
                .cmp(&a.creator_ts)
                .then_with(|| a.name.cmp(&b.name))
        });

        let local_oids: HashMap<&str, Oid> =
            locals.iter().map(|l| (l.name.as_str(), l.oid)).collect();
        let remote_oids: HashMap<&str, Oid> =
            remotes.iter().map(|r| (r.name.as_str(), r.oid)).collect();

        // Cleanup base: override if valid, else default branch.
        let base = base_override
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .and_then(|b| {
                (local_oids.contains_key(b) || peel_rev_to_commit_oid(&repo, b).is_some())
                    .then(|| b.to_string())
            })
            .or_else(|| default_branch_in_repo(&repo));

        fn integration_name(label: &str) -> &str {
            label.strip_prefix("origin/").unwrap_or(label)
        }

        let mut integrations: Vec<(String, String, Option<Oid>)> = Vec::new();
        if let Some(b) = base.as_deref() {
            let remote_key = format!("origin/{b}");
            let (rev, oid) = if let Some(&o) = local_oids.get(b) {
                (b.to_string(), Some(o))
            } else if let Some(&o) = remote_oids.get(remote_key.as_str()) {
                (remote_key, Some(o))
            } else {
                (b.to_string(), peel_rev_to_commit_oid(&repo, b))
            };
            integrations.push((b.to_string(), rev, oid));
        }
        for cand in ["develop", "main", "master"] {
            if integrations
                .iter()
                .any(|(label, _, _)| integration_name(label) == cand)
            {
                continue;
            }
            if let Some(&o) = local_oids.get(cand) {
                integrations.push((cand.to_string(), cand.to_string(), Some(o)));
            } else {
                let remote_key = format!("origin/{cand}");
                if let Some(&o) = remote_oids.get(remote_key.as_str()) {
                    integrations.push((cand.to_string(), remote_key, Some(o)));
                }
            }
        }

        // Fingerprint of all branch tips for memoization across unchanged polls.
        let tips_hash = {
            let mut h = std::collections::hash_map::DefaultHasher::new();
            for l in &locals {
                (&l.name, l.oid.as_bytes()).hash(&mut h);
            }
            for r in &remotes {
                (&r.name, r.oid.as_bytes()).hash(&mut h);
            }
            h.finish()
        };

        let memo = MEMO.get_or_init(Default::default);
        let mut landed_sets: Vec<MergedSets> = Vec::with_capacity(integrations.len());
        for (_, rev, oid_opt) in &integrations {
            let Some(base_oid) = *oid_opt else {
                landed_sets.push(Arc::new((HashSet::new(), HashSet::new())));
                continue;
            };
            let state = {
                let mut h = std::collections::hash_map::DefaultHasher::new();
                (rev.as_str(), base_oid.as_bytes(), tips_hash).hash(&mut h);
                h.finish()
            };
            let cached = {
                let mut m = memo.lock().unwrap_or_else(|p| p.into_inner());
                let key = (root.clone(), rev.clone());
                if let Some((tick, s, sets)) = m.get_mut(&key) {
                    if *s == state {
                        *tick = MEMO_TICK.fetch_add(1, Ordering::Relaxed);
                        Some(Arc::clone(sets))
                    } else {
                        None
                    }
                } else {
                    None
                }
            };
            if let Some(sets) = cached {
                landed_sets.push(sets);
                continue;
            }
            let mut ml = HashSet::new();
            let mut mr = HashSet::new();
            let merged_oids = compute_merged_oids(
                &repo,
                &root,
                base_oid,
                locals
                    .iter()
                    .map(|l| l.oid)
                    .chain(remotes.iter().map(|r| r.oid)),
                locals.len() + remotes.len(),
            );
            for l in &locals {
                if merged_oids.contains(&l.oid) {
                    ml.insert(l.name.clone());
                }
            }
            for r in &remotes {
                if merged_oids.contains(&r.oid) {
                    mr.insert(r.name.clone());
                }
            }
            let sets: MergedSets = Arc::new((ml, mr));
            {
                let mut m = memo.lock().unwrap_or_else(|p| p.into_inner());
                let key = (root.clone(), rev.clone());
                if m.len() >= 64 && !m.contains_key(&key) {
                    if let Some(oldest_key) = m
                        .iter()
                        .min_by_key(|(_, (t, _, _))| *t)
                        .map(|(k, _)| k.clone())
                    {
                        m.remove(&oldest_key);
                    }
                }
                let tick = MEMO_TICK.fetch_add(1, Ordering::Relaxed);
                m.insert(key, (tick, state, Arc::clone(&sets)));
            }
            landed_sets.push(sets);
        }

        let empty: MergedSets = Arc::new((HashSet::new(), HashSet::new()));
        let (merged_local, merged_remote) = match base {
            Some(_) => {
                let s = landed_sets.first().unwrap_or(&empty);
                (&s.0, &s.1)
            }
            None => (&empty.0, &empty.1),
        };
        let is_integration = |name: &str| {
            integrations
                .iter()
                .any(|(label, _, _)| integration_name(label) == name)
        };
        let landed_in = |name: &str, remote: bool| -> Vec<String> {
            let own = if remote {
                name.split_once('/').map_or(name, |(_, b)| b)
            } else {
                name
            };
            if is_integration(own) {
                return Vec::new();
            }
            integrations
                .iter()
                .zip(&landed_sets)
                .filter(|(_, sets)| if remote { &sets.1 } else { &sets.0 }.contains(name))
                .map(|((label, _, _), _)| label.clone())
                .collect()
        };

        let local = locals
            .into_iter()
            .map(|l| {
                let merged =
                    base.as_deref() != Some(l.name.as_str()) && merged_local.contains(&l.name);
                let merged_into = landed_in(&l.name, false);
                RefBranch {
                    name: l.name,
                    is_current: l.is_current,
                    upstream: l.upstream,
                    upstream_gone: l.upstream_gone,
                    remote: false,
                    ahead: l.ahead,
                    behind: l.behind,
                    merged_into_base: merged,
                    merged_into,
                    sha: l.sha,
                    tip_time: l.tip_time,
                    tip_author: l.tip_author,
                }
            })
            .collect();

        let remote = remotes
            .into_iter()
            .map(|r| {
                let is_base_remote = base
                    .as_deref()
                    .is_some_and(|b| r.name.strip_prefix("origin/") == Some(b));
                let merged = !is_base_remote && merged_remote.contains(&r.name);
                let merged_into = landed_in(&r.name, true);
                RefBranch {
                    name: r.name,
                    is_current: false,
                    upstream: None,
                    upstream_gone: false,
                    remote: true,
                    ahead: 0,
                    behind: 0,
                    merged_into_base: merged,
                    merged_into,
                    sha: r.sha,
                    tip_time: 0,
                    tip_author: String::new(),
                }
            })
            .collect();

        let tags = tags
            .into_iter()
            .map(|t| RefTag {
                name: t.name,
                sha: t.sha,
            })
            .collect();

        let resp = RefsResp {
            local,
            remote,
            tags,
            base_branch: base,
        };
        if let Some(stamp) = stat_stamp {
            crate::fast_cache::put_refs_cached(root, base_override, stamp, resp.clone());
        }
        Ok(resp)
    })
    .await?
}

/// Read `commit.gpgsign`, `gpg.format`, and `user.signingkey` in ONE `git2` open.
/// `commit.template` (G-143): `~/` and repo-relative paths, at most 64 KiB,
/// without its `#` hint lines; None when unreadable or empty.
fn read_commit_template(root: &Path, path: &str) -> Option<String> {
    let path = match path.strip_prefix("~/") {
        Some(rest) => PathBuf::from(std::env::var_os("HOME")?).join(rest),
        None => root.join(path),
    };
    if std::fs::metadata(&path).ok()?.len() > 64 * 1024 {
        return None;
    }
    let text = std::fs::read_to_string(path).ok()?;
    let kept: Vec<&str> = text.lines().filter(|l| !l.starts_with('#')).collect();
    let body = kept.join("\n").trim().to_string();
    (!body.is_empty()).then_some(body)
}

pub(crate) async fn commit_config(root: PathBuf) -> CommitConfig {
    off_runtime(usize::MAX, move || {
        let Ok(repo) = Repository::open(&root) else {
            return CommitConfig::default();
        };
        let Ok(mut cfg) = repo.config() else {
            return CommitConfig::default();
        };
        let Ok(snap) = cfg.snapshot() else {
            return CommitConfig::default();
        };
        let gpgsign = snap
            .get_string("commit.gpgsign")
            .ok()
            .is_some_and(|v| v.trim().eq_ignore_ascii_case("true"));
        let format = snap
            .get_string("gpg.format")
            .ok()
            .map(|v| v.trim().to_string())
            .filter(|f| matches!(f.as_str(), "openpgp" | "ssh" | "x509"));
        let signing_key = snap
            .get_string("user.signingkey")
            .ok()
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty());
        let text = |k: &str| {
            snap.get_string(k)
                .ok()
                .map(|v| v.trim().to_string())
                .filter(|v| !v.is_empty())
        };
        CommitConfig {
            gpgsign,
            format,
            signing_key,
            user_name: text("user.name"),
            user_email: text("user.email"),
            template: text("commit.template").and_then(|p| read_commit_template(&root, &p)),
        }
    })
    .await
    .unwrap_or_default()
}

#[cfg(unix)]
type FileStamp = (u64, i64, i64, u64);
#[cfg(not(unix))]
type FileStamp = (u64, u64);

#[cfg(unix)]
fn file_stamp(p: &Path) -> Option<FileStamp> {
    use std::os::unix::fs::MetadataExt;
    let m = std::fs::metadata(p).ok()?;
    Some((m.len(), m.mtime(), m.mtime_nsec(), m.ino()))
}

#[cfg(not(unix))]
fn file_stamp(p: &Path) -> Option<FileStamp> {
    let m = std::fs::metadata(p).ok()?;
    let mt = m
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    Some((m.len(), mt))
}

type HooksKey = (Option<FileStamp>, Option<FileStamp>, Option<FileStamp>);

/// Check if `core.hooksPath` points inside the worktree, cached by the stat
/// stamp of `<common>/config`, `<git_dir>/config.worktree`, and `~/.gitconfig`.
pub(crate) async fn core_hooks_path_in_worktree(root: PathBuf) -> bool {
    static CACHE: OnceLock<Mutex<HashMap<PathBuf, (HooksKey, bool)>>> = OnceLock::new();
    off_runtime(usize::MAX, move || {
        let gd = git_dir_fs(&root);
        let common = common_dir_fs(&root);
        let local_stamp = common
            .as_deref()
            .and_then(|c| file_stamp(&c.join("config")));
        let wt_stamp = gd
            .as_deref()
            .filter(|g| Some(*g) != common.as_deref())
            .and_then(|g| file_stamp(&g.join("config.worktree")));
        let global_stamp =
            std::env::var_os("HOME").and_then(|h| file_stamp(&Path::new(&h).join(".gitconfig")));
        let key: HooksKey = (local_stamp, wt_stamp, global_stamp);

        let cache = CACHE.get_or_init(Default::default);
        if let Some((cached_key, val)) = cache
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(&root)
            .copied()
        {
            if cached_key == key {
                return val;
            }
        }

        let val = (|| -> Option<bool> {
            let repo = Repository::open(&root).ok()?;
            let mut cfg = repo.config().ok()?;
            let snap = cfg.snapshot().ok()?;
            let hooks = snap
                .get_string("core.hooksPath")
                .ok()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())?;
            let top = repo.workdir().and_then(|p| p.to_str());
            Some(crate::hooks::hooks_path_inside(&hooks, top))
        })()
        .unwrap_or(false);

        let mut map = cache.lock().unwrap_or_else(|p| p.into_inner());
        if map.len() >= 256 && !map.contains_key(&root) {
            map.clear();
        }
        map.insert(root, (key, val));
        val
    })
    .await
    .unwrap_or(false)
}

/// Resolve the push-preflight base ref and target existence in ONE `git2` open.
pub(crate) async fn resolve_preflight_base(
    root: PathBuf,
    remote: Option<String>,
    branch: Option<String>,
    target_ref: String,
) -> Option<String> {
    off_runtime(usize::MAX, move || {
        let repo = Repository::open(&root).ok()?;
        let mut candidates: Vec<String> = Vec::new();
        if let (Some(r), Some(b)) = (remote.as_deref(), branch.as_deref()) {
            candidates.push(format!("refs/remotes/{r}/{b}"));
        }
        if target_ref == "HEAD" {
            // Equivalent of `@{upstream}`: current branch's upstream ref.
            if !repo.head_detached().unwrap_or(true) {
                if let Ok(head) = repo.head() {
                    let branch_obj = git2::Branch::wrap(head);
                    if let Ok(up) = branch_obj.upstream() {
                        if let Ok(name) = up.get().name() {
                            candidates.push(name.to_string());
                        }
                    }
                }
            }
        } else if let Some(b) = branch.as_deref() {
            if let Ok(br) = repo.find_branch(b, BranchType::Local) {
                if let Ok(up) = br.upstream() {
                    if let Ok(name) = up.get().name() {
                        candidates.push(name.to_string());
                    }
                }
            }
        }
        let fallback_remote = remote.as_deref().unwrap_or("origin");
        if let Some(b) = branch.as_deref() {
            candidates.push(format!("refs/remotes/{fallback_remote}/{b}"));
        }
        candidates.push(format!("refs/remotes/{fallback_remote}/HEAD"));
        candidates.push(format!("refs/remotes/{fallback_remote}/main"));
        candidates.push(format!("refs/remotes/{fallback_remote}/master"));

        candidates
            .into_iter()
            .find(|cand| peel_rev_to_commit_oid(&repo, cand).is_some())
    })
    .await
    .ok()
    .flatten()
}

/// Resolve the push-preflight target ref (`(target_ref, branch_name, exists)`)
/// in ONE `git2` open.
pub(crate) async fn resolve_preflight_target(
    root: PathBuf,
    branch_opt: Option<String>,
) -> Result<(String, Option<String>, bool)> {
    off_runtime(usize::MAX, move || {
        let Ok(repo) = Repository::open(&root) else {
            return Ok(("HEAD".to_string(), None, false));
        };
        if let Some(b) = branch_opt {
            let full = format!("refs/heads/{b}");
            if peel_rev_to_commit_oid(&repo, &full).is_some() {
                return Ok((full, Some(b), true));
            }
            if peel_rev_to_commit_oid(&repo, &b).is_some() {
                return Ok((b.clone(), Some(b), true));
            }
            return Err(Error::Invalid(format!("branch '{b}' not found")));
        }
        let head_exists = repo
            .head()
            .ok()
            .and_then(|h| h.peel_to_commit().ok())
            .is_some();
        let bname = if repo.head_detached().unwrap_or(true) {
            None
        } else {
            repo.head().ok().and_then(|h| {
                h.name()
                    .ok()
                    .and_then(|n| n.strip_prefix("refs/heads/"))
                    .map(str::to_string)
            })
        };
        Ok(("HEAD".to_string(), bname, head_exists))
    })
    .await?
}

/// Fast single-worktree path: if `.git` is a directory and `.git/worktrees`
/// does not exist or is empty, there are no linked worktrees — read the main
/// worktree's HEAD and branch in-process via `libgit2` (0 git spawns).
/// Returns `None` when linked worktrees exist or `libgit2` cannot open the repo.
pub(crate) async fn single_worktree_fast(root: PathBuf) -> Option<Vec<WorktreeInfo>> {
    off_runtime(usize::MAX, move || {
        let dot_git = root.join(".git");
        let meta = std::fs::symlink_metadata(&dot_git).ok()?;
        if !meta.is_dir() {
            return None;
        }
        let wt_dir = dot_git.join("worktrees");
        if let Ok(mut rd) = std::fs::read_dir(&wt_dir) {
            if rd.next().is_some() {
                return None;
            }
        }
        let repo = Repository::open(&root).ok()?;
        let workdir = repo.workdir().unwrap_or(&root);
        let canon = std::fs::canonicalize(workdir).unwrap_or_else(|_| workdir.to_path_buf());
        let (head, branch) = match repo.find_reference("HEAD") {
            Ok(h) => {
                let branch = match h.kind() {
                    Some(git2::ReferenceType::Symbolic) => h
                        .symbolic_target()
                        .ok()
                        .flatten()
                        .and_then(|t| t.strip_prefix("refs/heads/"))
                        .filter(|s| !s.is_empty())
                        .map(str::to_string),
                    _ => None,
                };
                let sha = h
                    .peel_to_commit()
                    .map(|c| c.id().to_string())
                    .unwrap_or_default();
                (sha, branch)
            }
            Err(_) => (String::new(), None),
        };
        Some(vec![WorktreeInfo {
            path: canon.to_string_lossy().into_owned(),
            head,
            branch,
            is_main: true,
            locked: false,
            lock_reason: None,
            ..WorktreeInfo::default()
        }])
    })
    .await
    .ok()
    .flatten()
}

/// In-process `worktree_refs` (local branch tracking + remote branch names +
/// default branch name) in ONE `libgit2` open (0 git spawns).
/// Returns `None` when `libgit2` cannot open the repo so the caller falls back
/// to `git for-each-ref`.
pub(crate) async fn worktree_refs_fast(
    root: PathBuf,
) -> Option<(
    HashMap<String, (String, String)>,
    Vec<String>,
    Option<String>,
)> {
    off_runtime(usize::MAX, move || {
        let repo = Repository::open(&root).ok()?;
        let mut tracking: HashMap<String, (String, String)> = HashMap::new();
        let mut remote_refs: Vec<String> = Vec::new();
        if let Ok(refs) = repo.references() {
            for r in refs.flatten() {
                let Ok(full) = r.name().map(str::to_string) else {
                    continue;
                };
                if let Some(name) = full.strip_prefix("refs/heads/") {
                    let oid = r.peel_to_commit().ok().map(|c| c.id());
                    let branch = git2::Branch::wrap(r);
                    let (up, track) = match branch.upstream() {
                        Ok(up_branch) => {
                            let up_full = up_branch.get().name().unwrap_or("");
                            let up_short = up_full
                                .strip_prefix("refs/remotes/")
                                .or_else(|| up_full.strip_prefix("refs/heads/"))
                                .unwrap_or(up_full)
                                .to_string();
                            let up_oid = up_branch.get().peel_to_commit().ok().map(|c| c.id());
                            let track = match (oid, up_oid) {
                                (Some(a), Some(b)) => match cached_ahead_behind(&repo, a, b) {
                                    Some((0, 0)) | None => String::new(),
                                    Some((ahead, 0)) => format!("ahead {ahead}"),
                                    Some((0, behind)) => format!("behind {behind}"),
                                    Some((ahead, behind)) => {
                                        format!("ahead {ahead}, behind {behind}")
                                    }
                                },
                                _ => String::new(),
                            };
                            (up_short, track)
                        }
                        Err(_) => {
                            let up_short = repo
                                .branch_upstream_name(&full)
                                .ok()
                                .and_then(|buf| {
                                    let s = buf.as_str().ok()?;
                                    let short = s
                                        .strip_prefix("refs/remotes/")
                                        .or_else(|| s.strip_prefix("refs/heads/"))
                                        .unwrap_or(s);
                                    (!short.is_empty()).then(|| short.to_string())
                                })
                                .unwrap_or_default();
                            let track = if up_short.is_empty() {
                                String::new()
                            } else {
                                "gone".to_string()
                            };
                            (up_short, track)
                        }
                    };
                    tracking.insert(name.to_string(), (up, track));
                } else if let Some(short) = full.strip_prefix("refs/remotes/") {
                    if !short.ends_with("/HEAD") {
                        remote_refs.push(short.to_string());
                    }
                }
            }
        }
        let base_name = default_branch_in_repo(&repo);
        Some((tracking, remote_refs, base_name))
    })
    .await
    .ok()
    .flatten()
}

/// In-process `libgit2::Revwalk` fast path for unfiltered log queries
/// (`!follow && path.is_none() && grep.is_none() && author.is_none()`).
/// Seeds from ALL `refs/*` (branches, remotes, tags, stashes, and custom refs)
/// when `all == true` so it matches `git log --all --date-order` and supports
/// `until` jump-to-commit with identical page offsets.
/// Returns `None` if `libgit2` cannot open the repo (e.g. SHA-256) so the
/// caller falls back cleanly to system `git log`.
struct CachedLogWalk {
    key: (PathBuf, bool, u64),
    decos: Arc<HashMap<Oid, Vec<String>>>,
    oids: Arc<Vec<Oid>>,
    complete: bool,
}

fn log_walk_cache() -> &'static Mutex<VecDeque<CachedLogWalk>> {
    static C: OnceLock<Mutex<VecDeque<CachedLogWalk>>> = OnceLock::new();
    C.get_or_init(|| Mutex::new(VecDeque::new()))
}

fn commit_info_from(
    repo: &Repository,
    oid: Oid,
    decos: &HashMap<Oid, Vec<String>>,
) -> Option<CommitInfo> {
    let commit = repo.find_commit(oid).ok()?;
    let sha = oid.to_string();
    let short_sha = sha[..7.min(sha.len())].to_string();
    let author = String::from_utf8_lossy(commit.author().name_bytes()).into_owned();
    let date =
        chrono::DateTime::from_timestamp(commit.author().when().seconds(), 0).unwrap_or_default();
    let subject = commit
        .summary_bytes()
        .map(|b| String::from_utf8_lossy(b).into_owned())
        .unwrap_or_default();
    let parents = commit.parent_ids().map(|p| p.to_string()).collect();
    let refs = decos.get(&oid).cloned().unwrap_or_default();
    Some(CommitInfo {
        sha,
        short_sha,
        author,
        date,
        subject,
        parents,
        refs,
    })
}

pub(crate) async fn log_fast(
    root: PathBuf,
    limit: u32,
    skip: u32,
    all: bool,
    until: Option<String>,
) -> Option<Result<Vec<CommitInfo>>> {
    off_runtime(usize::MAX, move || {
        let stat_stamp =
            match crate::fast_cache::get_log_fast_cached(&root, all, limit, skip, until.as_deref())
            {
                Ok(hit) => return Some(Ok(hit)),
                Err(stamp) => stamp,
            };
        let Ok(repo) = Repository::open(&root) else {
            return None;
        };

        let mut decos: HashMap<Oid, Vec<String>> = HashMap::new();
        let mut all_tips: Vec<Oid> = Vec::new();
        let mut head_branch: Option<String> = None;
        let mut fp_refs: Vec<(String, Oid)> = Vec::new();

        if let Ok(head_ref) = repo.find_reference("HEAD") {
            let head_oid = head_ref.peel_to_commit().ok().map(|c| c.id());
            if let Some(oid) = head_oid {
                all_tips.push(oid);
                fp_refs.push(("HEAD".to_string(), oid));
                match head_ref.kind() {
                    Some(git2::ReferenceType::Symbolic) => {
                        if let Some(bname) = head_ref
                            .symbolic_target()
                            .ok()
                            .flatten()
                            .and_then(|t| t.strip_prefix("refs/heads/"))
                            .filter(|s| !s.is_empty())
                        {
                            decos
                                .entry(oid)
                                .or_default()
                                .push(format!("HEAD -> {bname}"));
                            head_branch = Some(bname.to_string());
                        } else {
                            decos.entry(oid).or_default().push("HEAD".to_string());
                        }
                    }
                    _ => {
                        decos.entry(oid).or_default().push("HEAD".to_string());
                    }
                }
            }
        }

        if let Ok(refs) = repo.references() {
            for r in refs.flatten() {
                let Ok(full) = r.name().map(str::to_string) else {
                    continue;
                };
                if let Some(name) = full.strip_prefix("refs/heads/") {
                    if let Ok(c) = r.peel_to_commit() {
                        let oid = c.id();
                        if all {
                            all_tips.push(oid);
                        }
                        if head_branch.as_deref() != Some(name) {
                            decos.entry(oid).or_default().push(name.to_string());
                        }
                        fp_refs.push((full, oid));
                    }
                } else if let Some(name) = full.strip_prefix("refs/remotes/") {
                    if let Ok(c) = r.peel_to_commit() {
                        let oid = c.id();
                        if all {
                            all_tips.push(oid);
                        }
                        decos.entry(oid).or_default().push(name.to_string());
                        fp_refs.push((full, oid));
                    }
                } else if let Some(name) = full.strip_prefix("refs/tags/") {
                    if let Ok(c) = r.peel_to_commit() {
                        let oid = c.id();
                        if all {
                            all_tips.push(oid);
                        }
                        decos.entry(oid).or_default().push(format!("tag: {name}"));
                        fp_refs.push((full, oid));
                    }
                } else if full.starts_with("refs/") && !full.starts_with("refs/otto/") {
                    // refs/otto/* (Recovery's kept tips, PR review heads) is not
                    // history, as `--exclude=refs/otto/*` keeps it off git's walk.
                    if let Ok(c) = r.peel_to_commit() {
                        let oid = c.id();
                        if all {
                            all_tips.push(oid);
                        }
                        fp_refs.push((full, oid));
                        decos
                            .entry(oid)
                            .or_default()
                            .push(r.name().unwrap_or_default().to_string());
                    }
                }
            }
        }

        fp_refs.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
        let refs_fp = {
            let mut h = std::collections::hash_map::DefaultHasher::new();
            head_branch.hash(&mut h);
            for (name, oid) in &fp_refs {
                name.hash(&mut h);
                oid.as_bytes().hash(&mut h);
            }
            h.finish()
        };
        let cache_key = (root.clone(), all, refs_fp);
        let skip_n = skip as usize;
        let max_records = if until.is_some() || limit == 0 {
            usize::MAX
        } else {
            limit as usize
        };

        if until.is_none() {
            let hit = {
                let mut cache = log_walk_cache().lock().unwrap_or_else(|p| p.into_inner());
                cache
                    .iter()
                    .position(|e| {
                        e.key == cache_key
                            && (e.complete
                                || (limit > 0
                                    && e.oids.len() >= skip_n.saturating_add(max_records)))
                    })
                    .and_then(|idx| {
                        let entry = cache.remove(idx)?;
                        let decos_arc = Arc::clone(&entry.decos);
                        let oids_arc = Arc::clone(&entry.oids);
                        cache.push_back(entry);
                        Some((decos_arc, oids_arc))
                    })
            };
            if let Some((cached_decos, cached_oids)) = hit {
                let start = skip_n.min(cached_oids.len());
                let end = start.saturating_add(max_records).min(cached_oids.len());
                let mut out = Vec::with_capacity(end - start);
                for &oid in &cached_oids[start..end] {
                    out.push(commit_info_from(&repo, oid, &cached_decos)?);
                }
                if let Some(stamp) = stat_stamp {
                    crate::fast_cache::put_log_fast_cached(
                        root,
                        all,
                        limit,
                        skip,
                        until,
                        stamp,
                        out.clone(),
                    );
                }
                return Some(Ok(out));
            }
        }

        let Ok(mut walk) = repo.revwalk() else {
            return None;
        };
        if all {
            if all_tips.is_empty() {
                return Some(Ok(Vec::new()));
            }
            if walk.set_sorting(Sort::TOPOLOGICAL | Sort::TIME).is_err() {
                return None;
            }
            let mut seen_tips: HashSet<Oid> = HashSet::with_capacity(all_tips.len());
            for oid in all_tips {
                if seen_tips.insert(oid) {
                    let _ = walk.push(oid);
                }
            }
        } else {
            if walk.set_sorting(Sort::TIME).is_err() {
                return None;
            }
            match walk.push_head() {
                Ok(()) => {}
                Err(e)
                    if matches!(
                        e.code(),
                        git2::ErrorCode::UnbornBranch | git2::ErrorCode::NotFound
                    ) =>
                {
                    return Some(Ok(Vec::new()));
                }
                Err(_) => return None,
            }
        }

        if until.is_none() {
            const CACHE_OID_CAP: usize = 20_000;
            let want_end = if limit == 0 {
                usize::MAX
            } else {
                skip_n.saturating_add(max_records)
            };
            let collect_cap = want_end.max(2_000);
            let mut collected: Vec<Oid> = Vec::with_capacity(collect_cap.min(4_096));
            let mut complete = true;
            for oid_res in walk {
                let Ok(oid) = oid_res else {
                    return None;
                };
                collected.push(oid);
                if collected.len() >= collect_cap {
                    complete = false;
                    break;
                }
            }
            let start = skip_n.min(collected.len());
            let end = start.saturating_add(max_records).min(collected.len());
            let mut out = Vec::with_capacity(end - start);
            for &oid in &collected[start..end] {
                out.push(commit_info_from(&repo, oid, &decos)?);
            }
            if collected.len() <= CACHE_OID_CAP {
                let mut cache = log_walk_cache().lock().unwrap_or_else(|p| p.into_inner());
                cache.retain(|e| e.key != cache_key);
                if cache.len() >= 8 {
                    cache.pop_front();
                }
                cache.push_back(CachedLogWalk {
                    key: cache_key,
                    decos: Arc::new(decos),
                    oids: Arc::new(collected),
                    complete,
                });
            }
            if let Some(stamp) = stat_stamp {
                crate::fast_cache::put_log_fast_cached(
                    root,
                    all,
                    limit,
                    skip,
                    until,
                    stamp,
                    out.clone(),
                );
            }
            return Some(Ok(out));
        }

        let cap = (limit as usize).min(10_000);
        let mut out = Vec::with_capacity(cap);
        let mut seen_until = false;
        let min_records = limit as usize;
        for oid_res in walk.skip(skip_n).take(max_records) {
            let Ok(oid) = oid_res else {
                return None;
            };
            let info = commit_info_from(&repo, oid, &decos)?;
            if let Some(ref target) = until {
                if !seen_until && info.sha.starts_with(target.as_str()) {
                    seen_until = true;
                }
            }
            out.push(info);
            if until.is_some() && seen_until && out.len() >= min_records {
                break;
            }
        }
        if let Some(stamp) = stat_stamp {
            crate::fast_cache::put_log_fast_cached(
                root,
                all,
                limit,
                skip,
                until,
                stamp,
                out.clone(),
            );
        }
        Some(Ok(out))
    })
    .await
    .ok()
    .flatten()
}

#[cfg(test)]
mod tests {
    use std::path::Path;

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

    #[tokio::test]
    async fn a_paused_rebase_says_which_commit_it_stopped_at() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("repo");
        git(tmp.path(), &["init", "-q", "-b", "main", "repo"]);
        std::fs::write(dir.join("f"), "base\n").unwrap();
        git(&dir, &["add", "-A"]);
        git(&dir, &["commit", "-qm", "base"]);
        git(&dir, &["switch", "-qc", "feat"]);
        for i in 1..=5 {
            if i == 3 {
                std::fs::write(dir.join("f"), "feat\n").unwrap();
            } else {
                std::fs::write(dir.join(format!("c{i}")), "x").unwrap();
            }
            git(&dir, &["add", "-A"]);
            git(&dir, &["commit", "-qm", &format!("c{i}")]);
        }
        git(&dir, &["switch", "-q", "main"]);
        std::fs::write(dir.join("f"), "main\n").unwrap();
        git(&dir, &["commit", "-qam", "main moves"]);
        git(&dir, &["switch", "-q", "feat"]);
        let out = std::process::Command::new("git")
            .current_dir(&dir)
            .args(["-c", "user.email=o@t.l", "-c", "user.name=O"])
            .args(["-c", "commit.gpgsign=false", "rebase", "main"])
            .output()
            .unwrap();
        assert!(!out.status.success(), "the rebase stops at c3");

        let st = crate::local::LocalGit::new(&dir)
            .merge_status()
            .await
            .unwrap();
        let step = st.step.expect("a rebase step");
        assert_eq!((step.index, step.total), (3, 5));
        assert_eq!(step.subject.as_deref(), Some("c3"));
        assert_eq!(step.reason, "conflict");
        assert!(super::rebase_step(tmp.path().to_path_buf(), false)
            .await
            .is_none());
    }

    #[tokio::test]
    async fn conflict_sides_come_from_the_index_not_the_markers() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("repo");
        git(tmp.path(), &["init", "-q", "-b", "main", "repo"]);
        std::fs::write(dir.join("f"), "base\n").unwrap();
        git(&dir, &["add", "-A"]);
        git(&dir, &["commit", "-qm", "base"]);
        git(&dir, &["switch", "-qc", "feat"]);
        std::fs::write(dir.join("f"), "theirs\n").unwrap();
        git(&dir, &["commit", "-qam", "feat"]);
        git(&dir, &["switch", "-q", "main"]);
        std::fs::write(dir.join("f"), "ours\n").unwrap();
        git(&dir, &["commit", "-qam", "main"]);
        let merge = std::process::Command::new("git")
            .current_dir(&dir)
            .args(["-c", "user.email=o@t.l", "-c", "user.name=O"])
            .args(["-c", "merge.conflictStyle=zdiff3", "merge", "feat"])
            .output()
            .unwrap();
        assert_eq!(merge.status.code(), Some(1), "expected conflict: {merge:?}");
        // The person deletes the markers by hand.
        std::fs::write(dir.join("f"), "hand edit\n").unwrap();

        let cf = crate::local::LocalGit::new(&dir)
            .conflict_file("f")
            .await
            .unwrap();
        let s = cf.stages.expect("three sides from the index");
        assert_eq!(s.base.as_deref(), Some("base\n"));
        assert_eq!(s.ours.as_deref(), Some("ours\n"));
        assert_eq!(s.theirs.as_deref(), Some("theirs\n"));
        assert!(super::conflict_stages(dir, "other".into()).await.is_none());
    }

    #[tokio::test]
    async fn refs_summary_marks_a_branch_whose_upstream_was_deleted() {
        let tmp = tempfile::tempdir().unwrap();
        let (bare, dir) = (tmp.path().join("origin.git"), tmp.path().join("repo"));
        git(tmp.path(), &["init", "-q", "--bare", "origin.git"]);
        git(tmp.path(), &["init", "-q", "-b", "main", "repo"]);
        git(&dir, &["commit", "-q", "--allow-empty", "-m", "init"]);
        git(&dir, &["remote", "add", "origin", bare.to_str().unwrap()]);
        git(&dir, &["push", "-q", "-u", "origin", "main"]);
        git(&dir, &["switch", "-q", "-c", "feat"]);
        git(&dir, &["push", "-q", "-u", "origin", "feat"]);
        // Merged PR: the remote branch is deleted, the next fetch prunes it.
        git(&dir, &["push", "-q", "origin", "--delete", "feat"]);
        git(&dir, &["fetch", "-q", "--prune"]);

        let refs = super::refs_summary(dir, None).await.unwrap();
        let row = |n: &str| refs.local.iter().find(|b| b.name == n).unwrap().clone();
        assert!(row("feat").upstream_gone);
        assert_eq!(row("feat").upstream.as_deref(), Some("origin/feat"));
        assert!(!row("main").upstream_gone);
    }
}
