use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use otto_core::{Error, Id, Result, new_id};
use serde::{Deserialize, Serialize};
use tokio::sync::{Notify, watch};

/// Default machine capacity slot count for concurrent heavy checks across
/// independent repositories.
pub const DEFAULT_HEAVY_MAX_SLOTS: usize = 2;

const DEFAULT_REPO_KEY: &str = "default";

fn normalize_repo_key(repo_key: Option<&str>) -> String {
    repo_key
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(DEFAULT_REPO_KEY)
        .to_string()
}

#[derive(Debug, Clone, Serialize)]
pub struct HeavyLockWaiter {
    pub run_id: Id,
    pub agent_id: Id,
    pub command_label: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub repo_key: Option<String>,
    pub slots: usize,
    pub enqueued_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize)]
pub struct HeavyLockHolder {
    pub lease_id: Id,
    pub run_id: Id,
    pub agent_id: Id,
    pub command_label: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub repo_key: Option<String>,
    pub slots: usize,
    pub acquired_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct HeavyLockStatus {
    /// First active holder (kept for backward compatibility with single-holder views).
    pub holder: Option<HeavyLockHolder>,
    /// All active holders currently scheduled across repositories.
    pub holders: Vec<HeavyLockHolder>,
    /// Configured machine capacity slot pool size.
    pub max_slots: usize,
    /// Machine capacity slots currently occupied by active holders.
    pub used_slots: usize,
    pub queue_depth: usize,
    pub waiting: Vec<HeavyLockWaiter>,
}

#[derive(Debug, Deserialize)]
pub struct AcquireHeavyLockReq {
    pub run_id: Id,
    pub agent_id: Id,
    pub command_label: String,
    pub timeout_secs: Option<u64>,
    /// Target repository key for per-repository write/build serialization.
    #[serde(default)]
    pub repo_key: Option<String>,
    /// Machine capacity slots required by this job (defaults to 1, clamped to `1..=max_slots`).
    #[serde(default)]
    pub slots: Option<usize>,
}

#[derive(Debug, Deserialize)]
pub struct ReleaseHeavyLockReq {
    pub lease_id: Id,
}

#[derive(Debug, Clone, Serialize)]
pub struct HeavyLockLease {
    pub lease_id: Id,
    pub wait_secs: u64,
}

struct State {
    max_slots: usize,
    holders: Vec<HeavyLockHolder>,
    expiries: HashMap<Id, tokio::task::AbortHandle>,
    waiting: VecDeque<(Id, HeavyLockWaiter)>,
}

impl Default for State {
    fn default() -> Self {
        Self::with_capacity(DEFAULT_HEAVY_MAX_SLOTS)
    }
}

impl State {
    fn with_capacity(max_slots: usize) -> Self {
        Self {
            max_slots: max_slots.max(1),
            holders: Vec::new(),
            expiries: HashMap::new(),
            waiting: VecDeque::new(),
        }
    }

    fn used_slots(&self) -> usize {
        self.holders.iter().map(|h| h.slots.max(1)).sum()
    }

    fn remove_holder_by_id(&mut self, lease_id: &str) -> bool {
        let before = self.holders.len();
        self.holders.retain(|h| h.lease_id != lease_id);
        if let Some(expiry) = self.expiries.remove(lease_id) {
            expiry.abort();
        }
        self.holders.len() != before
    }

    fn clear_holders_matching(&mut self, pred: impl Fn(&HeavyLockHolder) -> bool) -> bool {
        let mut removed = Vec::new();
        self.holders.retain(|h| {
            if pred(h) {
                removed.push(h.lease_id.clone());
                false
            } else {
                true
            }
        });
        for lease_id in &removed {
            if let Some(expiry) = self.expiries.remove(lease_id) {
                expiry.abort();
            }
        }
        !removed.is_empty()
    }

