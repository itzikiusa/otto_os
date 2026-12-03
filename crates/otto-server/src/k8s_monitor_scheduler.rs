//! Kubernetes-monitor supervisor: keeps one collector loop alive per enabled cluster.
//! Parks until `K8sClusterUpdated`, `CancelSignal`, or backstop timer (300 s idle / 60 s active).

use std::collections::HashMap;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
use std::time::Duration;

use otto_core::{event::Event, Id};
use otto_state::K8sMonitorRepo;
use tokio::{sync::broadcast::error::RecvError, task::JoinHandle};
use tracing::{info, warn};

use crate::{cancel_signal::CancelSignal, state::ServerCtx};

const ACTIVE_SCAN: Duration = Duration::from_secs(60);
const IDLE_SCAN: Duration = Duration::from_secs(300);

struct Running {
    handle: JoinHandle<()>,
    cancel: Arc<AtomicBool>,
    updated_at: String,
}

impl Running {
    fn stop(self) {
        self.cancel.store(true, Ordering::Relaxed);
        self.handle.abort();
    }
}

/// What a scan should do — pure so it can be unit-tested.
#[derive(Debug, Default, PartialEq)]
pub struct Reconcile {
    pub stop: Vec<String>,
    pub start: Vec<(String, String)>,
}

/// `running`: cluster_id → config `updated_at`; `enabled`: rows that should run.
pub fn reconcile(running: &HashMap<String, String>, enabled: &[(String, String)]) -> Reconcile {
    let want: HashMap<&str, &str> = enabled
        .iter()
        .map(|(id, u)| (id.as_str(), u.as_str()))
        .collect();
    let mut stop: Vec<String> = running
        .iter()
        .filter(|(id, u)| want.get(id.as_str()).is_none_or(|w| *w != u.as_str()))
        .map(|(id, _)| id.clone())
        .collect();
    stop.sort();
    let start = enabled
        .iter()
        .filter(|(id, u)| running.get(id).is_none_or(|cur| cur != u))
        .cloned()
        .collect();
    Reconcile { stop, start }
}

pub fn start(ctx: ServerCtx) -> CancelSignal {
    let cancel = CancelSignal::new();
    otto_core::supervise::spawn_boxed(supervise(ctx, cancel.clone()));
    cancel
}

async fn supervise(ctx: ServerCtx, cancel: CancelSignal) {
    let repo = K8sMonitorRepo::new(ctx.pool.clone());
    let mut running: HashMap<String, Running> = HashMap::new();
    let mut events = Some(ctx.events.subscribe());
    'scan: loop {
        if cancel.is_cancelled() {
            break;
        }
        running.retain(|id, r| {
            let alive = !r.handle.is_finished();
            if !alive {
                info!(cluster = %id, "k8s monitor: loop ended");
            }
            alive
        });
        match repo.list_enabled().await {
            Ok(rows) => {
                let enabled: Vec<_> = rows
                    .into_iter()
                    .map(|r| (r.cluster_id, r.updated_at))
                    .collect();
                let snap: HashMap<_, _> = running
                    .iter()
                    .map(|(id, r)| (id.clone(), r.updated_at.clone()))
                    .collect();
                let plan = reconcile(&snap, &enabled);
                for id in plan.stop {
                    if let Some(r) = running.remove(&id) {
                        info!(cluster = %id, "k8s monitor: stopping loop");
                        r.stop();
                    }
                }
                for (id, updated_at) in plan.start {
                    info!(cluster = %id, "k8s monitor: starting loop");
                    let flag = Arc::new(AtomicBool::new(false));
                    let cid: Id = id.clone();
                    let handle = tokio::spawn(otto_k8s::monitor::collector::run_loop(
                        ctx.clone(),
                        cid,
                        flag.clone(),
                    ));
                    running.insert(
                        id,
                        Running {
                            handle,
                            cancel: flag,
                            updated_at,
                        },
                    );
                }
            }
            Err(e) => warn!("k8s monitor scheduler: {e}"),
        }

        let wait = [ACTIVE_SCAN, IDLE_SCAN][usize::from(running.is_empty())];
        let deadline = tokio::time::Instant::now() + wait;
        loop {
            let left = deadline.saturating_duration_since(tokio::time::Instant::now());
            if left.is_zero() {
                break;
            }
            let Some(rx) = events.as_mut() else {
                if cancel.sleep(left).await {
                    break 'scan;
                }
                break;
            };
            tokio::select! {
                stop = cancel.sleep(left) => if stop { break 'scan; } else { break; },
                ev = rx.recv() => match ev {
                    Ok(Event::K8sClusterUpdated { cluster_id, deleted: true }) => {
                        if let Some(r) = running.remove(cluster_id.as_str()) {
                            info!(cluster = %cluster_id, "k8s monitor: cluster deleted; stopping loop");
                            r.stop();
                        }
                    }
                    Ok(Event::K8sClusterUpdated { deleted: false, .. }) | Err(RecvError::Lagged(_)) => break,
                    Ok(_) => {}
                    Err(RecvError::Closed) => events = None,
                },
            }
        }
    }
    for (_, r) in running.drain() {
        r.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reconcile_starts_stops_and_restarts_on_change() {
        let running: HashMap<String, String> = [
            ("a".to_string(), "t1".to_string()),
            ("b".to_string(), "t1".to_string()),
        ]
        .into();
        let enabled = vec![
            ("a".to_string(), "t2".to_string()),
            ("c".to_string(), "t1".to_string()),
        ];
        let d = reconcile(&running, &enabled);
        assert_eq!(d.stop, vec!["a".to_string(), "b".to_string()]);
        assert_eq!(
            d.start,
            vec![
                ("a".to_string(), "t2".to_string()),
                ("c".to_string(), "t1".to_string())
            ]
        );
    }

    #[test]
    fn reconcile_is_a_noop_when_in_sync() {
        let running: HashMap<String, String> = [("a".to_string(), "t1".to_string())].into();
        let d = reconcile(&running, &[("a".to_string(), "t1".to_string())]);
        assert_eq!(d, Reconcile::default());
    }
}
