//! The per-session replay ring: the most recent sequenced events, bounded by
//! count AND encoded bytes, so a reconnecting client resumes exactly after
//! the last `sequence` it saw. Past the ring — or past T3 Code's replay
//! limits (`THREAD_RESUME_MAX_REPLAY_EVENTS` = 128,
//! `THREAD_RESUME_MAX_REPLAY_ENCODED_BYTES` = 1 MiB in
//! `apps/server/src/orchestration-v2/ThreadStream.ts`, MIT, T3 Tools Inc.) —
//! the client gets a snapshot instead ([`crate::runtime`]).

use std::collections::VecDeque;
use std::sync::Arc;

use otto_core::agent_runtime::{RuntimeEvent, RuntimeEventBody, TurnItem, TurnItemKind};

/// Ring bounds. Defaults: 256 events / 1.5 MiB.
#[derive(Debug, Clone, Copy)]
pub struct RingLimits {
    pub max_events: usize,
    pub max_bytes: usize,
}

impl Default for RingLimits {
    fn default() -> Self {
        Self {
            max_events: 256,
            max_bytes: 1_572_864,
        }
    }
}

#[derive(Debug, Default)]
pub struct EventRing {
    events: VecDeque<(Arc<RuntimeEvent>, usize)>,
    bytes: usize,
    limits: RingLimits,
}

impl EventRing {
    pub fn new(limits: RingLimits) -> Self {
        Self {
            events: VecDeque::new(),
            bytes: 0,
            limits,
        }
    }

    /// Append (seqs must increase), evicting the oldest past either bound.
    /// The newest event is always kept, however large.
    pub fn push(&mut self, ev: Arc<RuntimeEvent>) {
        debug_assert!(self.last_seq().is_none_or(|last| ev.sequence > last));
        let size = estimated_event_bytes(&ev);
        self.bytes += size;
        self.events.push_back((ev, size));
        while self.events.len() > 1
            && (self.events.len() > self.limits.max_events || self.bytes > self.limits.max_bytes)
        {
            if let Some((_, s)) = self.events.pop_front() {
                self.bytes = self.bytes.saturating_sub(s);
            }
        }
        if self.events.capacity() > 512 && self.events.len() < self.events.capacity() / 4 {
            self.events.shrink_to_fit();
        }
    }

    /// The events after `after_seq` if the ring holds all of them and they
    /// fit `max_events` / `max_bytes`; `None` → serve a snapshot.
    pub fn replayable(
        &self,
        after_seq: u64,
        max_events: usize,
        max_bytes: usize,
    ) -> Option<Vec<RuntimeEvent>> {
        // An empty ring covers nothing; the caller answers "already up to
        // date" before asking.
        if !self.covers(after_seq) {
            return None;
        }
        let start = self
            .events
            .partition_point(|(e, _)| e.sequence <= after_seq);
        let tail = self.events.range(start..);
        let tail_bytes = tail
            .clone()
            .fold(0usize, |acc, (_, s)| acc.saturating_add(*s));
        if tail.len() > max_events || tail_bytes > max_bytes {
            return None;
        }
        Some(tail.map(|(e, _)| (**e).clone()).collect())
    }

    pub fn first_seq(&self) -> Option<u64> {
        self.events.front().map(|(e, _)| e.sequence)
    }

    pub fn last_seq(&self) -> Option<u64> {
        self.events.back().map(|(e, _)| e.sequence)
    }

    pub fn len(&self) -> usize {
        self.events.len()
    }

    pub fn is_empty(&self) -> bool {
        self.events.is_empty()
    }

    /// Can the ring alone answer "everything after `after_seq`"? True when
    /// nothing after it was evicted.
    pub fn covers(&self, after_seq: u64) -> bool {
        match self.first_seq() {
            Some(first) => after_seq.saturating_add(1) >= first,
            None => false,
        }
    }

