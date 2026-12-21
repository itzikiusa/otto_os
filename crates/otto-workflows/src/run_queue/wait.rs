//! FIFO execution gate shared by fresh runs and restart recovery.
use otto_core::Id;
use otto_state::WorkflowsRepo;

/// Wait for a run-gate permit — keeping the run's FIFO place — unless the
/// queued run is canceled first (`None`; also `None` when the gate closed).
pub async fn park_until_permit_or_cancel<'a>(
    gate: &'a tokio::sync::Semaphore,
    pool: &otto_state::DbPool,
    run_id: &Id,
) -> Option<tokio::sync::SemaphorePermit<'a>> {
    use tokio::sync::broadcast::error::RecvError;
    let mut cancels = otto_state::workflows::subscribe_cancels();
    let repo = WorkflowsRepo::new(pool.clone());
    let acquire = gate.acquire();
    tokio::pin!(acquire);
    let canceled = tokio::select! {
        biased;
        permit = &mut acquire => return permit.ok(),
        canceled = repo.is_canceled(run_id) => canceled,
    };
    if canceled {
        return None;
    }
    loop {
        tokio::select! {
            permit = &mut acquire => return permit.ok(),
            ev = cancels.recv() => {
                let ours = match ev {
                    Ok(id) => id == *run_id,
                    Err(RecvError::Lagged(_)) => true,
                    Err(RecvError::Closed) => false,
                };
                if ours && repo.is_canceled(run_id).await {
                    return None;
                }
            }
        }
    }
}

/// Apply a durable absolute start deadline to the FIFO wait. A returned
/// permit is checked again by the caller after it reloads the pinned graph.
pub async fn wait_for_slot<'a>(
    gate: &'a tokio::sync::Semaphore,
    pool: &otto_state::DbPool,
    run_id: &Id,
    deadline: Option<i64>,
) -> Result<Option<tokio::sync::SemaphorePermit<'a>>, tokio::time::error::Elapsed> {
    let wait = park_until_permit_or_cancel(gate, pool, run_id);
    match deadline {
        Some(until) => tokio::time::timeout(remaining(until, chrono::Utc::now()), wait).await,
        None => Ok(wait.await),
    }
}

fn remaining(until: i64, now: chrono::DateTime<chrono::Utc>) -> std::time::Duration {
    chrono::DateTime::from_timestamp(until, 0)
        .and_then(|t| t.signed_duration_since(now).to_std().ok())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn absolute_deadline_counts_time_already_spent_waiting() {
        let now = chrono::DateTime::from_timestamp(1_000, 500_000_000).unwrap();
        assert_eq!(remaining(1_000, now), std::time::Duration::ZERO);
        assert_eq!(
            remaining(1_005, now),
            std::time::Duration::from_millis(4500)
        );
    }
}
