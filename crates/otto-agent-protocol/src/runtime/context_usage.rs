//! Keep context occupancy on both the current turn and its thread.
use super::{emit, Inner, Live, ProviderThread, RuntimeEventBody, State, Utc};

pub(super) fn update(
    inner: &Inner,
    live: &Live,
    st: &mut State,
    usage: otto_core::agent_runtime::ThreadTokenUsage,
) {
    // Two successive turns may report identical occupancy. Record
    // the current turn before deduplicating the thread event.
    if let Some(mut turn) = st
        .turn
        .as_ref()
        .and_then(|t| st.proj.turns.get(&t.id))
        .filter(|t| t.context_used_tokens != Some(usage.used_tokens))
        .cloned()
    {
        turn.context_used_tokens = Some(usage.used_tokens);
        emit(
            inner,
            live,
            st,
            RuntimeEventBody::ProviderTurnUpdated {
                provider_turn: turn,
            },
        );
    }
    if st
        .proj
        .thread
        .as_ref()
        .and_then(|t| t.context_usage.as_ref())
        == Some(&usage)
    {
        return;
    }
    let provider_thread = ProviderThread {
        native_thread_id: st.session.native_thread_id.clone(),
        goal: st.proj.thread.as_ref().and_then(|t| t.goal.clone()),
        context_usage: Some(usage),
        updated_at: Utc::now(),
    };
    emit(
        inner,
        live,
        st,
        RuntimeEventBody::ProviderThreadUpdated { provider_thread },
    );
}
