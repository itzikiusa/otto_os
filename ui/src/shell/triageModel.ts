import { safeJsonParse, safeJsonParseResult } from '../lib/safeJson.ts';
// Pure data model, sorting, permission helpers, and keyboard triage intent
// mapping for the global `⌘⇧A` Cross-Workspace Triage Bar (`TriageBar.svelte`).

import type { ActiveWorkflowRun, McpApproval, Session, WorkspaceWithRole } from '../lib/api/types';
import { agentThreadNames, plainThreadTitle } from '../lib/personalAgentBadges.ts';
import { hiddenFromAgents, opensInThreads, SCRATCH_ID } from '../lib/stores/sessionBuckets.ts';
import { runWaits } from '../lib/workflowRunWords.ts';

export type TriageItemKind = 'approval' | 'session' | 'thread' | 'workflow';

export interface TriageApprovalDetails {
  /** Concrete action lead ("Approve db.write on ledger") so similar asks differ. */
  summary: string;
  /** Who or what raised the request (kind + identifier). */
  requester: string;
  /** Optional caller-supplied justification / detail distinct from the title. */
  reason: string | null;
  /** Risk label when supplied by policy ("high", "medium", etc.). */
  risk: string | null;
  /** Compact, redacted argument preview (empty string when no arguments). */
  argsPreview: string;
  /** Pretty-formatted redacted JSON when arguments exist (for full inspection). */
  argsPretty: string;
}

export interface TriageSessionSummary {
  id: string;
  title?: string | null;
  provider: string;
  workspace_id?: string | null;
  archived?: boolean;
  last_active_at?: string;
  meta?: { scope?: string; ui_scope?: string; [k: string]: unknown } | null;
}

export interface TriageItem {
  id: string;
  kind: TriageItemKind;
  title: string;
  detail: string;
  workspaceId: string | null;
  workspaceName: string;
  at?: string;
  approval?: McpApproval;
  approvalDetails?: TriageApprovalDetails;
  sessionId?: string;
  provider?: string;
  route?: string;
}

export interface RuntimeWaitingLike {
  id: string;
  title?: string | null;
  at?: number | null;
}

export type TriageKeyIntent = 'next' | 'prev' | 'approve' | 'deny' | 'open' | 'refresh' | null;

const AGENT_REQUESTER_KINDS = ['mcp_server', 'gateway', 'agent'];

export function requesterMayDecideApproval(a: Pick<McpApproval, 'requested_by_kind'>): boolean {
  return AGENT_REQUESTER_KINDS.includes(a.requested_by_kind ?? '');
}

export function canDecideTriageApproval(
  a: Pick<McpApproval, 'requested_by' | 'requested_by_kind' | 'server_id' | 'tool'>,
  meId: string | null | undefined,
  canServer: (serverId: string, tool?: string) => boolean,
  canAdmin: () => boolean,
): boolean {
  const allowedRequester = a.requested_by !== meId || requesterMayDecideApproval(a);
  const hasAccess = a.server_id ? canServer(a.server_id, a.tool ?? undefined) : canAdmin();
  return allowedRequester && hasAccess;
}

export function triageBlockedReason(
  a: Pick<McpApproval, 'requested_by' | 'requested_by_kind'>,
  meId: string | null | undefined,
): string {
  return a.requested_by === meId && !requesterMayDecideApproval(a)
    ? 'You raised this request yourself — another admin has to decide it'
    : 'You don’t have approve access to this server';
}

function isThreadSession(s: TriageSessionSummary, pool: ReadonlyMap<string, Session>): boolean {
  const meta = s.meta;
  if (meta?.threads_terminal === true || meta?.surface === 'agents') return false;
  if (opensInThreads(s as Session, pool)) return true;
  // Older rows predate meta.surface.
  return meta?.scope === 'threads' || meta?.ui_scope === 'threads';
}

/** Project a full Session down to the small fields triage needs, avoiding
 *  retaining arbitrary metadata blobs across workspaces. */
