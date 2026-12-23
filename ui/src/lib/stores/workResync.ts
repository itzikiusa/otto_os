// What the sidebar and the status bar say about threads and personal agents
// ("waiting on you", "N working") is kept by events. Events are lost while the
// socket is down and none come for what started before this window opened, so
// installShell.svelte.ts reads both again at start and after every gap.
import { api } from '../api/client';
import type { ActivePersonalAgentRun, Id, RuntimeSession } from '../api/types';
import { mapLimit } from '../poll';
import { agentRunsWorking } from './agentRunsWorking.svelte';
import { noteRuntimeWaiting, runtimeWaiting } from './runtimeAttention.svelte';
import { runtimeWorking } from './runtimeWorking.svelte';
import { ws } from './workspace.svelte';

function settled(id: Id): void {
  noteRuntimeWaiting(id, false);
  if (ws.needsYou[id]) ws.clearNeedsYou(id);
}

/** Re-read the structured threads: who works, and who waits on a person. */
export async function reloadThreadWork(signal?: AbortSignal): Promise<void> {
  await runtimeWorking.load(signal);
  const left = new Set(runtimeWaiting().map((w) => w.id));
  for (const t of runtimeWorking.threads()) {
    left.delete(t.id);
    if (t.waiting) noteRuntimeWaiting(t.id, true, t.title, t.since);
    else settled(t.id);
  }
  // The list leaves out engine threads and what is gone: ask for each one that
  // is still remembered as waiting.
  await mapLimit([...left], 3, async (id) => {
    try {
      const row = await api.bg.get<RuntimeSession>(`/runtime-sessions/${encodeURIComponent(id)}`, signal);
      if (row.status !== 'awaiting_permission' && row.last_sequence >= runtimeWorking.heard(id)) settled(id);
    } catch (e) {
      const status = (e as { status?: unknown } | null)?.status;
      if (status === 404 || status === 403) settled(id);
    }
  });
}

/** Re-read which personal agents have a run in flight. */
export async function reloadAgentRuns(signal?: AbortSignal): Promise<void> {
  await agentRunsWorking.follow(api.bg.get<ActivePersonalAgentRun[]>('/personal-agents/runs/active', signal));
}
