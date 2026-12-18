import type { QuestionAnswer, RuntimeQuestion, RuntimeRequest } from '../../../lib/api/types';

export function pendingQuestions(requests: RuntimeRequest[]): RuntimeRequest[] {
  return requests.filter((r) => r.kind === 'question' && r.status === 'pending' && r.response_capability.type === 'live');
}

/** An "Other" box beside the options: a choice question that also takes free
 *  text (the runtime folds an optional choice + its "other" field into one
 *  question with `allow_free_text`). Its answer is a `text` answer. */
export function offersOther(q: RuntimeQuestion): boolean {
  return q.allow_free_text && q.kind !== 'text';
}

export function otherAnswer(questionId: string, text: string): QuestionAnswer {
  return { question_id: questionId, type: 'text', text };
}

export function questionAnswerError(questions: RuntimeQuestion[], answers: QuestionAnswer[]): string | null {
  const byId = new Map<string, RuntimeQuestion>();
  for (let i = 0; i < questions.length; i++) byId.set(questions[i].id, questions[i]);
  const seen = new Set<string>();
  for (const answer of answers) {
    if (seen.has(answer.question_id)) return 'Duplicate question answer.';
    seen.add(answer.question_id);
    const q = byId.get(answer.question_id);
    if (!q) return 'Unknown question. Refresh the thread and try again.';
    if (answer.type === 'text') {
      if (!q.allow_free_text && q.kind !== 'text') return 'Choose an offered answer.';
      if (q.required && !q.allow_empty && !answer.text.trim()) return 'Answer every required question.';
      continue;
    }
    if (q.kind !== answer.type) return q.kind === 'single' ? 'Select one answer.' : 'Choose answers for this question.';
    const values = answer.type === 'single' ? [answer.value] : answer.values;
    if (q.required && !q.allow_empty && values.length === 0) return 'Answer every required question.';
    if (new Set(values).size !== values.length) return 'Duplicate selection.';
    const allowed = new Set(q.options.map((o) => o.value));
    if (values.some((v) => !allowed.has(v))) return 'Choose an offered answer.';
  }
  return questions.some((q) => q.required && !seen.has(q.id)) ? 'Answer every required question.' : null;
}

export function questionOutcome(request: RuntimeRequest): string {
  switch (request.status) {
    case 'resolved': return 'Answered';
    case 'expired': return 'Expired after restart — ask the agent again';
    case 'cancelled': return request.cancel_reason === 'agent' ? 'Withdrawn by the agent' : 'Canceled';
    default: return 'Needs your answer';
  }
}

/** The page a url-mode elicitation may open: only a question Otto's driver
 *  marked (`open_url`), only when the person chose its `open` option, and
 *  exactly that URL. A question id alone (agents choose ids) never opens one. */
export function urlToOpen(questions: readonly RuntimeQuestion[], answers: readonly QuestionAnswer[]): string | null {
  const byId = new Map<string, QuestionAnswer>();
  for (let i = 0; i < answers.length; i++) byId.set(answers[i].question_id, answers[i]);
  for (const q of questions) {
    if (!q.open_url) continue;
    const a = byId.get(q.id);
    if (a?.type === 'single' && a.value === 'open') return q.open_url;
  }
  return null;
}