export function compactTriageSession(s: Session): TriageSessionSummary {
  const meta = s.meta as Record<string, unknown> | null | undefined;
  const slimMeta: Record<string, unknown> = {};
  if (meta) {
    for (const k of [
      'surface', 'threads_terminal', 'ide_terminal', 'show_in_agents', 'delegated_by', 'parent_session_id', 'handover_from',
      'scope', 'ui_scope', 'hidden', 'kind', 'origin', 'source', 'automation', 'scheduled_task_id', 'workflow_run_id', 'loop_id', 'personal_agent_id', 'personal_agent', 'personal_agent_name',
    ]) {
      if (meta[k] !== undefined) slimMeta[k] = meta[k];
    }
  }
  return {
    id: s.id,
    title: s.title,
    provider: s.provider,
    workspace_id: s.workspace_id,
    archived: s.archived,
    last_active_at: s.last_active_at,
    meta: Object.keys(slimMeta).length > 0 ? slimMeta : null,
  };
}

const approvalDetailsCache = new WeakMap<object, TriageApprovalDetails>();

/** Build the concrete authorization details (target, requester, reason,
 *  redacted arguments) shown on a triage approval row before Approve/Deny.
 *  Memoized per approval object and parses `args_redacted_json` at most once. */
export function triageApprovalDetails(
  a: Pick<
    McpApproval,
    'kind' | 'tool' | 'title' | 'detail' | 'args_redacted_json' | 'risk_label' | 'requested_by' | 'requested_by_kind' | 'requested_by_session_id'
  >,
): TriageApprovalDetails {
  const cached = approvalDetailsCache.get(a);
  if (cached) return cached;

  let parsedArgs: unknown = undefined;
  let parsedOk = false;
  let argsPreview = '';
  let argsPretty = '';
  const rawArgs = (a.args_redacted_json ?? '').trim();
  if (rawArgs && rawArgs !== '{}' && rawArgs !== '[]' && rawArgs !== 'null') {
    try {
      const res = safeJsonParseResult(rawArgs);
      if (!res.ok) throw res.error;
      parsedArgs = res.value;
      parsedOk = true;
      if (parsedArgs && typeof parsedArgs === 'object' && !Array.isArray(parsedArgs)) {
        const entries = Object.entries(parsedArgs as Record<string, unknown>);
        if (entries.length > 0) {
          argsPretty = JSON.stringify(parsedArgs, null, 2);
          const pairs = entries.slice(0, 4).map(([k, v]) => {
            const val = typeof v === 'string' ? v.replace(/\s+/g, ' ').trim() : JSON.stringify(v);
            const clipped = val && val.length > 64 ? `${val.slice(0, 61)}…` : val;
            return `${k}=${clipped}`;
          });
          argsPreview = entries.length > 4 ? `${pairs.join(' · ')} (+${entries.length - 4} more)` : pairs.join(' · ');
        }
      } else if (parsedArgs !== null && parsedArgs !== undefined) {
        argsPretty = JSON.stringify(parsedArgs, null, 2);
        argsPreview = argsPretty.replace(/\s+/g, ' ').slice(0, 180);
      }
    } catch {
      argsPretty = rawArgs;
      argsPreview = rawArgs.replace(/\s+/g, ' ').slice(0, 180);
    }
  }

  const summary = approvalAskFromParsed(a, parsedOk ? parsedArgs : undefined);
  const kindLabel = a.requested_by_kind ? a.requested_by_kind.replace(/_/g, ' ') : '';
  const who = a.requested_by?.trim() || a.requested_by_session_id?.trim() || '';
  const requester = [kindLabel, who].filter(Boolean).join(' · ') || 'Unknown requester';
  const rawDetail = a.detail?.trim() ?? '';
  const reason = rawDetail && rawDetail !== a.title.trim() ? rawDetail : null;
  const risk = a.risk_label?.trim() || null;

  const details: TriageApprovalDetails = { summary, requester, reason, risk, argsPreview, argsPretty };
  approvalDetailsCache.set(a, details);
  return details;
}

/** Resolve ID-based selection across live updates. An item inserted above the
 *  selected row never shifts selection onto a different request; if the
 *  selected item disappears, selection clears (`lost: true`) so the user must
 *  explicitly reselect before approving or denying. */
