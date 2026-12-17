import { confirmer } from '../lib/confirm.svelte';
import { api } from '../lib/api/client';
import type { Session } from '../lib/api/types';
import { ws } from '../lib/stores/workspace.svelte';
import { toasts } from '../lib/toast.svelte';

export async function confirmUpdate(wsId: string): Promise<void> {
  // One chord (⌘U) used to launch a global install with no way back — ask.
  const ok = await confirmer.ask(
    'Otto opens an "Update CLIs" session that installs the latest Claude Code, Codex and other agent CLIs on this Mac. Running sessions keep their current version until they restart.',
    { title: 'Update all agent CLIs?', confirmLabel: 'Update', danger: false },
  );
  if (!ok || ws.currentId !== wsId) return;
  const session = await api.post<Session>(`/workspaces/${encodeURIComponent(wsId)}/providers/update`, {});
  ws.addSession(session);
  toasts.info('Updating CLIs…', 'Watch the Update CLIs session for progress');
}

export async function confirmRename(session: Pick<Session, 'id' | 'title'>): Promise<void> {
  const next = await confirmer.promptText('Rename session', {
    title: 'Rename session',
    confirmLabel: 'Rename',
    initial: session.title,
    placeholder: 'Session name',
  });
  if (next && next !== session.title) await ws.renameSession(session.id, next);
}