    /// Events with `seq > after_seq`, oldest first.
    pub fn after(&self, after_seq: u64) -> Vec<RuntimeEvent> {
        let start = self
            .events
            .partition_point(|(e, _)| e.sequence <= after_seq);
        self.events
            .iter()
            .skip(start)
            .map(|(e, _)| (**e).clone())
            .collect()
    }
}

/// O(1)/O(fields) conservative estimate of an event's encoded JSON byte size,
/// avoiding `serde_json::to_writer` under `Mutex<State>` on every emitted event.
pub fn estimated_event_bytes(ev: &RuntimeEvent) -> usize {
    128usize
        .saturating_add(ev.session_id.len())
        .saturating_add(estimated_body_bytes(&ev.body))
}

fn estimated_body_bytes(body: &RuntimeEventBody) -> usize {
    match body {
        RuntimeEventBody::ProviderSessionUpdated { provider_session } => 256usize
            .saturating_add(provider_session.cwd.len())
            .saturating_add(provider_session.model.as_deref().map_or(0, str::len))
            .saturating_add(provider_session.last_error.as_deref().map_or(0, str::len))
            .saturating_add(provider_session.title.as_deref().map_or(0, str::len))
            .saturating_add(provider_session.background_tasks.len().saturating_mul(96)),
        RuntimeEventBody::ProviderThreadUpdated { provider_thread } => 128usize.saturating_add(
            provider_thread
                .native_thread_id
                .as_deref()
                .map_or(0, str::len),
        ),
        RuntimeEventBody::ProviderTurnUpdated { provider_turn } => 160usize
            .saturating_add(provider_turn.id.len())
            .saturating_add(provider_turn.model.as_deref().map_or(0, str::len))
            .saturating_add(provider_turn.effort.as_deref().map_or(0, str::len)),
        RuntimeEventBody::TurnItemUpdated { turn_item } => estimated_item_bytes(turn_item),
        RuntimeEventBody::RuntimeRequestUpdated { runtime_request } => 192usize
            .saturating_add(runtime_request.id.len())
            .saturating_add(
                runtime_request
                    .question_title
                    .as_deref()
                    .map_or(0, str::len),
            )
            .saturating_add(runtime_request.questions.len().saturating_mul(128))
            .saturating_add(
                runtime_request
                    .answers
                    .as_ref()
                    .map_or(0, |a| a.len().saturating_mul(64)),
            ),
        RuntimeEventBody::PlanUpdated { plan } => 96usize
            .saturating_add(plan.id.len())
            .saturating_add(plan.explanation.as_deref().map_or(0, str::len))
            .saturating_add(
                plan.steps
                    .iter()
                    .map(|s| s.id.len().saturating_add(s.text.len()).saturating_add(32))
                    .sum::<usize>(),
            ),
        RuntimeEventBody::QueueUpdated { queued_prompts } => {
            queued_prompts.iter().fold(48usize, |acc, q| {
                acc.saturating_add(96usize.saturating_add(q.text.len()))
            })
        }
        RuntimeEventBody::CommandsUpdated { commands } => {
            commands.iter().fold(48usize, |acc, c| {
                acc.saturating_add(
                    48usize
                        .saturating_add(c.name.len())
                        .saturating_add(c.description.len())
                        .saturating_add(c.hint.as_deref().map_or(0, str::len)),
                )
            })
        }
        RuntimeEventBody::McpServersUpdated { mcp_servers } => {
            48usize.saturating_add(mcp_servers.len().saturating_mul(96))
        }
        RuntimeEventBody::CommandOutputDelta { item_id, chunk } => 56usize
            .saturating_add(item_id.len())
            .saturating_add(chunk.len()),
        RuntimeEventBody::TurnTerminal {
            turn_id,
            failure,
            reason,
            ..
        } => 96usize
            .saturating_add(turn_id.len())
            .saturating_add(reason.as_deref().map_or(0, str::len))
            .saturating_add(
                failure
                    .as_ref()
                    .map_or(0, |f| 64usize.saturating_add(f.message.len())),
            ),
        RuntimeEventBody::SessionClosed | RuntimeEventBody::SessionDeleted => 32,
    }
}

