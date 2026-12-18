//! Saved copies: the answers the daemon read from Jenkins, kept on disk so a
//! view it has read before answers at once, in this run or after a restart,
//! while a refresh runs behind. [`JenkinsClient::shared`] keeps every shared
//! read here; other callers (History rows) use the same calls.
//!
//! - [`get`] / [`put`]: a body by (identity, group, key). The identity is the
//!   client's scope (controller URL, user, a hash of the token) hashed again:
//!   no token is stored, and an answer is only found by the identity that read
//!   it. The group is the job or build path the key starts with (what an
//!   action drops at once, [`drop_group`]); the key is the read (a path, or
//!   `path#kind`).
//! - [`seal`] / [`sealed`]: a build seen finished. From then on its copies are
//!   immutable (`put(.., true)`, never refreshed); a running build's copies are
//!   mutable (answered at once, refreshed behind, replaced by every live read).
//!   A build number seen again with another start time (a deleted and
//!   recreated job) drops the group.
//! - Bounded: [`CAP_BYTES`] (oldest first) and [`MAX_AGE`] (an older copy is
//!   never served; [`prune`] removes it). Settings ▸ Storage measures and
//!   cleans the folder (category `ci-kept`).
//!
//! On disk: `<data_dir>/jenkins-kept/<identity>/<group>/<key>` (hashes), each
//! file `<0|1 immutable> <key>\n<body>`. A cache, not state: not in `otto.db`
//! (backups and the state archive stay small), and a lost file is a miss.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::OnceLock;
use std::time::{Duration, SystemTime};

use sha2::{Digest, Sha256};

use crate::client::JenkinsClient;

/// The folder under the data dir.
pub const DIR: &str = "jenkins-kept";
/// Most bytes kept on disk (past it the oldest copies go).
pub const CAP_BYTES: u64 = 256 * 1024 * 1024;
/// A copy older than this is never served (a recreated job, a renamed folder).
pub const MAX_AGE: Duration = Duration::from_secs(14 * 24 * 3600);
/// [`prune`] runs every this many puts.
const PRUNE_EVERY: usize = 500;

static ROOT: OnceLock<PathBuf> = OnceLock::new();
static PUTS: AtomicUsize = AtomicUsize::new(0);

/// Keep copies under `<data_dir>/jenkins-kept` (the first call wins; without
/// it nothing is kept). Prunes once, behind.
pub fn init(data_dir: &Path) {
    if ROOT.set(data_dir.join(DIR)).is_ok() {
        tokio::task::spawn_blocking(prune);
    }
}

fn hash(s: &str) -> String {
    hex::encode(&Sha256::digest(s.as_bytes())[..12])
}

/// The job or build path `key` starts with: `job/a/job/b/7/api/json` →
/// `job/a/job/b/7/`, `job/a/#can_build` → `job/a/`, `queue/api/json` → ``.
pub fn group_of(key: &str) -> &str {
    let mut end = 0;
    while let Some(i) = key[end..]
        .strip_prefix("job/")
        .and_then(|r| r.find('/'))
        .filter(|i| *i > 0)
    {
        end += 4 + i + 1;
    }
    match key[end..].find('/') {
        Some(i) if i > 0 && end > 0 && key[end..end + i].bytes().all(|b| b.is_ascii_digit()) => {
            &key[..end + i + 1]
        }
        _ => &key[..end],
    }
}

