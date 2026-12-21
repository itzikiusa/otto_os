use std::collections::VecDeque;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use otto_core::{Error, Id, Result, new_id};
use serde::{Deserialize, Serialize};
use tokio::sync::{Notify, watch};

#[derive(Debug, Clone, Serialize)]
pub struct HeavyLockWaiter {
    pub run_id: Id,
    pub agent_id: Id,
    pub command_label: String,
    pub enqueued_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize)]
pub struct HeavyLockHolder {
    pub lease_id: Id,
    pub run_id: Id,
    pub agent_id: Id,
    pub command_label: String,
    pub acquired_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize)]
pub struct HeavyLockStatus {
    pub holder: Option<HeavyLockHolder>,
    pub queue_depth: usize,
    pub waiting: Vec<HeavyLockWaiter>,
}

#[derive(Debug, Deserialize)]
pub struct AcquireHeavyLockReq {
    pub run_id: Id,
    pub agent_id: Id,
    pub command_label: String,
    pub timeout_secs: Option<u64>,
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

#[derive(Default)]
struct State {
    holder: Option<HeavyLockHolder>,
    expiry: Option<tokio::task::AbortHandle>,
    waiting: VecDeque<(Id, HeavyLockWaiter)>,
}

impl State {
    fn clear_holder(&mut self) {
        self.holder = None;
        if let Some(expiry) = self.expiry.take() {
            expiry.abort();
        }
    }
}

#[derive(Default)]
pub struct HeavyLockManager {
    state: Mutex<State>,
    changed: Notify,
    revision: watch::Sender<u64>,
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
            holder: st.holder.clone(),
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
            .holder
            .as_ref()
            .is_some_and(|h| same_agent(&h.run_id, &h.agent_id))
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
        st.waiting.push_back((
            id.clone(),
            HeavyLockWaiter {
                run_id: req.run_id,
                agent_id: req.agent_id,
                command_label: req.command_label,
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
        if st
            .holder
            .as_ref()
            .is_none_or(|holder| holder.lease_id != id)
        {
            return false;
        }
        st.clear_holder();
        self.notify();
        true
    }

    pub(crate) fn holds(&self, id: &str) -> bool {
        self.state()
            .holder
            .as_ref()
            .is_some_and(|holder| holder.lease_id == id)
    }

    pub(crate) fn remove_run(&self, id: &str) {
        let mut st = self.state();
        st.waiting.retain(|(_, w)| w.run_id != id);
        if st.holder.as_ref().is_some_and(|h| h.run_id == id) {
            st.clear_holder();
        }
        self.notify();
    }

    pub(crate) fn remove_agent(&self, agent: &str) {
        let mut state = self.state();
        let before = state.waiting.len();
        state.waiting.retain(|(_, waiter)| waiter.agent_id != agent);
        let was_holder = state
            .holder
            .as_ref()
            .is_some_and(|holder| holder.agent_id == agent);
        if was_holder {
            state.clear_holder();
        }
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
                if position == 0
                    && st.holder.is_none()
                    && let Some((_, request)) = st.waiting.pop_front()
                {
                    st.holder = Some(HeavyLockHolder {
                        lease_id: self.id.clone(),
                        run_id: request.run_id,
                        agent_id: request.agent_id,
                        command_label: request.command_label,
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
                        st.expiry = Some(expiry.abort_handle());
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

/// A heavy check command Otto runs itself holds the lock through this: the
/// same FIFO queue agents wait in, so a daemon-run `cargo test --workspace`
/// never builds beside an agent's. Dropping it releases the lock.
pub(crate) struct CommandLease {
    lock: Arc<HeavyLockManager>,
    holder: Id,
    /// How long the command waited in the queue.
    pub(crate) waited: Duration,
}

impl Drop for CommandLease {
    fn drop(&mut self) {
        self.lock.remove_agent(&self.holder);
    }
}

impl HeavyLockManager {
    /// Queue command `label` of run `run_id` (shown as holder `holder`) and
    /// wait for the lock. `None` when `cancel` resolved first; the place in
    /// the queue is given up then.
    pub(crate) async fn hold_for_command(
        self: &Arc<Self>,
        run_id: &str,
        holder: Id,
        label: &str,
        cancel: impl std::future::Future<Output = ()>,
    ) -> Result<Option<CommandLease>> {
        let label = label.trim();
        let end = label.floor_char_boundary(300);
        let mut ticket = self.enqueue(AcquireHeavyLockReq {
            run_id: run_id.into(),
            agent_id: holder.clone(),
            command_label: if label.is_empty() {
                "check".into()
            } else {
                label[..end].into()
            },
            timeout_secs: None,
        })?;
        let started = Instant::now();
        tokio::select! {
            biased;
            () = cancel => Ok(None),
            granted = ticket.acquire(None) => {
                granted?;
                ticket.deliver();
                Ok(Some(CommandLease {
                    lock: self.clone(),
                    holder,
                    waited: started.elapsed(),
                }))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_daemon_command_waits_in_the_agents_queue_and_releases_on_drop() {
        let lock = Arc::new(HeavyLockManager::default());
        let mut agent = queue(&lock, "builder");
        agent.acquire(None).await.unwrap();
        agent.deliver();
        let waiter = {
            let lock = lock.clone();
            tokio::spawn(async move {
                lock.hold_for_command(
                    "run",
                    "otto-check-1".into(),
                    "cargo test",
                    std::future::pending(),
                )
                .await
            })
        };
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(lock.status().waiting[0].command_label, "cargo test");
        lock.remove_agent("builder");
        let lease = waiter.await.unwrap().unwrap().unwrap();
        assert!(lease.waited >= Duration::from_millis(40));
        assert_eq!(lock.status().holder.unwrap().agent_id, "otto-check-1");
        drop(lease);
        assert!(lock.status().holder.is_none());
        // A cancelled wait leaves the queue.
        let mut busy = queue(&lock, "busy");
        busy.acquire(None).await.unwrap();
        busy.deliver();
        let cancelled = lock
            .hold_for_command("run", "otto-check-2".into(), "x", async {})
            .await
            .unwrap();
        assert!(cancelled.is_none());
        assert_eq!(lock.status().queue_depth, 0);
    }

    fn queue(lock: &Arc<HeavyLockManager>, agent: &str) -> Ticket {
        lock.enqueue(AcquireHeavyLockReq {
            run_id: "run".into(),
            agent_id: agent.into(),
            command_label: "build".into(),
            timeout_secs: None,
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
}
