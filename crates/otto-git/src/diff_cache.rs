//! Process-wide memo for diff responses: a bytes-bounded LRU of SERIALIZED
//! immutable diffs (a hit costs no git, no parse, no serde) and a single-flight
//! map so N identical concurrent requests share one computation.
//!
//! Only content-addressed work is cached: keys carry full commit ids (a
//! `commit:` target or both ends of a range, resolved first), never a branch
//! name or the worktree/index. PR diffs from a provider are not
//! content-addressed, so they live in [`pr_diffs`] with a short TTL instead.
//!
//! Cancellation: the in-flight map holds only a WEAK handle. When every
//! request awaiting a computation is dropped (client aborted), the shared
//! future is dropped with them — and the `git` child it was waiting on is
//! killed (`kill_on_drop`, `SpawnClass::LocalRead`).

use std::collections::HashMap;
use std::future::Future;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use axum::body::Bytes;
use futures_util::future::{BoxFuture, FutureExt, Shared, WeakShared};
use otto_core::api::DiffResp;
use otto_core::{Error, Result};

/// A bytes-bounded least-recently-used map. Eviction scans for the oldest
/// tick — O(entries), and entries stay in the low hundreds.
pub(crate) struct ByteLru<V> {
    max_bytes: usize,
    max_entry: usize,
    max_entries: usize,
    ttl: Option<Duration>,
    total: usize,
    tick: u64,
    entries: HashMap<String, Slot<V>>,
}

struct Slot<V> {
    value: V,
    size: usize,
    used: u64,
    at: Instant,
    /// Last `get`/`put` — what [`ByteLru::sweep`]'s idle bound reads.
    last: Instant,
    /// This entry's own lifetime ([`ByteLru::put_for`]), replacing the map's
    /// TTL (content pinned to an immutable revision outlives the short map TTL,
    /// while still respecting the sweep's idle bound and the byte cap).
    ttl: Option<Duration>,
}

impl<V: Clone> ByteLru<V> {
    pub(crate) fn new(
        max_bytes: usize,
        max_entry: usize,
        max_entries: usize,
        ttl: Option<Duration>,
    ) -> Self {
        Self {
            max_bytes,
            max_entry,
            max_entries,
            ttl,
            total: 0,
            tick: 0,
            entries: HashMap::new(),
        }
    }

    pub(crate) fn get(&mut self, key: &str) -> Option<V> {
        self.tick += 1;
        let tick = self.tick;
        let default_ttl = self.ttl;
        let expired = {
            let slot = self.entries.get_mut(key)?;
            if slot
                .ttl
                .or(default_ttl)
                .is_some_and(|t| slot.at.elapsed() > t)
            {
                true
            } else {
                slot.used = tick;
                slot.last = Instant::now();
                return Some(slot.value.clone());
            }
        };
        if expired {
            self.remove(key);
        }
        None
    }

    /// Drop every entry past its TTL or unused for `idle`, WITHOUT waiting for
    /// a read of that key. The TTL used to run only inside `get` of the same
    /// key, so after a busy hour the cache sat at its byte cap (96 MB of PR
    /// diffs, 64 MB of diff bodies) for days (r3-05-04). Returns bytes freed.
    pub(crate) fn sweep(&mut self, idle: Duration) -> usize {
        let before = self.total;
        let ttl = self.ttl;
        let stale: Vec<String> = self
            .entries
            .iter()
            .filter(|(_, s)| {
                s.ttl.or(ttl).is_some_and(|t| s.at.elapsed() > t) || s.last.elapsed() > idle
            })
            .map(|(k, _)| k.clone())
            .collect();
        for k in stale {
            self.remove(&k);
        }
        if self.entries.is_empty() {
            // Give the table's capacity back too.
            self.entries.shrink_to_fit();
        }
        before - self.total
    }

    /// Insert `value` weighing `size` bytes; a value above the per-entry
    /// ceiling is not cached at all.
    pub(crate) fn put(&mut self, key: String, value: V, size: usize) {
        self.put_slot(key, value, size, None);
    }