    /// Whether the queued waiter at `pos` may be admitted right now without
    /// violating machine capacity, per-repository exclusion, per-repository
    /// FIFO ordering, or starving an older capacity-blocked waiter.
    fn can_admit(&self, pos: usize) -> bool {
        let Some((_, waiter)) = self.waiting.get(pos) else {
            return false;
        };
        let target_repo = normalize_repo_key(waiter.repo_key.as_deref());
        let needed = waiter.slots.clamp(1, self.max_slots);
        let used = self.used_slots();

        // 1. Machine capacity bound.
        if used + needed > self.max_slots {
            return false;
        }

        // 2. Per-repository exclusive conflict lock.
        let held_repos: HashSet<String> = self
            .holders
            .iter()
            .map(|h| normalize_repo_key(h.repo_key.as_deref()))
            .collect();
        if held_repos.contains(&target_repo) {
            return false;
        }

        // 3. Per-repository FIFO + anti-starvation capacity reservation for
        // older jobs whose repository is free: reserve their needed slots
        // regardless of current `available` capacity so a younger small job
        // waking up first when capacity frees cannot cut ahead of an older
        // larger job.
        let mut seen_earlier_repos = HashSet::new();
        let mut reserved_slots = 0usize;
        for (_, earlier) in self.waiting.iter().take(pos) {
            let earlier_repo = normalize_repo_key(earlier.repo_key.as_deref());
            if earlier_repo == target_repo {
                return false;
            }
            let is_first_for_repo = seen_earlier_repos.insert(earlier_repo.clone());
            if is_first_for_repo && !held_repos.contains(&earlier_repo) {
                let earlier_needed = earlier.slots.clamp(1, self.max_slots);
                reserved_slots = reserved_slots.saturating_add(earlier_needed);
            }
        }

        used.saturating_add(reserved_slots).saturating_add(needed) <= self.max_slots
    }
}

pub struct HeavyLockManager {
    state: Mutex<State>,
    changed: Notify,
    revision: watch::Sender<u64>,
}

impl Default for HeavyLockManager {
    fn default() -> Self {
        Self::new(DEFAULT_HEAVY_MAX_SLOTS)
    }
}

pub(crate) struct Ticket {
    lock: Arc<HeavyLockManager>,
    id: Id,
    enqueued: Instant,
    granted: bool,
    delivered: bool,
}

impl Drop for Ticket {
    fn drop(&mut self) {
        if self.granted {
            if !self.delivered {
                self.lock.release(&self.id);
            }
        } else {
            self.lock.state().waiting.retain(|(id, _)| id != &self.id);
            self.lock.notify();
        }
    }
}

impl HeavyLockManager {
    pub fn new(max_slots: usize) -> Self {
        Self {
            state: Mutex::new(State::with_capacity(max_slots)),
            changed: Notify::new(),
            revision: watch::Sender::new(0),
        }
    }

    pub fn max_slots(&self) -> usize {
        self.state().max_slots
    }

    pub fn set_max_slots(&self, max_slots: usize) {
        let mut st = self.state();
        st.max_slots = max_slots.max(1);
        drop(st);
        self.notify();
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn notify(&self) {
        self.changed.notify_waiters();
        self.revision
            .send_modify(|version| *version = version.wrapping_add(1));
    }

    pub(crate) fn subscribe(&self) -> watch::Receiver<u64> {
        self.revision.subscribe()
    }

    pub fn status(&self) -> HeavyLockStatus {
        let st = self.state();
        HeavyLockStatus {
            holder: st.holders.first().cloned(),
            holders: st.holders.clone(),
            max_slots: st.max_slots,
            used_slots: st.used_slots(),
            queue_depth: st.waiting.len(),
            waiting: st
                .waiting
                .iter()
                .map(|(_, request)| request.clone())
                .collect(),
        }
    }

    pub(crate) fn enqueue(self: &Arc<Self>, req: AcquireHeavyLockReq) -> Result<Ticket> {
        let same_agent = |run: &Id, agent: &Id| run == &req.run_id && agent == &req.agent_id;
        let mut st = self.state();
        if st
            .holders
            .iter()
            .any(|h| same_agent(&h.run_id, &h.agent_id))
            || st
                .waiting
                .iter()
                .any(|(_, w)| same_agent(&w.run_id, &w.agent_id))
        {
            return Err(Error::Conflict(
                "the agent already requested the heavy lock".into(),
            ));
        }
        let id = new_id();
        let slots = req.slots.unwrap_or(1).max(1);
        let repo_key = req
            .repo_key
            .map(|k| k.trim().to_string())
            .filter(|k| !k.is_empty());
        st.waiting.push_back((
            id.clone(),
            HeavyLockWaiter {
                run_id: req.run_id,
                agent_id: req.agent_id,
                command_label: req.command_label,
                repo_key,
                slots,
                enqueued_at: Utc::now(),
            },
        ));
        self.notify();
        Ok(Ticket {
            lock: self.clone(),
            id,
            enqueued: Instant::now(),
            granted: false,
            delivered: false,
        })
    }

    pub fn release(&self, id: &str) -> bool {
        let mut st = self.state();
        if !st.remove_holder_by_id(id) {
            return false;
        }
        self.notify();
        true
    }

    pub(crate) fn holds(&self, id: &str) -> bool {
        self.state().holders.iter().any(|h| h.lease_id == id)
    }

    pub(crate) fn remove_run(&self, id: &str) {
        let mut st = self.state();
        st.waiting.retain(|(_, w)| w.run_id != id);
        st.clear_holders_matching(|h| h.run_id == id);
        self.notify();
    }

    pub(crate) fn remove_agent(&self, agent: &str) {
        let mut state = self.state();
        let before = state.waiting.len();
        state.waiting.retain(|(_, waiter)| waiter.agent_id != agent);
        let was_holder = state.clear_holders_matching(|h| h.agent_id == agent);
        if was_holder || state.waiting.len() != before {
            self.notify();
        }
    }
}

impl Ticket {
    pub(crate) fn deliver(&mut self) {
        self.delivered = true;
    }