export function resolveTriageSelection(
  items: readonly Pick<TriageItem, 'id'>[],
  selectedId: string | null,
  opts: { allowAutoSelect: boolean },
): { selectedId: string | null; index: number; lost: boolean } {
  if (items.length === 0) return { selectedId: null, index: -1, lost: selectedId !== null };
  if (selectedId !== null) {
    const idx = items.findIndex((i) => i.id === selectedId);
    if (idx >= 0) return { selectedId, index: idx, lost: false };
    return { selectedId: null, index: -1, lost: true };
  }
  if (opts.allowAutoSelect) return { selectedId: items[0].id, index: 0, lost: false };
  return { selectedId: null, index: -1, lost: false };
}

function ts(iso?: string): number {
  if (!iso) return 0;
  const n = Date.parse(iso);
  return Number.isFinite(n) ? n : 0;
}

/** Combine pending MCP approvals + blocked/waiting sessions & threads across
 *  ALL workspaces, and the current workspace's waiting workflow runs. Approvals come first (actionable inline), then waiting
 *  sessions/threads, sorted newest-first within each group. */
export function buildTriageItems(input: {
  approvals: readonly McpApproval[];
  sessions: readonly TriageSessionSummary[];
  otherWsSessions: readonly TriageSessionSummary[];
  needsYou: Record<string, boolean>;
  runtimeWaiting: readonly RuntimeWaitingLike[];
  /** The current workspace's active runs (the only ones this window knows). */
  runs?: readonly ActiveWorkflowRun[];
  workspaces: readonly Pick<WorkspaceWithRole, 'id' | 'name'>[];
  currentWorkspaceId: string | null;
}): TriageItem[] {
  const wsNameById = new Map<string, string>();
  for (const w of input.workspaces) wsNameById.set(w.id, w.name);
  const labelForWs = (id: string | null | undefined): string => {
    if (!id) return 'Global';
    return wsNameById.get(id) ?? 'Workspace';
  };

  const approvalRows: TriageItem[] = [...input.approvals]
    .sort((a, b) => ts(b.created_at) - ts(a.created_at))
    .map((a) => {
      const parts = [a.server_name, a.tool].filter(Boolean);
      return {
        id: `approval:${a.id}`,
        kind: 'approval',
        title: a.title,
        detail: parts.length ? `MCP approval · ${parts.join(' → ')}` : 'MCP approval',
        workspaceId: a.workspace_id ?? null,
        workspaceName: labelForWs(a.workspace_id),
        at: a.created_at,
        approval: a,
        approvalDetails: triageApprovalDetails(a),
        route: 'mcp/activity',
      };
    });

  // Use the live row in preference to a possibly older catalog snapshot.
  const pool = new Map<string, Session>();
  for (const s of input.otherWsSessions) pool.set(s.id, s as Session);
  for (const s of input.sessions) pool.set(s.id, s as Session);
  const seenSessions = new Set<string>();
  const waitingRows: TriageItem[] = [];
  const considerSession = (s: TriageSessionSummary) => {
    if (pool.get(s.id) !== s || seenSessions.has(s.id) || s.archived || hiddenFromAgents(s as Session)) return;
    if (input.needsYou[s.id] !== true) return;
    seenSessions.add(s.id);
    const thread = isThreadSession(s, pool);
    const scratch = s.workspace_id === SCRATCH_ID;
    waitingRows.push({
      id: `${thread ? 'thread' : 'session'}:${s.id}`,
      kind: thread ? 'thread' : 'session',
      title: agentThreadNames(s.meta, s.title ?? '')?.agent || s.title || (thread ? 'Untitled thread' : 'Untitled session'),
      detail: thread ? `Thread · ${s.provider} · waiting for your input` : `Agent · ${s.provider} · waiting for your input`,
      workspaceId: scratch ? null : s.workspace_id ?? input.currentWorkspaceId,
      workspaceName: scratch ? 'No workspace' : labelForWs(s.workspace_id ?? input.currentWorkspaceId),
      at: s.last_active_at,
      sessionId: s.id,
      provider: s.provider,
      route: thread ? `threads/${encodeURIComponent(s.id)}` : undefined,
    });
  };

  for (const s of input.sessions) considerSession(s);
  for (const s of input.otherWsSessions) considerSession(s);

  for (const r of input.runtimeWaiting) {
    if (seenSessions.has(r.id)) continue;
    seenSessions.add(r.id);
    const since = r.at ? new Date(r.at) : null;
    waitingRows.push({
      id: `thread:${r.id}`,
      kind: 'thread',
      title: plainThreadTitle(r.title ?? '') || 'Waiting thread',
      detail: 'Thread · waiting for your approval or answer',
      workspaceId: input.currentWorkspaceId,
      workspaceName: labelForWs(input.currentWorkspaceId),
      at: since && Number.isFinite(since.getTime()) ? since.toISOString() : undefined,
      sessionId: r.id,
      route: `threads/${encodeURIComponent(r.id)}`,
    });
  }

  for (const r of input.runs ?? []) {
    if (!runWaits(r)) continue;
    waitingRows.push({
      id: `workflow:${r.run_id}`,
      kind: 'workflow',
      title: r.workflow_name,
      detail: r.current_step ? `Workflow · waiting at ${r.current_step}` : 'Workflow · waiting for you',
      workspaceId: input.currentWorkspaceId,
      workspaceName: labelForWs(input.currentWorkspaceId),
      at: r.started_at,
      route: `workflows/${encodeURIComponent(r.workflow_id)}/runs/${encodeURIComponent(r.run_id)}`,
    });
  }

  waitingRows.sort((a, b) => ts(b.at) - ts(a.at));
  return [...approvalRows, ...waitingRows];
}

