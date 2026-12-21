// Answering a step's question from the run page ("Needs you"), without
// opening its conversation: the question itself (its prompts and options)
// is read from the step thread's replay — the same read the embedded
// conversation makes. An answer that is one text or one choice goes through
// the run's own route, `POST /workflow-runs/{id}/attention/{request}/answer`
// (recorded on the step, a repeat is harmless); anything richer through the
// thread's request route, `POST /runtime-sessions/{thread}/requests/{request}`
// `{answers}`, the one the conversation's own question card calls.
import { api } from '../../../lib/api/client';
import type { QuestionAnswer, RuntimeQuestion, RuntimeReplay, RuntimeRequest } from '../../../lib/api/types';

const enc = encodeURIComponent;

/** The pending request `requestId` on thread `threadId`; null when it is no
 *  longer pending (answered elsewhere) or not found. */
export async function loadPendingRequest(threadId: string, requestId: string, signal?: AbortSignal): Promise<RuntimeRequest | null> {
  const r = await api.get<RuntimeReplay>(`/runtime-sessions/${enc(threadId)}/events?after_sequence=0&tail_turns=1&compact=1`, signal);
  let found: RuntimeRequest | null = null;
  if (r.kind === 'snapshot') found = r.snapshot.runtime_requests?.find((q) => q.id === requestId) ?? null;
  else for (const ev of r.events) if (ev.type === 'runtime_request.updated' && ev.runtime_request.id === requestId) found = ev.runtime_request;
  return found && found.status === 'pending' ? found : null;
}

/** The request can be answered from here: a live question the person may answer. */
export function answerable(q: RuntimeRequest | null): q is RuntimeRequest & { questions: RuntimeQuestion[] } {
  return !!q && q.kind === 'question' && q.status === 'pending' && q.response_capability.type === 'live' && !!q.questions?.length;
}

/** The draft's answers in the wire shape; a free-text reply to a choice
 *  question is sent as text when the question takes free text. */
export function draftAnswers(questions: readonly RuntimeQuestion[], picked: Readonly<Record<string, string[]>>, text: Readonly<Record<string, string>>): QuestionAnswer[] {
  const out: QuestionAnswer[] = [];
  for (const q of questions) {
    const typed = (text[q.id] ?? '').trim();
    const values = picked[q.id] ?? [];
    if (q.kind === 'text' || (typed && q.allow_free_text && !values.length)) {
      if (typed || q.allow_empty) out.push({ question_id: q.id, type: 'text', text: typed });
    } else if (q.kind === 'multi') {
      if (values.length || q.allow_empty) out.push({ question_id: q.id, type: 'multi', values: [...values] });
    } else if (values[0]) {
      out.push({ question_id: q.id, type: 'single', value: values[0] });
    }
  }
  return out;
}

/** The first required question left unanswered, in words; null when the draft can be sent. */
export function missingAnswer(questions: readonly RuntimeQuestion[], answers: readonly QuestionAnswer[]): string | null {
  const have = new Set(answers.map((a) => a.question_id));
  const miss = questions.find((q) => q.required && !q.allow_empty && !have.has(q.id));
  return miss ? `Answer “${miss.header || miss.prompt}” first.` : null;
}

export function sendAnswers(threadId: string, requestId: string, answers: QuestionAnswer[]): Promise<unknown> {
  return api.post(`/runtime-sessions/${enc(threadId)}/requests/${enc(requestId)}`, { answers });
}
