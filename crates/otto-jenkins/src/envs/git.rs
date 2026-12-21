//! The git reads behind the Environments tab (design §9 "How it is read").
//! Every network git costs a whole SSH handshake (about 2 s on a hosted
//! remote, and hosts refuse connection sharing), so the reads count them:
//! one shallow `git fetch` of only the linked branches — it learns their
//! heads and brings the commits and their small files, the version files
//! among them ([`DEPLOY_FILTER`]) — into a bare cache Otto
//! owns (`<data_dir>/jenkins/env-git/<repo hash>.git`, no work tree), then,
//! only when a version file did not come along (bigger than the limit),
//! one fetch of those, then local reads. The cache is a
//! partial clone of its `origin`: commits and trees but no other file
//! contents, which is as narrow as git allows (a server without filter
//! support sends everything, which still works). Release names come from
//! `git ls-remote`. Nothing is ever pushed. Every git is otto-git-cmd's
//! hardened command with SSH in BatchMode (it never prompts), and each
//! one has a timeout.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use chrono::{DateTime, Utc};
use otto_core::{Error, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// The cache folder under the daemon's data dir.
pub const CACHE_DIR: &str = "jenkins/env-git";
/// Budget of one network git (`ls-remote`, `fetch`).
pub const NET_TIMEOUT: Duration = Duration::from_secs(30);
const LOCAL_TIMEOUT: Duration = Duration::from_secs(10);
/// The filter of a deploy repository's branch fetch, heads or 100 commits
/// of history: the files up to 32 KB come along, so the version files (a
/// few KB) ride in the fetch that learns the heads (one network git, not
/// two), while rendered manifests and bundles stay out. A version file over
/// it comes in a second fetch, as before.
pub const DEPLOY_FILTER: &str = "blob:limit=32k";

/// Commits a compare lists at most per direction.
pub const MAX_COMMITS: usize = 100;

/// The cache's owners: every fetch holds it shared (and its repository's
/// own writer lock, see [`writer`]), [`clear_cache`] and Settings →
/// Storage's clean-up exclusively. A long fetch of one repository (a
/// source repository's first history) so never holds up another's.
pub static LOCK: tokio::sync::RwLock<()> = tokio::sync::RwLock::const_new(());

/// One writer per cache repository, under a shared [`LOCK`].
async fn writer(
    dir: &Path,
) -> (
    tokio::sync::RwLockReadGuard<'static, ()>,
    tokio::sync::OwnedMutexGuard<()>,
) {
    let shared = LOCK.read().await;
    (shared, REPOS.lock(dir).await)
}

/// The writer lock of each cache repository, by its git dir.
pub(super) static REPOS: otto_core::keyed_lock::KeyedLocks<PathBuf> =
    otto_core::keyed_lock::KeyedLocks::new();

/// Reads one repository through the cache under `root`.
#[derive(Clone)]
pub struct Reader {
    pub root: PathBuf,
    pub net_timeout: Duration,
}

/// A branch or tag of a remote (`git ls-remote`), with its commit
/// (an annotated tag's peeled commit).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteRef {
    pub name: String,
    pub kind: RefKind,
    pub commit: String,
    /// An annotated tag's own date, else its commit's committer date; known
    /// once the cache holds the ref ([`ref_dates`]).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub date: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RefKind {
    Branch,
    Tag,
}

/// A commit as the Environments tab shows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommitInfo {
    pub sha: String,
    pub subject: String,
    pub author: String,
    /// Committer date, RFC 3339.
    pub date: String,
}

async fn git(dir: Option<&Path>, args: &[&str], timeout: Duration) -> Result<String> {
    run(dir, args, timeout, true).await
}

