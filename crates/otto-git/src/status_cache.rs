//! Process-wide dedupe for `GET /repos/{id}/status`: one `git status` walk per
//! repo no matter how many windows ask, plus a 3 s memo of the SERIALIZED
//! response.
//!
//! Every Otto window re-reads status on each `repo_status_changed`; with N
//! windows open that was N full working-tree walks per saved file. Now
//! concurrent requests share one spawn ([`SingleFlight`], abort-safe: when
//! every waiter is gone the git child is killed), and a request arriving just
//! after reuses the bytes.
//!
//! Staleness is bounded by a per-repo GENERATION, not just the clock: the
//! watcher bumps it right before it emits `RepoStatusChanged`, and every
//! mutating `/repos/{id}/…` route bumps it once it has run (a router layer
//! in `http.rs`). A memo
//! entry is served only while its generation is current and it is younger
//! than [`MEMO_TTL`]; a walk that started before a bump stores under the old
//! generation and is never served after it.
//!
//! The same table records how long each repo's last status took, which the
//! watcher reads to space its events ([`crate::watch`]: a 2 s status must not
//! be re-run every 400 ms).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use axum::body::Bytes;
use otto_core::{Error, Result};

use crate::diff_cache::SingleFlight;
use crate::local::LocalGit;

/// How long a status body may be reused while no change was signalled on an
/// unwatched repo.
pub(crate) const MEMO_TTL: Duration = Duration::from_secs(3);
/// How long a status body may be reused when an active FSEvents/inotify
/// watcher is armed on the repo (the watcher invalidates live on edits).
pub(crate) const WATCHED_MEMO_TTL: Duration = Duration::from_secs(60);
/// Window after an Otto write's `status_after_write` during which a delayed
/// `.git/index`-only FSEvents tick with an identical `(index, HEAD)` stat
/// stamp is suppressed as our own self-echo.
const SELF_ECHO_WINDOW: Duration = Duration::from_secs(2);
/// Repos tracked at once; past this, idle slots are dropped.
const MAX_SLOTS: usize = 256;

#[derive(Default)]
struct Slot {
    gen: u64,
    ref_gen: u64,
    seed_seq: u64,
    watched: bool,
    memo: Option<(u64, Instant, Bytes)>,
    /// Cached `(tracked_changes, untracked_files)` for the repo's worktree
    /// path, reused by `worktree_list_detailed` to skip re-probing the main
    /// worktree when status was just computed.
    counts: Option<(u64, Instant, PathBuf, (u32, u32))>,
    seeded_echo: Option<(Instant, crate::fast_cache::IndexHeadStamp)>,
    last_status: Option<Duration>,
    touched: Option<Instant>,
}

impl Slot {
    fn ttl(&self) -> Duration {
        if self.watched {
            WATCHED_MEMO_TTL
        } else {
            MEMO_TTL
        }
    }
}

fn slots() -> &'static Mutex<HashMap<String, Slot>> {
    static S: OnceLock<Mutex<HashMap<String, Slot>>> = OnceLock::new();
    S.get_or_init(|| Mutex::new(HashMap::new()))
}

fn with_slot<R>(key: &str, f: impl FnOnce(&mut Slot) -> R) -> R {
    let mut m = slots().lock().unwrap_or_else(|p| p.into_inner());
    if m.len() > MAX_SLOTS && !m.contains_key(key) {
        // Dropping a slot drops its memo with it, so a reset generation can
        // never serve a stale body.
        m.retain(|_, s| {
            s.touched
                .is_some_and(|t| t.elapsed() < Duration::from_secs(600))
        });
    }
    let slot = m.entry(key.to_string()).or_default();
    slot.touched = Some(Instant::now());
    f(slot)
}

fn flights() -> &'static SingleFlight<Bytes> {
    static F: OnceLock<SingleFlight<Bytes>> = OnceLock::new();
    F.get_or_init(SingleFlight::new)
}

/// Invalidate `key`'s worktree status AND ref generation (commit, pull, checkout, ref change).
pub(crate) fn bump(key: &str) {
    with_slot(key, |s| {
        s.gen = s.gen.wrapping_add(1);
        s.ref_gen = s.ref_gen.wrapping_add(1);
        s.memo = None;
        s.counts = None;
    });
}

/// After a write route ran: if the handler already seeded fresh post-write
/// status (via [`seed_after_write`]), preserve the seeded memo (still bumping
/// `ref_gen` when `!worktree_only`); otherwise invalidate normally.
pub(crate) fn bump_after_write_if_unseeded(key: &str, pre_seed_seq: u64, worktree_only: bool) {
    with_slot(key, |s| {
        if s.seed_seq != pre_seed_seq {
            if !worktree_only {
                s.ref_gen = s.ref_gen.wrapping_add(1);
            }
            return;
        }
        s.gen = s.gen.wrapping_add(1);
        if !worktree_only {
            s.ref_gen = s.ref_gen.wrapping_add(1);
        }
        s.memo = None;
        s.counts = None;
    });
}

