//! The git reads behind the Environments tab (design §9 "How it is read").
//! Branch heads and release names come from `git ls-remote`; the version
//! file and head commit come from a shallow fetch of only the linked
//! branches into a bare cache Otto owns (`<data_dir>/jenkins/env-git/
//! <repo hash>.git`, no work tree). The cache is a partial clone of its
//! `origin`: a fetch brings commits and trees but no file contents
//! (`blob:none`), and git fetches only the blobs that are read — the
//! version file at each environment's path — which is as narrow as git
//! allows (a server without filter support sends everything, which still
//! works). Nothing is ever pushed. Every git is
//! otto-git-cmd's hardened command with SSH in BatchMode (it never
//! prompts), and each one has a timeout.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use otto_core::{Error, Result};
use serde::Serialize;
use sha2::{Digest, Sha256};

/// The cache folder under the daemon's data dir.
pub const CACHE_DIR: &str = "jenkins/env-git";
/// Budget of one network git (`ls-remote`, `fetch`).
pub const NET_TIMEOUT: Duration = Duration::from_secs(30);
const LOCAL_TIMEOUT: Duration = Duration::from_secs(10);
/// Commits a compare lists at most per direction.
pub const MAX_COMMITS: usize = 100;

/// One writer in the cache at a time: fetches, [`clear_cache`] and
/// Settings → Storage's clean-up.
pub static LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Reads one repository through the cache under `root`.
pub struct Reader {
    pub root: PathBuf,
    pub net_timeout: Duration,
}

/// A branch or tag of a remote (`git ls-remote`), with its commit
/// (an annotated tag's peeled commit).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RemoteRef {
    pub name: String,
    pub kind: RefKind,
    pub commit: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RefKind {
    Branch,
    Tag,
}

/// A commit as the Environments tab shows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CommitInfo {
    pub sha: String,
    pub subject: String,
    pub author: String,
    /// Committer date, RFC 3339.
    pub date: String,
}

async fn git(dir: Option<&Path>, args: &[&str], timeout: Duration) -> Result<String> {
    let mut cmd = otto_git_cmd::hardened_command();
    cmd.env("GIT_SSH_COMMAND", "ssh -o BatchMode=yes");
    #[cfg(test)]
    otto_git_cmd::test_hermetic(cmd.as_std_mut());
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
                })
            } else {
                name.strip_prefix("refs/tags/").map(|t| RemoteRef {
                    name: t.into(),
                    kind: RefKind::Tag,
                    commit,
                })
            }
        })
        .collect()
}

/// A plain "name contains" filter: comma-separated words, any of them,
/// case-insensitive; no word = everything. Not a pattern language.
pub fn name_matches(name: &str, filter: &str) -> bool {
    let name = name.to_lowercase();
    let mut words = filter
        .split(',')
        .map(|w| w.trim().to_lowercase())
        .filter(|w| !w.is_empty())
        .peekable();
    words.peek().is_none() || words.any(|w| name.contains(&w))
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

    /// The heads of `branches` on `url`: branch → commit; a branch the
    /// remote does not have is absent.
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
    /// only the commits it does not hold yet: `depth` 1 for a deploy
    /// repository (its head is all that is read); `filter` defaults to
    /// `blob:none` (`tree:0` for a source repository's bare history).
    /// Returns the cache's git dir.
    pub async fn fetch(
        &self,
        url: &str,
        refs: &BTreeMap<String, String>,
        depth: Option<u32>,
        filter: Option<&str>,
    ) -> Result<PathBuf> {
        let _w = LOCK.lock().await;
        let dir = self.repo_dir(url);
        if !dir.join("HEAD").exists() {
            tokio::fs::create_dir_all(&dir)
                .await
                .map_err(|e| Error::Internal(format!("create {}: {e}", dir.display())))?;
            git(Some(&dir), &["init", "--bare", "-q"], LOCAL_TIMEOUT).await?;
            for (k, v) in [
                ("core.repositoryformatversion", "1"),
                ("remote.origin.url", url),
                ("remote.origin.promisor", "true"),
                ("remote.origin.partialclonefilter", "blob:none"),
                ("extensions.partialclone", "origin"),
            ] {
                git(Some(&dir), &["config", k, v], LOCAL_TIMEOUT).await?;
            }
        }
        // What the cache already holds, by the refs earlier fetches wrote
        // (an object lookup could trigger a lazy fetch in a partial clone).
        let held = git(
            Some(&dir),
            &[
                "for-each-ref",
                "--format=%(refname) %(objectname)",
                "refs/otto/",
            ],
            LOCAL_TIMEOUT,
        )
        .await?;
        let mut missing = Vec::new();
        for (name, sha) in refs {
            let local = name.strip_prefix("refs/").unwrap_or(name);
            if !held
                .lines()
                .any(|l| l == format!("refs/otto/{local} {sha}"))
            {
                let local = name.strip_prefix("refs/").unwrap_or(name);
                missing.push(format!("+{name}:refs/otto/{local}"));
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

/// `path` at commit `sha`, `None` when that commit has no such file.
/// The blob may be fetched lazily, hence the network budget.
pub async fn file_at(dir: &Path, sha: &str, path: &str) -> Option<String> {
    let spec = format!("{sha}:{path}");
    git(Some(dir), &["cat-file", "-p", &spec], NET_TIMEOUT)
        .await
        .ok()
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
    let spec = format!("{sha}^{{commit}}");
    let out = git(
        Some(dir),
        &["rev-parse", "--verify", "-q", &spec],
        LOCAL_TIMEOUT,
    )
    .await
    .ok()?;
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
    let _w = LOCK.lock().await;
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
