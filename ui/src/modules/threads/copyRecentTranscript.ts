// Copying history from a menu must not reopen a session, mark it read or
// load a whole transcript. Label both formats when earlier turns are absent.
import { api } from '../../lib/api/client';
import type { RuntimeReplay, Session } from '../../lib/api/types';
import { copyWithToast } from '../../lib/clipboard';
import { auth } from '../../lib/stores/auth.svelte';
import { fetchTranscript } from '../../lib/stores/transcript.svelte';
import { toasts } from '../../lib/toast.svelte';
import { fromSnapshot } from './runtime/projection';
import { TAIL_MAX_LINES, TAIL_TURNS } from './runtime/runtimeView.svelte';

export async function recentRuntimeMessages(id: string) {
  const page = await api.get<RuntimeReplay>(
    `/runtime-sessions/${encodeURIComponent(id)}/events?after_sequence=0&tail_turns=${TAIL_TURNS}&max_lines=${TAIL_MAX_LINES}&compact=true`,
  );
  if (page.kind !== 'snapshot') return null;
  return fromSnapshot(page.snapshot, page.snapshot_sequence);
}

export async function copyRecentTranscript(s: Session): Promise<void> {
  const owner = auth.me?.id;
  const t = await fetchTranscript({ sessionId: s.id }, { limit: 200 });
  if (owner !== auth.me?.id) return;
  const lines: string[] = [];
  for (const turn of t.turns) {
    const text = turn.blocks
      .filter((b): b is Extract<typeof b, { kind: 'text' }> => b.kind === 'text')
      .map((b) => b.md.trim())
      .filter(Boolean)
      .join('\n\n');
    if (text) lines.push(turn.role === 'user' ? '## User' : '## Assistant', '', text, '');
  }
  if (t.unavailable_reason || !lines.length) {
    toasts.info('No transcript available', 'This thread has no readable messages yet.');
    return;
  }
  const scope = t.has_earlier ? '> Excerpt from recent messages. Earlier turns omitted.\n\n' : '';
  await copyWithToast(`# ${t.title ?? s.title}\n\n${scope}${lines.join('\n').trim()}`, t.has_earlier ? 'Copied recent messages' : 'Copied transcript');
}
