//! What a run's agents used, per step and role: where its tokens go.

use crate::types::{FlowSpend, ThreadFlowAgent};

/// The totals of the settled agents, in the order their steps began.
pub(crate) fn by_step_and_role(agents: &[ThreadFlowAgent]) -> Vec<FlowSpend> {
    let mut all: Vec<FlowSpend> = Vec::new();
    for agent in agents {
        let Some(usage) = &agent.usage else { continue };
        let at = (all.iter())
            .position(|s| s.step_id == agent.step_id && s.role == agent.role)
            .unwrap_or_else(|| {
                all.push(FlowSpend::of(agent.step_id.clone(), agent.role));
                all.len() - 1
            });
        let row = &mut all[at];
        let read = usage.cached_input_tokens.unwrap_or(0);
        let written = usage.cache_write_tokens.unwrap_or(0);
        row.agents += 1;
        row.fresh_input += usage.input_tokens.saturating_sub(read + written);
        row.cache_write += written;
        row.cache_write_1h += usage.cache_write_1h_tokens.unwrap_or(0);
        row.cache_read += read;
        row.output += usage.output_tokens;
        row.model_calls += usage.model_calls.unwrap_or(0);
        row.first_context += usage.first_context_tokens.unwrap_or(0);
        row.peak_context = (row.peak_context).max(usage.peak_context_tokens.unwrap_or(0));
    }
    all
}