/// Record whether `key` currently has an active OS file watcher armed.
pub(crate) fn set_watched(key: &str, watched: bool) {
    with_slot(key, |s| s.watched = watched);
}

/// Effective TTL for `key` (60 s while watched, 3 s otherwise).
pub(crate) fn effective_ttl(key: &str) -> Duration {
    slots()
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .get(key)
        .map_or(MEMO_TTL, Slot::ttl)
}

/// Monotonic count of `seed_after_write` commits for `key`.
pub(crate) fn seed_seq(key: &str) -> u64 {
    slots()
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .get(key)
        .map_or(0, |s| s.seed_seq)
}

/// True when `git_dir`'s `(index, HEAD)` stamp still matches the post-write
/// status Otto itself just seeded within [`SELF_ECHO_WINDOW`].
pub(crate) fn is_self_echo(key: &str, git_dir: &Path) -> bool {
    let expected = {
        let m = slots().lock().unwrap_or_else(|p| p.into_inner());
        let Some(slot) = m.get(key) else {
            return false;
        };
        match &slot.seeded_echo {
            Some((at, stamp)) if at.elapsed() <= SELF_ECHO_WINDOW => stamp.clone(),
            _ => return false,
        }
    };
    crate::fast_cache::index_head_stamp(git_dir) == expected
}

/// Seed `status_cache` from an already-computed post-write `RepoStatusResp`
/// (used by hunk staging, which computes status + diff in parallel).
pub(crate) async fn seed_existing(
    repo_id: &str,
    repo_path: &Path,
    st: &otto_core::api::RepoStatusResp,
) {
    if st.status_error.is_some() {
        return;
    }
    let tracked = st.changes.iter().filter(|c| c.kind != "untracked").count() as u32;
    let untracked = st
        .untracked_total
        .unwrap_or_else(|| st.changes.iter().filter(|c| c.kind == "untracked").count() as u32);
    let st_clone = st.clone();
    let est = st.changes.len() * 96;
    let serialized = crate::local::off_runtime(est, move || serde_json::to_vec(&st_clone)).await;
    if let Ok(Ok(vec)) = serialized {
        let body = Bytes::from(vec);
        let stamp = crate::fast_cache::resolve_git_dirs(repo_path)
            .map(|(gd, _)| crate::fast_cache::index_head_stamp(&gd));
        let now = Instant::now();
        let path_owned = repo_path.to_path_buf();
        with_slot(repo_id, |s| {
            s.gen = s.gen.wrapping_add(1);
            s.seed_seq = s.seed_seq.wrapping_add(1);
            let g = s.gen;
            s.memo = Some((g, now, body));
            s.counts = Some((g, now, path_owned, (tracked, untracked)));
            s.seeded_echo = stamp.map(|st| (now, st));
        });
    }
}

/// Compute `git.status_after_write()` and seed `status_cache` directly with
/// the fresh post-write status + `(index, HEAD)` stat stamp so the immediate
/// follow-up `GET /status` and delayed FSEvents `.git/index` self-echo never
/// run a redundant second `git status`.
pub(crate) async fn seed_after_write(
    repo_id: &str,
    git: &LocalGit,
) -> otto_core::api::RepoStatusResp {
    let t0 = Instant::now();
    let st = git.status_after_write().await;
    if st.status_error.is_none() {
        record_status_time(repo_id, t0.elapsed());
        seed_existing(repo_id, git.path(), &st).await;
    }
    st
}

/// Invalidate only `key`'s worktree status memo (file edit, stage/unstage, index change)
/// without invalidating commit-history caches.
pub(crate) fn bump_worktree(key: &str) {
    with_slot(key, |s| {
        s.gen = s.gen.wrapping_add(1);
        s.memo = None;
        s.counts = None;
    });
}

/// Fresh `(tracked_changes, untracked_files)` for `worktree_path` if its
/// status memo is still valid (reused by `worktree_list_detailed`).
pub(crate) fn fresh_counts_for_path(worktree_path: &Path) -> Option<(u32, u32)> {
    let m = slots().lock().unwrap_or_else(|p| p.into_inner());
    for s in m.values() {
        if let Some((g, at, ref path, counts)) = s.counts {
            if g == s.gen && at.elapsed() < s.ttl() && path == worktree_path {
                return Some(counts);
            }
        }
    }
    None
}

