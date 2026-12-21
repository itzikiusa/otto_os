// Bind only a loaded revision belonging to the signed-in user. A shell with
// no conversation still supports the original session-only deep link.
import { api } from './api/client';
import type { RuntimeSession } from './api/types';
import { auth } from './stores/auth.svelte';
import { ws } from './stores/workspace.svelte';
import { validateHandoffBinding, type HandoffBinding } from './phonePair';

export async function phoneTask(next: string, machineId: string): Promise<HandoffBinding | null> {
  const [module, entityId] = next.split('/');
  const owner = auth.me?.id;
  if (!owner || !entityId || (module !== 'threads' && module !== 'agents')) return null;
  const session = ws.getAnySession(entityId);
  let workspaceId: string;
  let revision: string | undefined;
  if (session) {
    if (session.created_by !== owner) return null;
    const { transcript } = await import('./stores/transcript.svelte');
    workspaceId = session.workspace_id;
    revision = transcript.peek(entityId)?.turns.at(-1)?.id;
  } else if (module === 'threads') {
    const thread = await api.get<RuntimeSession>(`/runtime-sessions/${encodeURIComponent(entityId)}`);
    if (thread.id !== entityId || thread.created_by !== owner || !Number.isSafeInteger(thread.last_sequence) || thread.last_sequence < 1) return null;
    workspaceId = thread.workspace_id;
    revision = String(thread.last_sequence);
  } else return null;
  if (auth.me?.id !== owner) throw new Error('Account changed. Open the handoff again.');
  return validateHandoffBinding({
    machineId, workspaceId, entityId, entityKind: module === 'threads' ? 'thread' : 'session', revision,
  });
}
