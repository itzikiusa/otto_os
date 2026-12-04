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
    waiting: VecDeque<(Id, HeavyLockWaiter)>,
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
}

impl Drop for Ticket {
    fn drop(&mut self) {
        if !self.granted {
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
        st.holder = None;
        self.notify();
        true
    }

    pub(crate) fn remove_run(&self, id: &str) {
        let mut st = self.state();
        st.waiting.retain(|(_, w)| w.run_id != id);
        if st.holder.as_ref().is_some_and(|h| h.run_id == id) {
            st.holder = None;
        }
        self.notify();
    }
}

impl Ticket {
    pub(crate) fn wait_secs(&self) -> u64 {
        self.enqueued.elapsed().as_secs()
    }

    pub(crate) async fn acquire(&mut self, lease_for: Duration) -> Result<HeavyLockLease> {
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
                if position == 0 && st.holder.is_none() {
                    let (_, request) = st.waiting.pop_front().expect("queue head exists");
                    st.holder = Some(HeavyLockHolder {
                        lease_id: self.id.clone(),
                        run_id: request.run_id,
                        agent_id: request.agent_id,
                        command_label: request.command_label,
                        acquired_at: Utc::now(),
                    });
                    self.granted = true;
                    let id = self.id.clone();
                    let weak = Arc::downgrade(lock);
                    tokio::spawn(async move {
                        tokio::time::sleep(lease_for).await;
                        if let Some(lock) = weak.upgrade() {
                            lock.release(&id);
                        }
                    });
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
        })
        .unwrap()
    }

    #[tokio::test]
    async fn fifo_survives_cancelled_waiters_and_expired_holders() {
        let lock = Arc::new(HeavyLockManager::default());
        let mut a = queue(&lock, "a");
        let abandoned = queue(&lock, "abandoned");
        let mut c = queue(&lock, "c");
        let mut d = queue(&lock, "d");
        drop(abandoned);
        a.acquire(Duration::from_millis(25)).await.unwrap();
        assert_eq!(lock.status().queue_depth, 2);
        let d = tokio::spawn(async move { d.acquire(Duration::from_secs(2)).await.unwrap() });
        let c = tokio::time::timeout(Duration::from_secs(2), c.acquire(Duration::from_secs(2)))
            .await
            .unwrap()
            .unwrap();
        assert!(!d.is_finished());
        assert!(lock.release(&c.lease_id));
        d.await.unwrap();
        assert_eq!(lock.status().holder.unwrap().agent_id, "d");
    }
}
