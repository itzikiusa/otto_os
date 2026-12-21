// The answer to a step's question as the one text the run's answer route
// takes (`POST /workflow-runs/{id}/attention/{request}/answer`); kept apart
// from questionRequest.ts so it loads without the API client.
import type { QuestionAnswer, RuntimeQuestion } from '../../../lib/api/types';

/** The draft as the one text the run's answer route takes (a typed answer,
 *  or the one option picked); null when it needs the structured route
 *  (several questions, or several options picked). */
export function oneAnswer(questions: readonly RuntimeQuestion[], answers: readonly QuestionAnswer[]): string | null {
  if (questions.length !== 1 || answers.length !== 1) return null;
  const a = answers[0];
  const text = a.type === 'text' ? a.text : a.type === 'single' ? a.value : a.values.length === 1 ? a.values[0] : '';
  return text.trim() ? text.trim() : null;
}
