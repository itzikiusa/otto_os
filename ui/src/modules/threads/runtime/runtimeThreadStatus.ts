// Runtime list rows and terminal outcomes shared by first load and live updates.
import type { RuntimeSession, Session } from '../../../lib/api/types';
import { sessionProviderSlug } from '../../../lib/providers';
import { childOf } from './childThreads';

const ROW_META_KEYS = [
  'source', 'provider_slug', 'personal_agent', 'personal_agent_name', 'personal_agent_chat', 'flow_root', 'flow_preset',
  'trigger', 'routine', 'agent_mode', 'run_id', 'read_only', 'delegated_by', 'delegated_by_agent', 'delegated_by_name', 'last_turn_started_at', 'parent_session_id', 'root_session_id',
] as const;
const threadSessionRowCache = new WeakMap<RuntimeSession, Session>();

export function asThreadSession(r: RuntimeSession): Session {
  const cached = threadSessionRowCache.get(r);
  if (cached) return cached;
  const kept: Record<string, unknown> = {};
  for (const k of ROW_META_KEYS) if (r.meta && r.meta[k] !== undefined) kept[k] = r.meta[k];
  const mapped: Session = {
    id: r.id, workspace_id: r.workspace_id, kind: 'agent', provider: sessionProviderSlug(r), title: r.title,
    status: r.status === 'working' || r.status === 'starting' || r.status === 'awaiting_permission' ? 'working' : r.status !== 'closed' && (r.background_tasks?.length ?? 0) > 0 ? 'running' : 'idle',
    cwd: r.cwd, provider_session_id: r.native_thread_id ?? null, connection_id: null,
    created_by: r.created_by, created_at: r.created_at, last_active_at: r.last_active_at, archived: r.status === 'closed',
    meta: {
      ...kept, surface: 'threads', runtime: 'structured',
      parent_session_id: childOf(r)?.id ?? r.parent_id ?? kept.parent_session_id,
      ...(r.meta?.council ? { council_seat: r.meta.council.seat } : {}),
      ...(r.status === 'awaiting_permission' ? { runtime_waiting: true } : {}),
      ...(r.last_turn_status ? { last_turn_status: r.last_turn_status } : {}),
      ...(r.last_error_class ? { last_error_class: r.last_error_class } : {}),
    },
  };
  threadSessionRowCache.set(r, mapped);
  return mapped;
}

export function turnOutcomeOf(status: string, failure?: { class?: string; message?: string } | null): Pick<RuntimeSession, 'last_turn_status' | 'last_error_class'> {
  if (status === 'failed') {
    const cls = failure?.class ?? '';
    const msg = failure?.message ?? '';
    const errorClass = cls === 'usage_limit' || /usage limit|rate.?limit|quota|\b429\b|too many requests/i.test(msg)
      ? 'usage_limit' : cls === 'auth' || /not (?:logged|signed) in|\/login|unauthori[sz]ed|\b401\b|invalid api key/i.test(msg) ? 'auth' : 'provider';
    return { last_turn_status: 'failed', last_error_class: errorClass };
  }
  if (status === 'interrupted' || status === 'cancelled') return { last_turn_status: 'interrupted', last_error_class: null };
  return { last_turn_status: 'completed', last_error_class: null };
}

export function keepOutcome(next: RuntimeSession, prev: RuntimeSession | undefined): RuntimeSession {
  if ('last_turn_status' in next || !prev?.last_turn_status) return next;
  return { ...next, last_turn_status: prev.last_turn_status, last_error_class: prev.last_error_class ?? null };
}