/// [`git`]; `lazy: false` = a missing object is an error, never a fetch.
async fn run(dir: Option<&Path>, args: &[&str], timeout: Duration, lazy: bool) -> Result<String> {
    let mut cmd = otto_git_cmd::hardened_command();
    cmd.env("GIT_SSH_COMMAND", "ssh -o BatchMode=yes");
    if !lazy {
        cmd.env("GIT_NO_LAZY_FETCH", "1");
    }
    #[cfg(test)]
    otto_git_cmd::test_hermetic(cmd.as_std_mut());
    #[cfg(test)]
    cmd.env("GIT_SSH_COMMAND", super::tests::FAKE_SSH)
        .env("GIT_SSH_VARIANT", "simple");
    if let Some(d) = dir {
        cmd.arg("--git-dir").arg(d);
    }
    cmd.args(args);
    let verb = args.first().copied().unwrap_or("git");
    let out = tokio::time::timeout(timeout, cmd.output())
        .await
        .map_err(|_| Error::Upstream(format!("git {verb} timed out after {timeout:?}")))?
        .map_err(|e| Error::Internal(format!("git {verb}: {e}")))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        let line = err
            .lines()
            .map(str::trim)
            .find(|l| !l.is_empty())
            .unwrap_or("failed");
        // A URL typed with a credential in it must not come back in an error.
        let line = otto_core::redact::redact_text(line).value;
        return Err(Error::Upstream(format!("git {verb}: {line}")));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// `git ls-remote` output as `(ref, commit)`, an annotated tag's peeled
/// line (`refs/tags/x^{}`) replacing the tag object's own.
pub fn parse_ls_remote(out: &str) -> Vec<(String, String)> {
    let mut refs: Vec<(String, String)> = Vec::new();
    for line in out.lines() {
        let Some((sha, name)) = line.split_once('\t') else {
            continue;
        };
        let (sha, name) = (sha.trim(), name.trim());
        if sha.len() < 40 || !sha.bytes().all(|b| b.is_ascii_hexdigit()) {
            continue;
        }
        if let Some(tag) = name.strip_suffix("^{}") {
            if let Some(r) = refs.iter_mut().find(|(n, _)| n == tag) {
                r.1 = sha.to_string();
                continue;
            }
        }
        refs.push((name.to_string(), sha.to_string()));
    }
    refs
}

/// The heads, branches and tags of `out` as [`RemoteRef`]s.
pub fn remote_refs(out: &str) -> Vec<RemoteRef> {
    parse_ls_remote(out)
        .into_iter()
        .filter_map(|(name, commit)| {
            if let Some(b) = name.strip_prefix("refs/heads/") {
                Some(RemoteRef {
                    name: b.into(),
                    kind: RefKind::Branch,
                    commit,
                    date: None,
                })
            } else {
                name.strip_prefix("refs/tags/").map(|t| RemoteRef {
                    name: t.into(),
                    kind: RefKind::Tag,
                    commit,
                    date: None,
                })
            }
        })
        .collect()
}

/// A plain "name contains" filter: comma-separated words, any of them,
/// case-insensitive; no word = everything. Not a pattern language.
pub fn name_matches(name: &str, filter: &str) -> bool {
    let mut any_word = false;
    let mut name_lower: Option<String> = None;
    for raw in filter.split(',') {
        let word = raw.trim();
        if word.is_empty() {
            continue;
        }
        any_word = true;
        if word.is_ascii() {
            if crate::reads::contains_ascii_ci(name, word) {
                return true;
            }
        } else {
            let nl = name_lower.get_or_insert_with(|| name.to_lowercase());
            if nl.contains(&word.to_lowercase()) {
                return true;
            }
        }
    }
    !any_word
}

impl Reader {
    pub fn new(data_dir: &Path) -> Self {
        Self {
            root: data_dir.join(CACHE_DIR),
            net_timeout: NET_TIMEOUT,
        }
    }

    /// The cache's git dir for `url` (it may not exist yet).
    pub fn repo_dir(&self, url: &str) -> PathBuf {
        let hash = hex::encode(Sha256::digest(url.as_bytes()));
        self.root.join(format!("{}.git", &hash[..16]))
    }

    /// The heads of `branches` on `url` (`ls-remote`): branch → commit; a
    /// branch the remote does not have is absent.
    pub async fn heads(&self, url: &str, branches: &[String]) -> Result<BTreeMap<String, String>> {
        let pats: Vec<String> = branches.iter().map(|b| format!("refs/heads/{b}")).collect();
        let mut args = vec!["ls-remote", "--heads", "--", url];
        args.extend(pats.iter().map(String::as_str));
        let out = git(None, &args, self.net_timeout).await?;
        // A pattern matches a ref's tail: keep exact names only.
        Ok(parse_ls_remote(&out)
            .into_iter()
            .filter_map(|(r, sha)| {
                let b = r.strip_prefix("refs/heads/")?;
                branches
                    .iter()
                    .any(|x| x == b)
                    .then(|| (b.to_string(), sha))
            })
            .collect())
    }

    /// Every branch and tag of `url` (names and commits; no fetch).
    pub async fn refs(&self, url: &str) -> Result<Vec<RemoteRef>> {
        let out = git(
            None,
            &["ls-remote", "--heads", "--tags", "--", url],
            self.net_timeout,
        )
        .await?;
        Ok(remote_refs(&out))
    }

    /// Bring `refs` (full ref name → commit) of `url` into the cache, fetching
    /// only the commits it does not hold yet: `depth` for a deploy
    /// repository read through `ls-remote`; `filter` defaults to
    /// `blob:none` (`tree:0` for a source repository's bare history).
    /// Returns the cache's git dir.
    pub async fn fetch(
        &self,
        url: &str,
        refs: &BTreeMap<String, String>,
        depth: Option<u32>,
        filter: Option<&str>,
    ) -> Result<PathBuf> {
        let dir = self.repo_dir(url);
        let _w = writer(&dir).await;
        init(&dir, url).await?;
        // What the cache already holds, by the refs earlier fetches wrote
        // (an object lookup could trigger a lazy fetch in a partial clone);
        // an annotated tag by its peeled commit, as `ls-remote` gives it.
        let held = git(
            Some(&dir),
            &[
                "for-each-ref",
                "--format=%(refname) %(objectname) %(*objectname)",
                "refs/otto/",
            ],
            LOCAL_TIMEOUT,
        )
        .await?;
        let held: Vec<Vec<&str>> = held.lines().map(|l| l.split(' ').collect()).collect();
        let mut missing = Vec::new();
        for (name, sha) in refs {
            let local = format!("refs/otto/{}", name.strip_prefix("refs/").unwrap_or(name));
            if !held
                .iter()
                .any(|h| h[0] == local && h[1..].contains(&sha.as_str()))
            {
                missing.push(format!("+{name}:{local}"));
            }
        }
        if missing.is_empty() {
            return Ok(dir);
        }
        let depth = depth.map(|d| format!("--depth={d}"));
        let filter = format!("--filter={}", filter.unwrap_or("blob:none"));
        let mut args = vec!["fetch", "--no-tags", "-q", &filter];
        args.extend(depth.as_deref());
        args.extend(["--", "origin"]);
        args.extend(missing.iter().map(String::as_str));
        git(Some(&dir), &args, self.net_timeout).await?;
        Ok(dir)
    }

    /// One fetch of `branches` of `url` at `depth` ([`DEPLOY_FILTER`]): it learns
    /// their heads and brings what the cache lacks, so its refs
    /// ([`local_heads`]) are the heads. Fails as a whole, fetching nothing,
    /// when the remote lacks one of them ([`is_missing_ref`]).
    pub async fn fetch_branches(
        &self,
        url: &str,
        branches: &[&str],
        depth: u32,
    ) -> Result<PathBuf> {
        let dir = self.repo_dir(url);
        let _w = writer(&dir).await;
        init(&dir, url).await?;
        let filter = format!("--filter={DEPLOY_FILTER}");
        let depth = format!("--depth={depth}");
        let specs: Vec<String> = branches
            .iter()
            .map(|b| format!("+refs/heads/{b}:refs/otto/heads/{b}"))
            .collect();
        let mut args = vec!["fetch", "--no-tags", "-q", &filter, &depth, "--", "origin"];
        args.extend(specs.iter().map(String::as_str));
        git(Some(&dir), &args, self.net_timeout).await?;
        Ok(dir)
    }

    /// Drop the cache's refs of `branches` (gone from the remote), so no
    /// cached read shows their old heads.
    pub async fn forget_branches(&self, url: &str, branches: &[&str]) {
        let dir = self.repo_dir(url);
        let _w = writer(&dir).await;
        for b in branches {
            let r = format!("refs/otto/heads/{b}");
            let _ = git(Some(&dir), &["update-ref", "-d", &r], LOCAL_TIMEOUT).await;
        }
    }

    /// The blobs `oids` in one fetch (no negotiation: they are wanted by id).
    pub async fn fetch_blobs(&self, url: &str, oids: &[&str]) -> Result<()> {
        let dir = self.repo_dir(url);
        let _w = writer(&dir).await;
        let mut args = vec![
            "-c",
            "fetch.negotiationAlgorithm=noop",
            "fetch",
            "--no-tags",
            "--no-write-fetch-head",
            "-q",
            "--filter=blob:none",
            "--",
            "origin",
        ];
        args.extend(oids);
        git(Some(&dir), &args, self.net_timeout).await.map(drop)
    }
}

/// Create the cache repository for `url` at `dir` unless it exists.
async fn init(dir: &Path, url: &str) -> Result<()> {
    if dir.join("HEAD").exists() {
        return Ok(());
    }
    tokio::fs::create_dir_all(dir)
        .await
        .map_err(|e| Error::Internal(format!("create {}: {e}", dir.display())))?;
    git(Some(dir), &["init", "--bare", "-q"], LOCAL_TIMEOUT).await?;
    for (k, v) in [
        ("core.repositoryformatversion", "1"),
        ("remote.origin.url", url),
        ("remote.origin.promisor", "true"),
        ("remote.origin.partialclonefilter", "blob:none"),
        ("extensions.partialclone", "origin"),
    ] {
        git(Some(dir), &["config", k, v], LOCAL_TIMEOUT).await?;
    }
    Ok(())
}

/// A fetch failed because the remote has no such branch.
pub fn is_missing_ref(e: &Error) -> bool {
    e.to_string().contains("couldn't find remote ref")
}

/// The branch heads the cache holds (branch → commit); empty without a cache.
pub async fn local_heads(dir: &Path) -> BTreeMap<String, String> {
    let args = [
        "for-each-ref",
        "--format=%(refname) %(objectname)",
        "refs/otto/heads/",
    ];
    let out = run(Some(dir), &args, LOCAL_TIMEOUT, false)
        .await
        .unwrap_or_default();
    out.lines()
        .filter_map(|l| {
            let (r, sha) = l.split_once(' ')?;
            Some((r.strip_prefix("refs/otto/heads/")?.into(), sha.into()))
        })
        .collect()
}

/// When each branch and tag the cache holds was made, by its remote name
/// (`refs/heads/…`, `refs/tags/…`): an annotated tag's date, else its
/// commit's committer date. One local git for all of them.
pub async fn ref_dates(dir: &Path) -> BTreeMap<String, DateTime<Utc>> {
    let args = [
        "for-each-ref",
        "--format=%(refname) %(creatordate:unix)",
        "refs/otto/",
    ];
    let out = run(Some(dir), &args, LOCAL_TIMEOUT, false)
        .await
        .unwrap_or_default();
    out.lines()
        .filter_map(|l| {
            let (r, secs) = l.rsplit_once(' ')?;
            let at = DateTime::from_timestamp(secs.parse().ok()?, 0)?;
            Some((format!("refs/{}", r.strip_prefix("refs/otto/")?), at))
        })
        .collect()
}

/// One commit of the cache at `dir`.
pub async fn commit(dir: &Path, sha: &str) -> Result<CommitInfo> {
    let out = git(
        Some(dir),
        &[
            "log",
            "-1",
            "--no-show-signature",
            "--format=%H%x00%s%x00%an%x00%cI",
            sha,
            "--",
        ],
        LOCAL_TIMEOUT,
    )
    .await?;
    parse_commits(&out)
        .into_iter()
        .next()
        .ok_or_else(|| Error::Upstream(format!("commit {sha} not found")))
}

/// The newest commit from `sha` that touched `path`; `None` when it is a
/// shallow history's boundary, where every file looks added.
pub async fn last_change(dir: &Path, sha: &str, path: &str) -> Option<CommitInfo> {
    let format = "--format=%H%x00%s%x00%an%x00%cI";
    let args = ["log", "-1", "--no-show-signature", format, sha, "--", path];
    let out = git(Some(dir), &args, LOCAL_TIMEOUT).await.ok()?;
    let c = parse_commits(&out).into_iter().next()?;
    let shallow = tokio::fs::read_to_string(dir.join("shallow")).await;
    let boundary = shallow.is_ok_and(|s| s.lines().any(|l| l == c.sha));
    (!boundary).then_some(c)
}

fn parse_commits(out: &str) -> Vec<CommitInfo> {
    out.lines()
        .filter_map(|l| {
            let mut f = l.split('\0');
            Some(CommitInfo {
                sha: f.next()?.to_string(),
                subject: f.next()?.to_string(),
                author: f.next()?.to_string(),
                date: f.next()?.to_string(),
            })
        })
        .collect()
}

/// `path` at commit `sha`, `None` when that commit has no such file or,
/// without `lazy`, the cache lacks its contents. With `lazy` the blob
/// may be fetched on its own, hence the network budget.
pub async fn file_at(dir: &Path, sha: &str, path: &str, lazy: bool) -> Option<String> {
    let spec = format!("{sha}:{path}");
    let budget = if lazy { NET_TIMEOUT } else { LOCAL_TIMEOUT };
    run(Some(dir), &["cat-file", "-p", &spec], budget, lazy)
        .await
        .ok()
}

/// The blob id of `path` at commit `sha` from the trees the cache holds
/// (its contents need not be there); `None` when there is no such file.
pub async fn blob_id(dir: &Path, sha: &str, path: &str) -> Option<String> {
    let spec = format!("{sha}:{path}");
    let args = ["rev-parse", "--verify", "-q", &spec];
    let out = run(Some(dir), &args, LOCAL_TIMEOUT, false).await.ok()?;
    Some(out.trim().to_string()).filter(|s| !s.is_empty())
}

/// The unified diff from blob `old` to blob `new`, each `<commit>:<path>`
/// (two environments may be two branches, two folders, or both).
pub async fn diff_blobs(dir: &Path, old: &str, new: &str) -> Result<String> {
    git(
        Some(dir),
        &[
            "diff",
            "--no-color",
            "--no-ext-diff",
            "--no-textconv",
            old,
            new,
        ],
        NET_TIMEOUT,
    )
    .await
}

/// The full commit an abbreviated `sha` names in the cache, if it has it.
pub async fn full_sha(dir: &Path, sha: &str) -> Option<String> {
    // Never fetched on its own: a lone commit without its history would
    // fetch its parents one by one.
    let spec = format!("{sha}^{{commit}}");
    let args = ["rev-parse", "--verify", "-q", &spec];
    let out = run(Some(dir), &args, LOCAL_TIMEOUT, false).await.ok()?;
    Some(out.trim().to_string()).filter(|s| !s.is_empty())
}

/// Commits reachable from `to` and not from `from`, newest first, at most
/// [`MAX_COMMITS`]; with `path`, only those touching it.
pub async fn commits_between(
    dir: &Path,
    from: &str,
    to: &str,
    path: Option<&str>,
) -> Result<Vec<CommitInfo>> {
    let range = format!("{from}..{to}");
    let max = format!("--max-count={MAX_COMMITS}");
    let mut args = vec![
        "log",
        &max,
        "--no-show-signature",
        "--format=%H%x00%s%x00%an%x00%cI",
        &range,
        "--",
    ];
    args.extend(path);
    let out = git(Some(dir), &args, LOCAL_TIMEOUT).await?;
    Ok(parse_commits(&out))
}

/// Bytes the cache holds (for the Storage settings page). Blocking walk:
/// call it off the async runtime (`spawn_blocking`).
#[allow(clippy::disallowed_methods)]
pub fn cache_usage(data_dir: &Path) -> u64 {
    fn walk(p: &Path) -> u64 {
        let Ok(rd) = std::fs::read_dir(p) else {
            return 0;
        };
        rd.flatten()
            .map(|e| match e.file_type() {
                Ok(t) if t.is_dir() => walk(&e.path()),
                Ok(_) => e.metadata().map(|m| m.len()).unwrap_or(0),
                Err(_) => 0,
            })
            .sum()
    }
    walk(&data_dir.join(CACHE_DIR))
}

/// Remove the whole cache (it is rebuilt by the next read). Returns the
/// bytes freed.
pub async fn clear_cache(data_dir: &Path) -> Result<u64> {
    let _w = LOCK.write().await;
    let root = data_dir.join(CACHE_DIR);
    let dd = data_dir.to_path_buf();
    let freed = tokio::task::spawn_blocking(move || cache_usage(&dd))
        .await
        .unwrap_or(0);
    match tokio::fs::remove_dir_all(&root).await {
        Ok(()) => Ok(freed),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(0),
        Err(e) => Err(Error::Internal(format!("clear {}: {e}", root.display()))),
    }
}

/// Trace the current scalar across first-parent changes to this exact file.
/// Skip unrelated edits. Never credit a shallow boundary, or fetch an old
/// blob over the network just for attribution.
pub async fn introduced(
    dir: &Path,
    sha: &str,
    path: &str,
    key: &str,
    version: &str,
) -> Option<CommitInfo> {
    let args = [
        "--literal-pathspecs",
        "log",
        "--first-parent",
        "-20",
        "--no-show-signature",
        "--format=%H%x00%s%x00%an%x00%cI",
        sha,
        "--",
        path,
    ];
    let out = run(Some(dir), &args, LOCAL_TIMEOUT, false).await.ok()?;
    let commits = parse_commits(&out);
    let shallow = tokio::fs::read_to_string(dir.join("shallow"))
        .await
        .unwrap_or_default();
    for c in commits {
        if shallow.lines().any(|l| l == c.sha) {
            return None;
        }
        let parent = format!("{}^1", c.sha);
        if let Some(text) = file_at(dir, &parent, path, false).await {
            if super::yaml_value(&text, key).as_deref() == Some(version) {
                continue;
            }
        } else {
            // Distinguish a file addition/root commit from an unreadable
            // blob. The tree must be present locally if there is a parent.
            let revs = run(
                Some(dir),
                &["rev-list", "--parents", "-1", &c.sha],
                LOCAL_TIMEOUT,
                false,
            )
            .await
            .ok()?;
            if revs.split_whitespace().count() > 1 {
                let files = run(
                    Some(dir),
                    &["--literal-pathspecs", "ls-tree", &parent, "--", path],
                    LOCAL_TIMEOUT,
                    false,
                )
                .await
                .ok()?;
                if !files.is_empty() {
                    return None;
                }
            }
        }
        return Some(c);
    }
    None
}
