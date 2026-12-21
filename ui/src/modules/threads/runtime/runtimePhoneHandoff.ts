import type { ApprovalDecision, ApprovalOption, QuestionAnswer, RuntimeQuestion, RuntimeRequest, RuntimeSession } from '../../../lib/api/types.ts';
import type { PhoneAnswerOutcome, PhoneHandoffSnapshot } from '../../../lib/api/types/phone-operations.ts';
import { safeJsonParseObject } from '../../../lib/safeJson.ts';
import { validateHandoffBinding, type HandoffBinding } from '../../../lib/phone/pairState.ts';

// phoneTask.ts issues runtime handoffs for a thread at its last_sequence.
// The link has no request ID, so never apply it to a child, MCP prompt or
// arbitrary choice among several simultaneous requests.
type Thread = Pick<RuntimeSession, 'id' | 'workspace_id' | 'created_by' | 'last_sequence'>;
type Request = Pick<RuntimeRequest, 'id' | 'status' | 'response_capability'>;

export function eligibleThread(
  owner: string | undefined, thread: Thread | null, requests: readonly Request[], currentId?: string,
): Thread | null {
  if (!owner || !thread || thread.created_by !== owner) return null;
  const pending = requests.filter((r) => r.status === 'pending');
  return pending.length === 1 && pending[0].id === currentId && pending[0].response_capability.type === 'live'
    ? thread : null;
}

export function dockHandoff(
  binding: HandoffBinding | null, owner: string | undefined, thread: Thread | null,
  requests: readonly Request[], currentId?: string,
): HandoffBinding | null {
  const live = eligibleThread(owner, thread, requests, currentId);
  return binding?.handoffId && binding.entityKind === 'thread' && live && binding.entityId === live.id
    && binding.workspaceId === live.workspace_id && binding.revision === String(live.last_sequence) ? binding : null;
}

export function desktopHandoff(snapshot: PhoneHandoffSnapshot, thread: Thread): HandoffBinding {
  const binding = validateHandoffBinding({
    machineId: snapshot.binding.machine_id, workspaceId: thread.workspace_id, entityKind: 'thread',
    entityId: thread.id, revision: String(thread.last_sequence), handoffId: snapshot.handoff_id,
  });
  if (!binding?.handoffId || !matchesHandoff(snapshot, binding)) throw new Error('The handoff changed. Refresh the thread.');
  return binding;
}

export function matchesHandoff(snapshot: PhoneHandoffSnapshot, target: HandoffBinding): boolean {
  const b = snapshot.binding;
  return snapshot.handoff_id === target.handoffId && snapshot.route === `threads/${target.entityId}`
    && b.machine_id === target.machineId && b.workspace_id === target.workspaceId
    && b.entity_kind === target.entityKind && b.entity_id === target.entityId && b.revision === target.revision;
}

// A replay acknowledges a prior handoff. It is never a second runtime decision.
export function newlyAccepted(outcome: PhoneAnswerOutcome, target: HandoffBinding, key: string, text: string): boolean {
  const answer = outcome.snapshot.accepted_answer;
  return outcome.idempotent_replay === false && matchesHandoff(outcome.snapshot, target)
    && answer?.idempotency_key === key && answer.revision === target.revision && answer.text === text;
}

// Approval choices must come from the provider. A missing choice is the
// original single-action card, never implicit consent to a broader grant.
export function mobileApprovalDecision(options: readonly ApprovalOption[], requested = 'accept'): ApprovalDecision | null {
  if (requested !== 'accept' && requested !== 'accept_for_session' && requested !== 'accept_always'
    && requested !== 'decline_always' && requested !== 'cancel') return null;
  if (options.length === 0) return requested === 'accept' ? requested : null;
  return options.find(o => o.decision === requested)?.decision ?? null;
}

// Question IDs come from the provider. Missing fields must never read
// Object.prototype, and "__proto__" is an ordinary answer key.
export function draftAnswers(text: string, fields: readonly Pick<RuntimeQuestion, 'id'>[]): Record<string, string> {
  const answers: Record<string, string> = Object.create(null);
  const draft = safeJsonParseObject<{ answers?: unknown } | null>(text, null);
  if (!draft || !Object.hasOwn(draft, 'answers')) return answers;
  const data = draft.answers;
  if (!data || typeof data !== 'object' || Array.isArray(data)) return answers;
  const values = data as Record<string, unknown>;
  for (const { id } of fields) {
    if (Object.hasOwn(values, id) && typeof values[id] === 'string') answers[id] = values[id];
  }
  return answers;
}

export function textAnswers(
  fields: readonly RuntimeQuestion[], note: string, values?: Record<string, string>,
): QuestionAnswer[] | null {
  if (!fields.length) return null;
  const answers: QuestionAnswer[] = [];
  for (const q of fields) {
    if (q.kind !== 'text') return null;
    const raw = values && Object.hasOwn(values, q.id) ? values[q.id] : fields.length === 1 ? note : '';
    const text = typeof raw === 'string' ? raw.trim() : '';
    if (!text && q.required !== false && !q.allow_empty) return null;
    if (text || q.allow_empty) answers.push({ question_id: q.id, type: 'text', text });
  }
  return answers;
}
