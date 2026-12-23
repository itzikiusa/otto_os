// Consumes a staged Insights → Scheduled Task draft from sessionStorage (E-22).
import { safeJsonParseObject } from '../../lib/safeJson.ts';
const KEY = 'otto:automation-draft';

export interface StagedTaskDraft {
  title: string;
  prompt: string;
}

function read(): StagedTaskDraft | null {
  const raw = sessionStorage.getItem(KEY);
  if (!raw) return null;
  const parsed = safeJsonParseObject<{ target?: unknown; title?: unknown; prompt?: unknown }>(raw, {});
  if (parsed.target !== 'scheduled_task' || typeof parsed.prompt !== 'string') return null;
  return {
    title: typeof parsed.title === 'string' ? parsed.title : '',
    prompt: parsed.prompt,
  };
}

/** A draft is waiting: the page loads the form, and the form takes it. */
export function hasStagedTaskDraft(): boolean {
  try {
    return read() !== null;
  } catch {
    return false;
  }
}

export function takeStagedTaskDraft(): StagedTaskDraft | null {
  try {
    const draft = read();
    if (draft) sessionStorage.removeItem(KEY);
    return draft;
  } catch {
    return null;
  }
}