/// Current invalidation generation for `key` (0 before the first bump).
pub(crate) fn generation(key: &str) -> u64 {
    slots()
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .get(key)
        .map_or(0, |s| s.gen)
}

/// Current ref-only invalidation generation for `key` (0 before the first ref bump).
pub(crate) fn ref_generation(key: &str) -> u64 {
    slots()
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .get(key)
        .map_or(0, |s| s.ref_gen)
}

/// How long the repo's last full status took (`None` before the first).
pub(crate) fn last_status(key: &str) -> Option<Duration> {
    slots()
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .get(key)
        .and_then(|s| s.last_status)
}

pub(crate) fn record_status_time(key: &str, took: Duration) {
    with_slot(key, |s| s.last_status = Some(took));
}

/// The serialized status of `git`'s repo, shared/memoized as described in the
/// module docs. Returns the body and whether it was a memo `hit`, a joined or
/// fresh walk (`miss`).
/// Keyed by repo id (what the watcher and the write layer know).
pub(crate) async fn status_body(repo_id: &str, git: &LocalGit) -> Result<(Bytes, &'static str)> {
    let key = repo_id.to_string();
    let gen = match with_slot(&key, |s| match &s.memo {
        Some((g, at, body)) if *g == s.gen && at.elapsed() < s.ttl() => Err(body.clone()),
        _ => Ok(s.gen),
    }) {
        Err(hit) => return Ok((hit, "hit")),
        Ok(g) => g,
    };
    let git = git.clone();
    let flight_key = format!("{key}\0{gen}");
    let body = flights()
        .run(&flight_key, move || async move {
            let t0 = Instant::now();
            let st = git.status().await?;
            record_status_time(&key, t0.elapsed());
            let tracked = st.changes.iter().filter(|c| c.kind != "untracked").count() as u32;
            let untracked = st.untracked_total.unwrap_or_else(|| {
                st.changes.iter().filter(|c| c.kind == "untracked").count() as u32
            });
            let repo_path = git.path().to_path_buf();
            let est = st.changes.len() * 96;
            let body = crate::local::off_runtime(est, move || serde_json::to_vec(&st))
                .await?
                .map(Bytes::from)
                .map_err(|e| Error::Internal(format!("status json: {e}")))?;
            let now = Instant::now();
            with_slot(&key, |s| {
                if s.gen == gen {
                    s.memo = Some((gen, now, body.clone()));
                    s.counts = Some((gen, now, repo_path, (tracked, untracked)));
                }
            });
            Ok(body)
        })
        .await?;
    Ok((body, "miss"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn repo() -> (tempfile::TempDir, LocalGit) {
        let dir = tempfile::tempdir().unwrap();
        let run = |args: &[&str]| {
            assert!(std::process::Command::new("git")
                .args(args)
                .current_dir(dir.path())
                .output()
                .unwrap()
                .status
                .success());
        };
        run(&["init", "-q", "-b", "main"]);
        std::fs::write(dir.path().join("a.txt"), "a").unwrap();
        let git = LocalGit::new(dir.path());
        (dir, git)
    }

    const ID: &str = "status-cache-test-a";

    #[tokio::test]
    async fn memo_serves_until_bumped_and_concurrent_reads_share_one_walk() {
        let (dir, git) = repo();
        let (a, ka) = status_body(ID, &git).await.unwrap();
        let (b, kb) = status_body(ID, &git).await.unwrap();
        assert_eq!((ka, kb), ("miss", "hit"));
        assert_eq!(a, b);
        assert!(last_status(ID).is_some());

        // A change the memo can't see until something signals it…
        std::fs::write(dir.path().join("b.txt"), "b").unwrap();
        bump(ID);
        let (c, kc) = status_body(ID, &git).await.unwrap();
        assert_eq!(kc, "miss");
        assert!(String::from_utf8_lossy(&c).contains("b.txt"));

        // N concurrent requests after a bump: one shared walk, same bytes.
        bump(ID);
        let reads = (0..6).map(|_| status_body(ID, &git));
        let out = futures_util::future::join_all(reads).await;
        let bodies: Vec<Bytes> = out.into_iter().map(|r| r.unwrap().0).collect();
        assert!(bodies.windows(2).all(|w| w[0] == w[1]));
    }

    #[tokio::test]
    async fn memo_expires_after_ttl() {
        const ID: &str = "status-cache-test-b";
        let (_dir, git) = repo();
        status_body(ID, &git).await.unwrap();
        with_slot(ID, |s| {
            if let Some(m) = s.memo.as_mut() {
                m.1 = Instant::now() - MEMO_TTL - Duration::from_millis(1);
            }
        });
        assert_eq!(status_body(ID, &git).await.unwrap().1, "miss");
    }
}
