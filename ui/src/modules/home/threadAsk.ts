// What a waiting thread asks for, read from its newest turn
// (threadSays.svelte.ts). The words are the ones Agents and Threads use
// (lib/sessionRow.ts). Pure (unit/homeText.test.ts).
import type { RuntimeRequest, TurnItem } from '../../lib/api/types';
import { sessionWants } from '../../lib/sessionRow.ts';

type Request = Pick<RuntimeRequest, 'id' | 'kind' | 'status' | 'created_at' | 'questions' | 'question_title'>;

/** The request it has waited on longest. */
export function oldestPending(requests: readonly Request[]): Request | undefined {
  return requests.filter((x) => x.status === 'pending').sort((a, b) => Date.parse(a.created_at) - Date.parse(b.created_at))[0];
}

/** The oldest pending request in words; '' when nothing is pending. */
export function askText(requests: readonly Request[], items: readonly TurnItem[]): string {
  const r = oldestPending(requests);
  if (!r) return '';
  // By its request alone: the item has a status of its own ("waiting").
  const ask = items.find((i) => i.type === 'approval_request' && i.request_id === r.id);
  return sessionWants(null, {
    kind: r.kind,
    prompt: ask?.type === 'approval_request' ? ask.prompt : null,
    question: r.questions?.[0]?.prompt ?? r.question_title,
  }) ?? '';
}
