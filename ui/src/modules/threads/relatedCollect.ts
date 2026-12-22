// Reads the stores for relatedRows (relatedThreads.ts): the header chip's
// count and the popover's list come from this one call, inside a $derived.
import { ws } from '../../lib/stores/workspace.svelte';
import { runtimeThreads } from './runtime/runtimeThreads.svelte';
import { relatedRows, type RelatedRow, type RelatedSource } from './relatedThreads';
import { anyThread } from './threadRelay';
import { sideChatFor } from './threadSideChat';
import { delegatedParentId } from './threadsHelpers';

function source(id: string | null): RelatedSource | null {
  const s = anyThread(id);
  if (!s) return null;
  const rt = runtimeThreads.get(s.id);
  return { id: s.id, title: s.title, provider: s.provider, status: rt?.status ?? ws.statusMap[s.id] ?? s.status, outcome: rt?.last_turn_status ?? null };
}

export function collectRelated(threadId: string | null): RelatedRow[] {
  if (!threadId) return [];
  return relatedRows(threadId, {
    parent: source(delegatedParentId(ws.getSession(threadId))),
    linked: runtimeThreads.group(threadId).map((r) => ({ id: r.id, title: r.title, provider: r.provider, status: r.status, outcome: r.last_turn_status ?? null })),
    workers: ws.sessions.filter((s) => !s.archived && delegatedParentId(s) === threadId).flatMap((s) => source(s.id) ?? []),
    side: source(sideChatFor(threadId)?.id ?? null),
  });
}