fn estimated_item_bytes(item: &TurnItem) -> usize {
    let base = 192usize
        .saturating_add(item.id.len())
        .saturating_add(item.turn_id.as_deref().map_or(0, str::len))
        .saturating_add(item.title.as_deref().map_or(0, str::len))
        .saturating_add(item.error.as_deref().map_or(0, str::len))
        .saturating_add(item.parent_item_id.as_deref().map_or(0, str::len));
    let kind_bytes = match &item.kind {
        TurnItemKind::UserMessage { text, attachments } => text
            .len()
            .saturating_add(attachments.len().saturating_mul(96)),
        TurnItemKind::AssistantMessage {
            message_id, text, ..
        } => message_id.len().saturating_add(text.len()),
        TurnItemKind::Reasoning { text, .. } => text.len(),
        TurnItemKind::TodoList {
            plan_id,
            steps,
            explanation,
        } => plan_id
            .len()
            .saturating_add(explanation.as_deref().map_or(0, str::len))
            .saturating_add(
                steps
                    .iter()
                    .map(|s| s.id.len().saturating_add(s.text.len()).saturating_add(32))
                    .sum::<usize>(),
            ),
        TurnItemKind::FileChange {
            file_name,
            diff_str,
            old_str,
            new_str,
        } => file_name
            .len()
            .saturating_add(diff_str.as_deref().map_or(0, str::len))
            .saturating_add(old_str.as_deref().map_or(0, str::len))
            .saturating_add(new_str.as_deref().map_or(0, str::len)),
        TurnItemKind::CommandExecution { input, output, .. } => input
            .len()
            .saturating_add(output.as_deref().map_or(0, str::len)),
        TurnItemKind::DynamicTool {
            tool_name,
            input,
            output,
            images,
            image_files,
        } => tool_name
            .len()
            .saturating_add(estimated_json_val(input))
            .saturating_add(output.as_deref().map_or(0, str::len))
            .saturating_add(images.len().saturating_mul(128))
            .saturating_add(
                image_files
                    .iter()
                    .map(|s| s.len().saturating_add(4))
                    .sum::<usize>(),
            ),
        TurnItemKind::WebSearch { patterns } => patterns
            .iter()
            .map(|p| p.len().saturating_add(4))
            .sum::<usize>(),
        TurnItemKind::ApprovalRequest {
            request_id,
            prompt,
            reason,
            options,
            ..
        } => request_id
            .len()
            .saturating_add(prompt.as_deref().map_or(0, str::len))
            .saturating_add(reason.as_deref().map_or(0, str::len))
            .saturating_add(options.len().saturating_mul(64)),
        TurnItemKind::SessionBoundary { handoff } => handoff
            .as_ref()
            .map_or(0, |h| 128usize.saturating_add(h.text.len())),
        TurnItemKind::SystemNotice { message, .. } => message.len().saturating_add(32),
        TurnItemKind::Subagent {
            tool_name,
            description,
            subagent_type,
            prompt,
            output,
            last_tool,
            ..
        } => tool_name
            .len()
            .saturating_add(description.as_deref().map_or(0, str::len))
            .saturating_add(subagent_type.as_deref().map_or(0, str::len))
            .saturating_add(prompt.as_deref().map_or(0, str::len))
            .saturating_add(output.as_deref().map_or(0, str::len))
            .saturating_add(last_tool.as_deref().map_or(0, str::len)),
        TurnItemKind::Error { failure } => 64usize.saturating_add(failure.message.len()),
    };
    base.saturating_add(kind_bytes)
}