    /// [`Self::put`] with the entry's own lifetime (see `Slot::ttl`).
    pub(crate) fn put_for(&mut self, key: String, value: V, size: usize, ttl: Duration) {
        self.put_slot(key, value, size, Some(ttl));
    }

    fn put_slot(&mut self, key: String, value: V, size: usize, ttl: Option<Duration>) {
        if size > self.max_entry {
            return;
        }
        self.remove(&key);
        while !self.entries.is_empty()
            && (self.total + size > self.max_bytes || self.entries.len() >= self.max_entries)
        {
            let oldest = self
                .entries
                .iter()
                .min_by_key(|(_, s)| s.used)
                .map(|(k, _)| k.clone());
            match oldest {
                Some(k) => self.remove(&k),
                None => break,
            }
        }
        self.tick += 1;
        self.total += size;
        self.entries.insert(
            key,
            Slot {
                value,
                size,
                used: self.tick,
                at: Instant::now(),
                last: Instant::now(),
                ttl,
            },
        );
    }

    fn remove(&mut self, key: &str) {
        if let Some(s) = self.entries.remove(key) {
            self.total = self.total.saturating_sub(s.size);
        }
    }

    #[cfg(test)]
    pub(crate) fn total_bytes(&self) -> usize {
        self.total
    }
}

/// Entries of either memo unused this long are released by the janitor.
const IDLE: Duration = Duration::from_secs(10 * 60);
/// How often the janitor sweeps.
const SWEEP_EVERY: Duration = Duration::from_secs(60);

/// Start (once per process, from inside a runtime) the task that sweeps both
/// memos every [`SWEEP_EVERY`]. Called from the accessors, so the first diff
/// served arms it; outside a runtime (sync unit tests) it is simply not armed.
fn ensure_janitor() {
    static JANITOR: OnceLock<()> = OnceLock::new();
    if JANITOR.get().is_some() {
        return;
    }
    let Ok(handle) = tokio::runtime::Handle::try_current() else {
        return;
    };
    JANITOR.get_or_init(|| {
        handle.spawn(async {
            let mut tick = tokio::time::interval(SWEEP_EVERY);
            tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            tick.tick().await;
            loop {
                tick.tick().await;
                sweep_all();
            }
        });
    });
}

/// One janitor pass over both memos (exposed for tests).
pub(crate) fn sweep_all() -> usize {
    let a = diff_bodies_raw()
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .sweep(IDLE);
    let b = pr_diffs_raw()
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .sweep(IDLE);
    a + b
}

fn diff_bodies_raw() -> &'static Mutex<ByteLru<Bytes>> {
    static C: OnceLock<Mutex<ByteLru<Bytes>>> = OnceLock::new();
    C.get_or_init(|| Mutex::new(ByteLru::new(32 << 20, 16 << 20, 512, None)))
}

/// Serialized immutable `/diff` responses: 32 MB total, ≤ 16 MB each, and
/// released after [`IDLE`] unused (they are content-addressed, so a later
/// request just recomputes).
fn diff_bodies() -> &'static Mutex<ByteLru<Bytes>> {
    ensure_janitor();
    diff_bodies_raw()
}

pub(crate) fn get_body(key: &str) -> Option<Bytes> {
    diff_bodies()
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .get(key)
}

pub(crate) fn put_body(key: String, body: Bytes) {
    let size = body.len() + key.len();
    diff_bodies()
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .put(key, body, size);
}

/// Parsed provider PR diffs, keyed by (repo, PR): the Files tab, the Review
/// tab and every lazy per-file request of one visit share ONE download.
/// Short TTL — a PR's head moves and the provider is the source of truth.
pub(crate) const PR_DIFF_TTL: Duration = Duration::from_secs(60);

/// A PR diff asked for at a head revision (`rev=`, the PR's `head_sha`)
/// cannot change — a push is a new `rev`, so a new key. It is kept this long
/// (still under the memo's byte cap) instead of re-downloading every minute.
pub(crate) const PR_DIFF_PINNED_TTL: Duration = Duration::from_secs(30 * 60);