/// `group` is a build's path (ends in its number).
fn is_build(group: &str) -> bool {
    group
        .trim_end_matches('/')
        .rsplit('/')
        .next()
        .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

fn group_dir(c: &JenkinsClient, group: &str) -> Option<PathBuf> {
    Some(ROOT.get()?.join(hash(c.scope())).join(hash(group)))
}

fn file(c: &JenkinsClient, key: &str) -> Option<PathBuf> {
    Some(group_dir(c, group_of(key))?.join(hash(key)))
}

/// A saved copy.
pub struct Kept {
    pub body: Vec<u8>,
    /// Put after its build was [`seal`]ed: it never changes.
    pub immutable: bool,
}

/// The copy of `key` this client's identity saved, unless older than [`MAX_AGE`].
pub async fn get(c: &JenkinsClient, key: &str) -> Option<Kept> {
    let path = file(c, key)?;
    let age = tokio::fs::metadata(&path)
        .await
        .ok()?
        .modified()
        .ok()?
        .elapsed()
        .ok()?;
    if age >= MAX_AGE {
        return None;
    }
    let raw = tokio::fs::read(&path).await.ok()?;
    let nl = raw.iter().position(|b| *b == b'\n')?;
    let (flag, k) = std::str::from_utf8(&raw[..nl]).ok()?.split_once(' ')?;
    (k == key).then(|| Kept {
        body: raw[nl + 1..].to_vec(),
        immutable: flag == "1",
    })
}

/// Save `body` as `key`'s copy. A running build's copy is mutable (served
/// with a refresh behind it); once the build is sealed only immutable copies
/// are saved (a read that started while it ran and landed after it finished
/// is not).
pub async fn put(c: &JenkinsClient, key: &str, body: &[u8], immutable: bool) {
    let Some(path) = file(c, key) else { return };
    let group = group_of(key);
    if !immutable && is_build(group) && sealed(c, group).is_some() {
        return;
    }
    let prefix = format!("{} {key}\n", u8::from(immutable));
    let mut raw = Vec::with_capacity(prefix.len().saturating_add(body.len()));
    raw.extend_from_slice(prefix.as_bytes());
    raw.extend_from_slice(body);
    let seq = PUTS.fetch_add(1, Ordering::Relaxed);
    let tmp = path.with_extension(format!("{}.{seq}.tmp", std::process::id()));
    if let Some(dir) = path.parent() {
        if let Err(e) = tokio::fs::create_dir_all(dir).await {
            tracing::debug!(error = %e, dir = %dir.display(), "jenkins kept: create_dir_all failed");
            return;
        }
    }
    match tokio::fs::write(&tmp, &raw).await {
        Ok(()) => {
            if let Err(e) = tokio::fs::rename(&tmp, &path).await {
                let _ = tokio::fs::remove_file(&tmp).await;
                tracing::debug!(error = %e, path = %path.display(), "jenkins kept: rename failed");
            }
        }
        Err(e) => {
            let _ = tokio::fs::remove_file(&tmp).await;
            tracing::debug!(error = %e, path = %tmp.display(), "jenkins kept: write failed");
        }
    }
    if seq % PRUNE_EVERY == PRUNE_EVERY - 1 {
        tokio::task::spawn_blocking(prune);
    }
}

/// Drop every copy of `group` (a job or build path) this identity saved.
#[allow(clippy::disallowed_methods)] // one folder of a few small files
pub fn drop_group(c: &JenkinsClient, group: &str) {
    if let Some(dir) = group_dir(c, group) {
        let _ = std::fs::remove_dir_all(dir);
    }
}

/// The start time build `build` (its path) was sealed with.
pub fn sealed(c: &JenkinsClient, build: &str) -> Option<i64> {
    std::fs::read_to_string(group_dir(c, build)?.join("sealed"))
        .ok()?
        .parse()
        .ok()
}

/// Build `build` (its path) finished, started at `started`. Sealed with
/// another start time it is another build under the same number: its copies go.
pub fn seal(c: &JenkinsClient, build: &str, started: i64) {
    let Some(dir) = group_dir(c, build) else {
        return;
    };
    match sealed(c, build) {
        Some(t) if t == started => return,
        Some(_) => drop_group(c, build),
        None => {}
    }
    if let Err(e) = std::fs::create_dir_all(&dir) {
        tracing::warn!(error = %e, dir = %dir.display(), "jenkins kept: create_dir_all failed");
        return;
    }
    // Atomic write via same-directory temp file + sync + rename.
    let sealed_path = dir.join("sealed");
    let seq = PUTS.fetch_add(1, Ordering::Relaxed);
    let tmp = dir.join(format!("sealed.{}.{seq}.tmp", std::process::id()));
    let write_res = (|| -> std::io::Result<()> {
        use std::io::Write;
        let mut f = std::fs::File::create(&tmp)?;
        f.write_all(started.to_string().as_bytes())?;
        f.sync_all()?;
        Ok(())
    })();
    match write_res {
        Ok(()) => {
            if let Err(e) = std::fs::rename(&tmp, &sealed_path) {
                let _ = std::fs::remove_file(&tmp);
                tracing::warn!(error = %e, path = %sealed_path.display(), "jenkins kept: seal rename failed");
            }
        }
        Err(e) => {
            let _ = std::fs::remove_file(&tmp);
            tracing::warn!(error = %e, path = %tmp.display(), "jenkins kept: seal write failed");
        }
    }
}

/// Remove copies older than [`MAX_AGE`], then the oldest past [`CAP_BYTES`].
pub fn prune() {
    let Some(root) = ROOT.get() else { return };
    let mut files = Vec::new();
    walk(root, &mut files);
    let now = SystemTime::now();
    let old = |at: SystemTime| now.duration_since(at).unwrap_or_default() >= MAX_AGE;
    files.retain(|(p, at, _)| !(old(*at) && std::fs::remove_file(p).is_ok()));
    files.sort_by_key(|(_, at, _)| std::cmp::Reverse(*at));
    let mut total = 0;
    for (p, _, len) in files {
        total += len;
        if total > CAP_BYTES {
            let _ = std::fs::remove_file(p);
        }
    }
}

#[allow(clippy::disallowed_methods)] // run by `prune`, off the runtime
fn walk(dir: &Path, out: &mut Vec<(PathBuf, SystemTime, u64)>) {
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let Ok(m) = e.metadata() else { continue };
        if m.is_dir() {
            walk(&e.path(), out);
        } else if let Ok(at) = m.modified() {
            out.push((e.path(), at, m.len()));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::group_of;

    #[test]
    fn groups_are_the_job_or_build_path() {
        assert_eq!(group_of("job/a/job/b/7/api/json?tree=x"), "job/a/job/b/7/");
        assert_eq!(group_of("job/a/7/#answered"), "job/a/7/");
        assert_eq!(group_of("job/a/#can_build"), "job/a/");
        assert_eq!(group_of("job/a/api/json"), "job/a/");
        assert_eq!(group_of("queue/api/json"), "");
        assert_eq!(group_of("7/api/json"), "");
        assert!(super::is_build("job/a/7/") && !super::is_build("job/a/") && !super::is_build(""));
    }
}
