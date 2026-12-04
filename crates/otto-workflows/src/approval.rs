use otto_core::keyed_lock::KeyedLocks;

/// The run row and its public monitor expose one pending gate at a time.
pub async fn enter(run_id: &str) -> tokio::sync::OwnedMutexGuard<()> {
    static GATES: KeyedLocks<String> = KeyedLocks::new();
    GATES.lock(run_id).await
}

#[cfg(test)]
mod tests {
    #[tokio::test]
    async fn a_second_gate_waits_for_the_first_to_consume_its_decision() {
        let first = super::enter("approval-test-run").await;
        let other = super::enter("other-run").await;
        let second = super::enter("approval-test-run");
        tokio::pin!(second);
        assert!(futures_util::poll!(&mut second).is_pending());
        drop(first);
        drop(second.await);
        drop(other);
    }
}