/// The memo lifetime of a PR diff read at `rev` (empty = unpinned).
pub(crate) fn pr_diff_ttl(rev: &str) -> Duration {
    if rev.trim().is_empty() {
        PR_DIFF_TTL
    } else {
        PR_DIFF_PINNED_TTL
    }
}

/// [`pr_diff_ttl`] for a diff just fetched at `rev`, given the head the forge
/// reports NOW (`forge_head`; `None` = the forge can't say cheaply —
/// Bitbucket). `rev` is the CLIENT's word: a client whose PR copy is older
/// than a push would otherwise pin the forge's new diff under the OLD head
/// for half an hour. So the long lifetime needs the forge to agree; a
/// mismatch keeps the short one.
pub(crate) fn pr_diff_ttl_checked(rev: &str, forge_head: Option<&str>) -> Duration {
    match forge_head {
        Some(head) if !rev.trim().is_empty() && !same_commit(rev, head) => PR_DIFF_TTL,
        _ => pr_diff_ttl(rev),
    }
}

/// Same commit, one side possibly abbreviated (7-char floor).
fn same_commit(a: &str, b: &str) -> bool {
    let (a, b) = (a.trim().to_ascii_lowercase(), b.trim().to_ascii_lowercase());
    a.len() >= 7 && b.len() >= 7 && (a.starts_with(&b) || b.starts_with(&a))
}

const TTL_CHECK_WINDOW: Duration = Duration::from_secs(30);

fn ttl_memo() -> &'static Mutex<HashMap<String, (Instant, Duration)>> {
    static M: OnceLock<Mutex<HashMap<String, (Instant, Duration)>>> = OnceLock::new();
    M.get_or_init(|| Mutex::new(HashMap::new()))
}

fn ttl_locks() -> &'static otto_core::keyed_lock::KeyedLocks<String> {
    static L: OnceLock<otto_core::keyed_lock::KeyedLocks<String>> = OnceLock::new();
    L.get_or_init(otto_core::keyed_lock::KeyedLocks::new)
}

/// The memo lifetime for PR `number`'s diff fetched at `rev`: asks the forge
/// for the PR's head (an ETag-cached read on GitHub / GitLab) only when the
/// read is pinned, single-flighted + cached briefly so parallel per-file reads
/// share one check. A failed lookup keeps the short lifetime.
pub(crate) async fn pr_diff_ttl_for(
    provider: &dyn crate::providers::GitProvider,
    remote: &crate::providers::RemoteRef,
    number: u64,
    rev: &str,
    key: &str,
) -> Duration {
    if rev.trim().is_empty() {
        return PR_DIFF_TTL;
    }
    let key = key.to_owned();
    if let Some((at, ttl)) = ttl_memo()
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .get(&key)
        .copied()
    {
        if at.elapsed() < TTL_CHECK_WINDOW {
            return ttl;
        }
    }
    let _guard = ttl_locks().lock(&key).await;
    if let Some((at, ttl)) = ttl_memo()
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .get(&key)
        .copied()
    {
        if at.elapsed() < TTL_CHECK_WINDOW {
            return ttl;
        }
    }
    let ttl = match provider.pr_diff_target(remote, number).await {
        Ok(Some(
            crate::local::DiffTarget::Range(_, head) | crate::local::DiffTarget::MergeBase(_, head),
        )) => pr_diff_ttl_checked(rev, Some(head.as_str())),
        Ok(_) => pr_diff_ttl_checked(rev, None),
        Err(_) => PR_DIFF_TTL,
    };
    let mut memo = ttl_memo().lock().unwrap_or_else(|p| p.into_inner());
    if memo.len() > 256 {
        memo.retain(|_, (at, _)| at.elapsed() < TTL_CHECK_WINDOW);
    }
    memo.insert(key, (Instant::now(), ttl));
    ttl
}

fn pr_diffs_raw() -> &'static Mutex<ByteLru<Arc<DiffResp>>> {
    static C: OnceLock<Mutex<ByteLru<Arc<DiffResp>>>> = OnceLock::new();
    C.get_or_init(|| Mutex::new(ByteLru::new(32 << 20, 32 << 20, 32, Some(PR_DIFF_TTL))))
}