    pub(crate) fn wait_secs(&self) -> u64 {
        self.enqueued.elapsed().as_secs()
    }

    /// Wait for the lock. `lease_for` bounds an HTTP caller's lease; the
    /// engine passes `None` and releases through `remove_agent` when its
    /// agent settles, so a long build is never cut off mid-command.
    pub(crate) async fn acquire(&mut self, lease_for: Option<Duration>) -> Result<HeavyLockLease> {
        loop {
            let lock = &self.lock;
            let notified = lock.changed.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            {
                let mut st = lock.state();
                let position = st
                    .waiting
                    .iter()
                    .position(|(id, _)| id == &self.id)
                    .ok_or_else(|| Error::Conflict("heavy lock request was cancelled".into()))?;
                if st.can_admit(position)
                    && let Some((_, request)) = st.waiting.remove(position)
                {
                    let granted_slots = request.slots.clamp(1, st.max_slots);
                    st.holders.push(HeavyLockHolder {
                        lease_id: self.id.clone(),
                        run_id: request.run_id,
                        agent_id: request.agent_id,
                        command_label: request.command_label,
                        repo_key: request.repo_key,
                        slots: granted_slots,
                        acquired_at: Utc::now(),
                    });
                    self.granted = true;
                    if let Some(lease_for) = lease_for {
                        let id = self.id.clone();
                        let weak = Arc::downgrade(lock);
                        let expiry = tokio::spawn(async move {
                            tokio::time::sleep(lease_for).await;
                            if let Some(lock) = weak.upgrade() {
                                lock.release(&id);
                            }
                        });
                        st.expiries.insert(self.id.clone(), expiry.abort_handle());
                    }
                    lock.notify();
                    return Ok(HeavyLockLease {
                        lease_id: self.id.clone(),
                        wait_secs: self.wait_secs(),
                    });
                }
            }
            notified.await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn queue(lock: &Arc<HeavyLockManager>, agent: &str) -> Ticket {
        lock.enqueue(AcquireHeavyLockReq {
            run_id: "run".into(),
            agent_id: agent.into(),
            command_label: "build".into(),
            timeout_secs: None,
            repo_key: None,
            slots: None,
        })
        .unwrap()
    }

    #[tokio::test]
    async fn an_undelivered_grant_releases_immediately() {
        let lock = Arc::new(HeavyLockManager::default());
        let mut dropped = queue(&lock, "abandoned during admission");
        dropped.acquire(None).await.unwrap();
        drop(dropped);
        let mut next = queue(&lock, "next");
        tokio::time::timeout(Duration::from_secs(1), next.acquire(None))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(lock.status().holder.unwrap().agent_id, "next");
    }

    #[tokio::test]
    async fn fifo_survives_cancelled_waiters_and_expired_holders() {
        let lock = Arc::new(HeavyLockManager::default());
        let mut a = queue(&lock, "a");
        let abandoned = queue(&lock, "abandoned");
        let mut c = queue(&lock, "c");
        let mut d = queue(&lock, "d");
        drop(abandoned);
        a.acquire(Some(Duration::from_millis(25))).await.unwrap();
        a.deliver();
        assert_eq!(lock.status().queue_depth, 2);
        let d = tokio::spawn(async move {
            d.acquire(Some(Duration::from_secs(2))).await.unwrap();
            d.deliver();
        });
        let c = tokio::time::timeout(
            Duration::from_secs(2),
            c.acquire(Some(Duration::from_secs(2))),
        )
        .await
        .unwrap()
        .unwrap();
        assert!(!d.is_finished());
        assert!(lock.release(&c.lease_id));
        d.await.unwrap();
        assert_eq!(lock.status().holder.unwrap().agent_id, "d");
    }

    #[tokio::test]
    async fn an_engine_lease_never_expires_and_ends_with_its_agent() {
        let lock = Arc::new(HeavyLockManager::default());
        let mut build = queue(&lock, "builder");
        build.acquire(None).await.unwrap();
        build.deliver();
        let mut next = queue(&lock, "next");
        assert!(
            tokio::time::timeout(Duration::from_millis(100), next.acquire(None))
                .await
                .is_err(),
            "an engine lease has no expiry"
        );
        lock.remove_agent("builder");
        tokio::time::timeout(Duration::from_secs(1), next.acquire(None))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(lock.status().holder.unwrap().agent_id, "next");
    }

    /// OT-06.29: Explicit reverse-polling anti-starvation test.
    /// With 2 slots (1 held on repo-a), enqueue older 2-slot `gamma` (repo-c)
    /// then newer 1-slot `delta` (repo-d). Release the holder, then explicitly
    /// poll `delta` FIRST before polling `gamma`. `delta` must NOT cut ahead of
    /// `gamma` even though `available == 2`.
    #[tokio::test]
    async fn reverse_polled_younger_small_job_cannot_starve_older_large_job() {
        let lock = Arc::new(HeavyLockManager::new(2));
        let mut holder = lock
            .enqueue(AcquireHeavyLockReq {
                run_id: "r1".into(),
                agent_id: "holder".into(),
                command_label: "build-a".into(),
                timeout_secs: None,
                repo_key: Some("repo-a".into()),
                slots: Some(1),
            })
            .unwrap();
        let holder_lease = holder.acquire(None).await.unwrap();
        holder.deliver();

        let mut gamma = lock
            .enqueue(AcquireHeavyLockReq {
                run_id: "r2".into(),
                agent_id: "gamma".into(),
                command_label: "heavy-2slot".into(),
                timeout_secs: None,
                repo_key: Some("repo-c".into()),
                slots: Some(2),
            })
            .unwrap();
        let mut delta = lock
            .enqueue(AcquireHeavyLockReq {
                run_id: "r3".into(),
                agent_id: "delta".into(),
                command_label: "small-1slot".into(),
                timeout_secs: None,
                repo_key: Some("repo-d".into()),
                slots: Some(1),
            })
            .unwrap();

        // Release holder: available == 2.
        assert!(lock.release(&holder_lease.lease_id));

        // Explicitly poll `delta` FIRST with a bounded timeout: it must NOT acquire
        // because all 2 slots are reserved for the older eligible `gamma`.
        let delta_cut_ahead =
            tokio::time::timeout(Duration::from_millis(60), delta.acquire(None)).await;
        assert!(
            delta_cut_ahead.is_err(),
            "newer 1-slot delta must not cut ahead of older 2-slot gamma on reverse poll"
        );

        // Now poll `gamma`: it must acquire immediately with both slots.
        let gamma_lease = tokio::time::timeout(Duration::from_secs(1), gamma.acquire(None))
            .await
            .expect("gamma must acquire promptly")
            .unwrap();
        gamma.deliver();
        assert_eq!(lock.status().used_slots, 2);
        assert_eq!(lock.status().holders[0].agent_id, "gamma");

        // Once gamma releases, delta acquires cleanly.
        assert!(lock.release(&gamma_lease.lease_id));
        let delta_lease = tokio::time::timeout(Duration::from_secs(1), delta.acquire(None))
            .await
            .expect("delta must acquire after gamma releases")
            .unwrap();
        delta.deliver();
        assert_eq!(lock.status().holders[0].agent_id, "delta");
        assert!(lock.release(&delta_lease.lease_id));
    }
}