fn estimated_json_val(v: &serde_json::Value) -> usize {
    match v {
        serde_json::Value::Null => 4,
        serde_json::Value::Bool(_) => 5,
        serde_json::Value::Number(_) => 12,
        serde_json::Value::String(s) => s.len().saturating_add(2),
        serde_json::Value::Array(a) => a.iter().fold(2usize, |acc, x| {
            acc.saturating_add(estimated_json_val(x).saturating_add(1))
        }),
        serde_json::Value::Object(m) => m.iter().fold(2usize, |acc, (k, val)| {
            acc.saturating_add(
                k.len()
                    .saturating_add(4)
                    .saturating_add(estimated_json_val(val)),
            )
        }),
    }
}

/// Encoded JSON size of one event (exact, used by tests).
pub fn encoded_len(ev: &RuntimeEvent) -> usize {
    struct Count(usize);
    impl std::io::Write for Count {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0 += buf.len();
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut n = Count(0);
    match serde_json::to_writer(&mut n, ev) {
        Ok(()) => n.0,
        Err(_) => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Utc;
    use otto_core::agent_runtime::RuntimeEventBody;

    fn ev(seq: u64, chunk: &str) -> Arc<RuntimeEvent> {
        Arc::new(RuntimeEvent {
            session_id: "s".into(),
            sequence: seq,
            ts: Utc::now(),
            body: RuntimeEventBody::CommandOutputDelta {
                item_id: "i".into(),
                chunk: chunk.into(),
            },
        })
    }

    #[test]
    fn ring_replays_after_seq_and_reports_coverage() {
        let mut ring = EventRing::new(RingLimits {
            max_events: 3,
            max_bytes: usize::MAX,
        });
        assert!(!ring.covers(0));
        for s in 1..=5 {
            ring.push(ev(s, "x"));
        }
        assert_eq!((ring.len(), ring.first_seq()), (3, Some(3)));
        assert!(ring.covers(2) && ring.covers(4) && !ring.covers(1));
        let seqs: Vec<u64> = ring.after(3).iter().map(|e| e.sequence).collect();
        assert_eq!(seqs, vec![4, 5]);
        assert!(ring.after(5).is_empty());
        assert!(ring.replayable(1, 128, usize::MAX).is_none(), "evicted");
        assert_eq!(ring.replayable(2, 128, usize::MAX).unwrap().len(), 3);
        assert!(
            ring.replayable(2, 2, usize::MAX).is_none(),
            "over the event cap"
        );
        assert!(ring.replayable(2, 128, 10).is_none(), "over the byte cap");
        assert!(ring.replayable(5, 0, 0).unwrap().is_empty());
    }

    #[test]
    fn encoded_len_counts_exactly_what_serde_json_writes() {
        for chunk in ["", "plain", "quotes \" and \\ and \n escapes", "ünïcødé ✓"] {
            let e = ev(7, chunk);
            assert_eq!(encoded_len(&e), serde_json::to_vec(&*e).unwrap().len());
        }
    }

    #[test]
    fn ring_evicts_by_bytes_but_keeps_the_newest() {
        let one = encoded_len(&ev(1, &"a".repeat(100)));
        let mut ring = EventRing::new(RingLimits {
            max_events: 100,
            max_bytes: one * 2 - 1,
        });
        ring.push(ev(1, &"a".repeat(100)));
        ring.push(ev(2, &"b".repeat(100)));
        assert_eq!(ring.first_seq(), Some(2), "byte budget evicted seq 1");
        ring.push(ev(3, &"c".repeat(10_000)));
        assert_eq!((ring.len(), ring.last_seq()), (1, Some(3)));
    }

    #[test]
    fn replayable_saturates_large_event_sizes_without_overflow() {
        let mut ring = EventRing::new(RingLimits {
            max_events: 16,
            max_bytes: usize::MAX,
        });
        ring.events.push_back((ev(1, "a"), usize::MAX));
        ring.events.push_back((ev(2, "b"), 128));
        assert!(
            ring.replayable(0, 16, usize::MAX - 1).is_none(),
            "saturated sum must exceed max_bytes rather than wrapping or panicking"
        );
    }
}