pub(crate) fn pr_diffs() -> &'static Mutex<ByteLru<Arc<DiffResp>>> {
    ensure_janitor();
    pr_diffs_raw()
}

/// Rough resident size of a parsed diff (content + per-line overhead).
pub(crate) fn approx_size(resp: &DiffResp) -> usize {
    resp.files
        .iter()
        .map(|f| {
            f.path.len()
                + 128
                + f.hunks
                    .iter()
                    .flat_map(|h| h.lines.iter())
                    .map(|l| l.content.len() + 48)
                    .sum::<usize>()
        })
        .sum()
}

type SharedResult<T> = std::result::Result<T, Arc<Error>>;
type Flight<T> = Shared<BoxFuture<'static, SharedResult<T>>>;

/// Coalesces identical concurrent computations. See the module docs for how
/// cancellation flows through the weak handles.
pub(crate) struct SingleFlight<T: Clone + Send + Sync + 'static> {
    inflight: Mutex<HashMap<String, WeakShared<BoxFuture<'static, SharedResult<T>>>>>,
}

impl<T: Clone + Send + Sync + 'static> SingleFlight<T> {
    pub(crate) fn new() -> Self {
        Self {
            inflight: Mutex::new(HashMap::new()),
        }
    }

    /// Await the computation for `key`, starting it with `make` unless an
    /// identical one is already running.
    pub(crate) async fn run<F, Fut>(&self, key: &str, make: F) -> Result<T>
    where
        F: FnOnce() -> Fut,
        Fut: Future<Output = Result<T>> + Send + 'static,
    {
        let flight: Flight<T> = {
            let mut m = self.inflight.lock().unwrap_or_else(|p| p.into_inner());
            match m.get(key).and_then(WeakShared::upgrade) {
                Some(f) => f,
                None => {
                    if m.len() > 64 {
                        m.retain(|_, w| w.upgrade().is_some());
                    }
                    let f = make().map(|r| r.map_err(Arc::new)).boxed().shared();
                    if let Some(w) = f.downgrade() {
                        m.insert(key.to_string(), w);
                    }
                    f
                }
            }
        };
        let out = flight.clone().await;
        {
            // Done: forget the flight (a later request hits the cache or
            // starts fresh) — unless a newer one already took the key.
            let mut m = self.inflight.lock().unwrap_or_else(|p| p.into_inner());
            let same = m
                .get(key)
                .and_then(WeakShared::upgrade)
                .is_none_or(|cur| Shared::ptr_eq(&cur, &flight));
            if same {
                m.remove(key);
            }
        }
        out.map_err(|e| clone_error(&e))
    }

    #[cfg(test)]
    pub(crate) fn in_flight(&self) -> usize {
        self.inflight
            .lock()
            .unwrap()
            .values()
            .filter(|w| w.upgrade().is_some())
            .count()
    }
}

pub(crate) fn diff_flights() -> &'static SingleFlight<Bytes> {
    static F: OnceLock<SingleFlight<Bytes>> = OnceLock::new();
    F.get_or_init(SingleFlight::new)
}

// Share the forge metadata with every waiter for this download. It is not
// stored in the diff memo: later hits still check the current revision.
type PrDiffRead = (Arc<DiffResp>, crate::providers::PrDiffMeta);

pub(crate) fn pr_flights() -> &'static SingleFlight<PrDiffRead> {
    static F: OnceLock<SingleFlight<PrDiffRead>> = OnceLock::new();
    F.get_or_init(SingleFlight::new)
}

/// Coalesces the provider's NARROW PR reads (stat-API summary, one file's
/// patch); `None` = the provider has no such API.
pub(crate) fn pr_narrow_flights() -> &'static SingleFlight<Option<Arc<DiffResp>>> {
    static F: OnceLock<SingleFlight<Option<Arc<DiffResp>>>> = OnceLock::new();
    F.get_or_init(SingleFlight::new)
}