const APPROVAL_TARGET_KEYS = ['path', 'file', 'table', 'repo', 'url', 'target', 'name', 'title', 'query'] as const;

function approvalAskFromParsed(
  a: Pick<McpApproval, 'kind' | 'tool' | 'title'>,
  parsed: unknown,
): string {
  if (a.kind === 'human_ask' || !a.tool) return a.title;
  const tool = a.tool;
  let target = '';
  if (parsed && typeof parsed === 'object' && !Array.isArray(parsed)) {
    const args = parsed as Record<string, unknown>;
    let v: unknown;
    for (let i = 0; i < APPROVAL_TARGET_KEYS.length; i++) {
      const cand = args[APPROVAL_TARGET_KEYS[i]];
      if (typeof cand === 'string') {
        v = cand;
        break;
      }
    }
    if (v === undefined) {
      for (const x of Object.values(args)) {
        if (typeof x === 'string') {
          v = x;
          break;
        }
      }
    }
    if (typeof v === 'string') target = v.trim().split('\n')[0];
  }
  return target ? `Approve ${tool} on ${target}` : `Approve ${tool}`;
}

/** What an approval asks, lead first, for a one-line row: the tool and its
 *  target from the redacted arguments ("Approve db.write on ledger"), so two
 *  asks from one server read differently; the server name is left to the
 *  tooltip. A human ask (or a call with no tool) keeps its own title. */
export function approvalAsk(a: Pick<McpApproval, 'kind' | 'tool' | 'title' | 'args_redacted_json'>): string {
  if (a.kind === 'human_ask' || !a.tool) return a.title;
  try {
    const parsed: unknown = safeJsonParse<unknown>(a.args_redacted_json || '{}', {});
    return approvalAskFromParsed(a, parsed);
  } catch {
    return `Approve ${a.tool}`;
  }
}

/** Map a keydown inside the Triage Bar to a triage intent (ignoring modified
 *  chords or keys typed into an input/textarea). */
export function triageKeyIntent(e: {
  key: string;
  metaKey?: boolean;
  ctrlKey?: boolean;
  altKey?: boolean;
  isComposing?: boolean;
  keyCode?: number;
}): TriageKeyIntent {
  if (e.isComposing || e.keyCode === 229 || e.metaKey || e.ctrlKey || e.altKey) return null;
  switch (e.key) {
    case 'j':
    case 'J':
    case 'ArrowDown':
      return 'next';
    case 'k':
    case 'K':
    case 'ArrowUp':
      return 'prev';
    case 'a':
    case 'A':
      return 'approve';
    case 'd':
    case 'D':
      return 'deny';
    case 'Enter':
      return 'open';
    case 'r':
    case 'R':
      return 'refresh';
    default:
      return null;
  }
}
