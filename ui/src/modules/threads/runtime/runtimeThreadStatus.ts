// Runtime list rows and terminal outcomes shared by first load and live updates.
import type { ProviderSession, RuntimePromptReq, RuntimeSession, Session } from '../../../lib/api/types';
import { agentThreadTitle } from '../../../lib/flowWords.ts';
import { sessionProviderSlug } from '../../../lib/providerRegistry.ts';
import { workingAgents } from '../../../lib/runtimeAgents.ts';
import { childOf } from './childThreads';

const ROW_META_KEYS = [
  'source', 'provider_slug', 'personal_agent', 'personal_agent_name', 'personal_agent_chat', 'flow_root', 'flow_preset',
  'trigger', 'routine', 'agent_mode', 'run_id', 'read_only', 'delegated_by', 'delegated_by_agent', 'delegated_by_name', 'last_turn_started_at', 'parent_session_id', 'root_session_id',
] as const;
const threadSessionRowCache = new WeakMap<RuntimeSession, Session>();

/** ACP confirms reasoning settings separately. Accepting a prompt only
 *  means the daemon accepted the request. */
export function confirmsEffort(provider?: string): boolean {
  return provider === 'grok' || provider === 'agy' || provider === 'opencode' || provider === 'muse';
}

/** Follow all confirmed driver selections, including resets and changes
 *  made by the CLI itself. A handoff drops the previous agent's capabilities
 *  while waiting for the new one to finish its handshake. */
export function liveSelection(row: RuntimeSession, ps: ProviderSession): Partial<RuntimeSession> {
  const provider = ps.provider ?? row.provider;
  const slug = ps.provider ? ps.provider_slug || provider : sessionProviderSlug(row);
  const switched = provider !== row.provider || sessionProviderSlug(row) !== slug;
  const account = row.meta?.account_id ?? '';
  const next = ps.account_id !== undefined ? (ps.account_id ?? '') : (switched ? '' : account);
  const moved = switched || next !== account;
  const selection: Partial<RuntimeSession> = {
    ...(ps.model !== undefined || moved ? { model: ps.model ?? undefined } : {}),
    ...(ps.effort !== undefined || moved ? { effort: ps.effort ?? null } : {}),
    ...(ps.access_mode ? { access_mode: ps.access_mode } : {}),
    ...(ps.capabilities || moved ? { capabilities: ps.capabilities } : {}),
  };
  if (!moved) return selection;
  const meta = { ...(row.meta ?? {}) };
  if (slug !== provider) meta.provider_slug = slug;
  else delete meta.provider_slug;
  if (next) meta.account_id = next;
  else delete meta.account_id;
  return { ...selection, provider, meta };
}

/** Use the acknowledgement only to bridge a late event. An event that
 *  already confirmed or rejected this pick wins over a slower HTTP reply.
 *  Never paint a new provider's model on the previous provider's row. */
export function acceptedSelection(row: RuntimeSession, req: RuntimePromptReq, sequence: number): RuntimeSession {
  if (row.last_sequence >= sequence || req.provider || req.account_id !== undefined) return row;
  const access_mode = req.access_mode ?? row.access_mode;
  const model = req.model === undefined ? row.model : req.model.trim() || undefined;
  const effort = !confirmsEffort(row.provider) && req.effort !== undefined &&
    (!req.effort || row.capabilities?.efforts?.includes(req.effort)) ? req.effort || null : row.effort;
  if (row.model === model && row.access_mode === access_mode && row.effort === effort) return row;
  return { ...row, access_mode, model, effort };
}

export function asThreadSession(r: RuntimeSession): Session {
  const cached = threadSessionRowCache.get(r);
  if (cached) return cached;
  const kept: Record<string, unknown> = {};
  for (const k of ROW_META_KEYS) if (r.meta && r.meta[k] !== undefined) kept[k] = r.meta[k];
  // Its turn is over: the agents it started keep it working, a command or a
  // timer only shows as running (taskStop.ts `withBackgroundState`).
  const agents = r.status === 'idle' ? workingAgents(r.background_tasks) : 0;
  const mapped: Session = {
    id: r.id, workspace_id: r.workspace_id, kind: 'agent', provider: sessionProviderSlug(r), title: r.title,
    status: agents > 0 || r.status === 'working' || r.status === 'starting' || r.status === 'awaiting_permission' ? 'working' : r.status !== 'closed' && (r.background_tasks?.length ?? 0) > 0 ? 'running' : 'idle',
    cwd: r.cwd, provider_session_id: r.native_thread_id ?? null, connection_id: null,
    created_by: r.created_by, created_at: r.created_at, last_active_at: r.last_active_at, archived: r.status === 'closed',
    ...(agents > 0 ? { working_agents: agents } : {}),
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

/** A run agent's row with a readable title ("Build · Builder", not
 *  "Build · task-01…-0"); any other thread's row unchanged. */
export function readableTitle(r: RuntimeSession): RuntimeSession {
  if (r.meta?.source !== 'thread_flow') return r;
  const title = agentThreadTitle(r.title);
  return title === r.title ? r : { ...r, title };
}

export function keepOutcome(next: RuntimeSession, prev: RuntimeSession | undefined): RuntimeSession {
  if ('last_turn_status' in next || !prev?.last_turn_status) return next;
  return { ...next, last_turn_status: prev.last_turn_status, last_error_class: prev.last_error_class ?? null };
}