/// `otto_core::Error` isn't `Clone`; every waiter of a shared failure gets
/// its own copy with the same variant (→ the same HTTP status).
fn clone_error(e: &Error) -> Error {
    match e {
        Error::NotFound(m) => Error::NotFound(m.clone()),
        Error::Unauthorized => Error::Unauthorized,
        Error::Forbidden(m) => Error::Forbidden(m.clone()),
        Error::Conflict(m) => Error::Conflict(m.clone()),
        Error::Invalid(m) => Error::Invalid(m.clone()),
        Error::PayloadTooLarge(m) => Error::PayloadTooLarge(m.clone()),
        Error::UnsupportedMedia(m) => Error::UnsupportedMedia(m.clone()),
        Error::Upstream(m) => Error::Upstream(m.clone()),
        Error::Internal(m) => Error::Internal(m.clone()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn lru_is_bounded_by_bytes_and_evicts_least_recent() {
        let mut c: ByteLru<u32> = ByteLru::new(100, 60, 10, None);
        c.put("a".into(), 1, 40);
        c.put("b".into(), 2, 40);
        assert_eq!(c.get("a"), Some(1)); // a is now more recent than b
        c.put("c".into(), 3, 40); // 120 > 100 → evict b
        assert_eq!(c.get("b"), None);
        assert_eq!(c.get("a"), Some(1));
        assert_eq!(c.get("c"), Some(3));
        assert_eq!(c.total_bytes(), 80);
        c.put("huge".into(), 4, 61); // over the per-entry ceiling: not cached
        assert_eq!(c.get("huge"), None);
        c.put("a".into(), 5, 10); // replace re-weighs
        assert_eq!(c.total_bytes(), 50);
    }

    #[test]
    fn sweep_drops_expired_and_idle_entries_without_a_read() {
        let mut ttl = ByteLru::<u32>::new(1000, 1000, 10, Some(Duration::from_millis(1)));
        ttl.put("a".into(), 1, 100);
        std::thread::sleep(Duration::from_millis(5));
        // Nobody reads "a" again: the sweep alone frees it.
        assert_eq!(ttl.sweep(Duration::from_secs(3600)), 100);
        assert_eq!(ttl.total_bytes(), 0);

        let mut idle = ByteLru::<u32>::new(1000, 1000, 10, None);
        idle.put("old".into(), 1, 10);
        std::thread::sleep(Duration::from_millis(20));
        idle.put("new".into(), 2, 20);
        assert_eq!(
            idle.sweep(Duration::from_millis(10)),
            10,
            "only the idle entry goes"
        );
        assert_eq!(idle.get("new"), Some(2));
        assert_eq!(idle.get("old"), None);
    }

    #[test]
    fn pinned_entries_outlive_the_map_ttl_but_respect_idle_sweep() {
        let mut c: ByteLru<u32> = ByteLru::new(100, 100, 10, Some(Duration::from_millis(1)));
        c.put("short".into(), 1, 1);
        c.put_for("pinned".into(), 2, 1, Duration::from_secs(3600));
        std::thread::sleep(Duration::from_millis(20));
        assert_eq!(
            c.get("short"),
            None,
            "the map TTL still applies to plain puts"
        );
        // Active pinned entry survives a sweep whose idle bound hasn't elapsed.
        assert_eq!(c.get("pinned"), Some(2));
        assert_eq!(
            c.sweep(Duration::from_secs(60)),
            0,
            "active pinned entry outlives map TTL"
        );
        // Once idle past the sweep bound, even a pinned entry is freed.
        std::thread::sleep(Duration::from_millis(20));
        assert_eq!(
            c.sweep(Duration::from_millis(1)),
            1,
            "idle pinned entry is swept"
        );
        assert_eq!(c.get("pinned"), None);
        // Its own TTL does end it.
        c.put_for("brief".into(), 3, 1, Duration::from_millis(1));
        std::thread::sleep(Duration::from_millis(5));
        assert_eq!(c.get("brief"), None);
        // And the byte cap still evicts it.
        c.put_for("pinned2".into(), 5, 1, Duration::from_secs(3600));
        c.put("big".into(), 4, 100);
        assert_eq!(c.get("pinned2"), None);
    }

    #[test]
    fn a_pinned_diff_needs_the_forge_to_agree_on_the_head() {
        assert_eq!(
            pr_diff_ttl_checked("abc1234def", Some("abc1234def")),
            PR_DIFF_PINNED_TTL
        );
        // Bitbucket abbreviates: still the same commit.
        assert_eq!(
            pr_diff_ttl_checked("abc1234def5678", Some("abc1234def56")),
            PR_DIFF_PINNED_TTL
        );
        // The client's copy is older than a push: short-lived.
        assert_eq!(
            pr_diff_ttl_checked("abc1234def", Some("fff9999aaa")),
            PR_DIFF_TTL
        );
        // The forge can't say: the client's word stands.
        assert_eq!(pr_diff_ttl_checked("abc1234def", None), PR_DIFF_PINNED_TTL);
        assert_eq!(pr_diff_ttl_checked("", Some("abc1234def")), PR_DIFF_TTL);
    }

    #[test]
    fn pr_diff_ttl_pins_only_with_a_revision() {
        assert_eq!(pr_diff_ttl(""), PR_DIFF_TTL);
        assert_eq!(pr_diff_ttl("  "), PR_DIFF_TTL);
        assert_eq!(pr_diff_ttl("abc123def456"), PR_DIFF_PINNED_TTL);
    }

    #[test]
    fn lru_ttl_expires() {
        let mut c: ByteLru<u32> = ByteLru::new(100, 100, 10, Some(Duration::from_millis(1)));
        c.put("a".into(), 1, 1);
        std::thread::sleep(Duration::from_millis(5));
        assert_eq!(c.get("a"), None);
        assert_eq!(c.total_bytes(), 0);
    }

    #[tokio::test]
    async fn single_flight_coalesces_concurrent_identical_work() {
        let sf: Arc<SingleFlight<u32>> = Arc::new(SingleFlight::new());
        let runs = Arc::new(AtomicUsize::new(0));
        let mut hs = Vec::new();
        for _ in 0..8 {
            let (sf, runs) = (sf.clone(), runs.clone());
            hs.push(tokio::spawn(async move {
                sf.run("k", || {
                    let runs = runs.clone();
                    async move {
                        runs.fetch_add(1, Ordering::SeqCst);
                        tokio::time::sleep(Duration::from_millis(50)).await;
                        Ok(7)
                    }
                })
                .await
            }));
        }
        for h in hs {
            assert_eq!(h.await.unwrap().unwrap(), 7);
        }
        assert_eq!(runs.load(Ordering::SeqCst), 1);
        assert_eq!(sf.in_flight(), 0);
    }

    #[tokio::test]
    async fn single_flight_drops_work_when_every_waiter_is_gone() {
        let sf: Arc<SingleFlight<u32>> = Arc::new(SingleFlight::new());
        let finished = Arc::new(AtomicUsize::new(0));
        let f2 = finished.clone();
        let h = tokio::spawn({
            let sf = sf.clone();
            async move {
                sf.run("k", || async move {
                    tokio::time::sleep(Duration::from_millis(200)).await;
                    f2.fetch_add(1, Ordering::SeqCst);
                    Ok(1)
                })
                .await
            }
        });
        tokio::time::sleep(Duration::from_millis(20)).await;
        h.abort(); // the only waiter (a client abort)
        let _ = h.await;
        assert_eq!(sf.in_flight(), 0, "the dropped flight must not stay alive");
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert_eq!(finished.load(Ordering::SeqCst), 0, "work was cancelled");
        // A fresh request starts over and completes.
        assert_eq!(sf.run("k", || async { Ok(2) }).await.unwrap(), 2);
    }

    #[tokio::test]
    async fn single_flight_shares_errors_with_their_variant() {
        let sf: SingleFlight<u32> = SingleFlight::new();
        let e = sf
            .run("k", || async { Err(Error::NotFound("gone".into())) })
            .await
            .unwrap_err();
        assert!(matches!(e, Error::NotFound(m) if m == "gone"));
    }
}
