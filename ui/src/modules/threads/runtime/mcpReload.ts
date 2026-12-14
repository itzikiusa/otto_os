import { SCRATCH_WORKSPACE_ID } from '../../../lib/stores/sessionScope.ts';
import type {
  McpServerStatus, ProviderSession, ProviderTurn, RuntimeRequest, RuntimeSession, WorkspaceRole,
} from '../../../lib/api/types.ts';

type Thread = Pick<RuntimeSession, 'id' | 'workspace_id' | 'provider' | 'native_thread_id' | 'status' | 'created_by' | 'background_tasks'>;
interface LiveView {
  session: Pick<ProviderSession, 'provider' | 'status' | 'background_tasks'> | null;
  thread: { native_thread_id: string | null } | null;
  requests: Pick<RuntimeRequest, 'status'>[];
  turns: Pick<ProviderTurn, 'status'>[];
  queued: { id: string }[];
  mcpServers: McpServerStatus[];
}

/** A reload concerns one running process. A reopened or switched thread must
 *  never inherit a confirmation or a response from a different native thread. */
export function mcpReloadTarget(
  row: Thread | null | undefined, view: LiveView | undefined,
  owner: string | undefined, canEdit: boolean, role: WorkspaceRole | undefined,
): string | null {
  if (!row || !owner || owner !== row.created_by || !canEdit) return null;
  if (row.workspace_id !== SCRATCH_WORKSPACE_ID && role !== 'editor' && role !== 'admin') return null;
  if (row.provider !== 'codex' || row.status !== 'idle' || view?.session?.status !== 'ready') return null;
  if (view.session.provider && view.session.provider !== row.provider) return null;
  const native = view.thread?.native_thread_id || row.native_thread_id;
  if (!native || (row.native_thread_id && row.native_thread_id !== native)) return null;
  if (row.background_tasks?.length || view.session.background_tasks?.length || view.queued.length ||
      view.turns.some(t => t.status === 'running' || t.status === 'pending') ||
      view.requests.some(r => r.status === 'pending')) return null;
  if (!view.mcpServers.some(s => s.name === 'otto' && s.source === 'otto' &&
      s.state !== 'disabled' && s.state !== 'unsupported')) return null;
  return JSON.stringify([owner, row.workspace_id, row.id, native]);
}

export function mcpReloadMessage(count: number): string {
  if (!Number.isSafeInteger(count) || count < 0) throw new Error('Codex didn’t confirm the tool count.');
  if (count === 0) return 'Otto reconnected. No tools are available.';
  return `Otto reconnected. ${count} ${count === 1 ? 'tool is' : 'tools are'} available.`;
}

/** A verified reply can beat the live server event. Only replace Otto's
 *  pre-request status locally. Newer reports, including failures, always win. */
export function mcpReloadReport(servers: McpServerStatus[], before?: McpServerStatus[]) {
  if (!before) return { servers, changed: false };
  const own = servers.find(s => s.source === 'otto' && s.name === 'otto');
  if (!own || servers !== before) return { servers, changed: own?.state !== 'connected' };
  const verified: McpServerStatus = { name: 'otto', source: 'otto', state: 'connected' };
  return { servers: servers.map(s => s === own ? verified : s), changed: false };
}
