// Which Factory run a thread belongs to, from the marks the flow engine puts in
// its `meta` (crates/otto-flows/src/executor.rs). Pure.

/** A session row, a structured thread, or anything with their marks. */
interface Marked { id: string; meta?: Record<string, unknown> | null; parent_id?: string | null }

export function isFlowRootSession(s: Marked): boolean {
  const root = s.meta?.root_session_id;
  return s.meta?.flow_root === true ||
    (s.meta?.source === 'thread_flow' && s.meta?.flow_root !== false && (root === s.id || (!root && !s.parent_id && !s.meta?.parent_session_id)));
}

/** The Factory run a thread belongs to (`meta.run_id`), or null: one of the
 *  run's agents, its lead, or the person's own thread a flow was started in. */
export function factoryRunId(s: Marked | null | undefined): string | null {
  const run = s?.meta?.run_id;
  return s && typeof run === 'string' && run && (s.meta?.source === 'thread_flow' || isFlowRootSession(s)) ? run : null;
}
