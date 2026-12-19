import { safeJsonParse } from '../../../lib/safeJson.ts';
// Each thread's review notes on its diff (reviewNotes.ts), kept per device in
// localStorage: a note carries its state (draft / attached / sent / resolved),
// which the daemon-saved runtime draft has no field for (its context items
// are what the next message sends). Bounded: the newest 50 threads, 200 notes
// each.
import { newId } from '../../../lib/id';
import { readyForReview, type ReviewNote } from './reviewNotes';

const KEY = 'otto_threads_review_v1';
const MAX_THREADS = 50;
const MAX_NOTES = 200;
const NONE: readonly ReviewNote[] = [];
const valid = (n: ReviewNote) => n && ['draft', 'attached', 'sent', 'resolved'].includes(n.state)
  && [n.id, n.repoId, n.target, n.path, n.quote, n.oldLines, n.newLines, n.comment].every(v => typeof v === 'string')
  && (n.editing === undefined || typeof n.editing === 'string');

function load(): Record<string, ReviewNote[]> {
  try {
    const v: unknown = safeJsonParse<unknown>(localStorage.getItem(KEY), {});
    if (!v || typeof v !== 'object' || Array.isArray(v)) return {};
    return Object.fromEntries(Object.entries(v).filter(([, list]) => Array.isArray(list))
      .map(([id, list]) => [id, list.filter(valid)]));
  } catch {
    return {};
  }
}

class ReviewNotes {
  byThread = $state<Record<string, ReviewNote[]>>(load());
  failed = $state(false);

  for(threadId: string | null | undefined): readonly ReviewNote[] {
    return (threadId && this.byThread[threadId]) || NONE;
  }

  add(threadId: string, note: Omit<ReviewNote, 'id' | 'state'>): void {
    const list = [...this.for(threadId), { ...note, id: newId(), state: 'draft' as const }].slice(-MAX_NOTES);
    this.set(threadId, list);
  }

  update(threadId: string, id: string, patch: Partial<ReviewNote>): void {
    this.patch(threadId, n => n.id === id ? patch : null);
  }

  // One device write for an entire review. An acknowledgement may arrive
  // after the user edited, deleted or added notes in this thread.
  private patch(threadId: string, change: (note: ReviewNote) => Partial<ReviewNote> | null): void {
    let changed = false;
    const next = this.for(threadId).map(n => {
      const fields = change(n);
      if (!fields) return n;
      changed = true;
      return { ...n, ...fields };
    });
    if (changed) this.set(threadId, next);
  }

  submitted(threadId: string, notes: readonly ReviewNote[], chip?: string): void {
    const selected = new Map(notes.map(n => [n.id, n.comment]));
    this.patch(threadId, n => readyForReview(n) && selected.get(n.id) === n.comment
      ? { state: chip ? 'attached' : 'sent', chip } : null);
  }

  /** The composer chip that carried them was removed before sending: back to Draft. */
  unsend(chip: string): void {
    for (const [threadId, list] of Object.entries(this.byThread)) {
      if (list.some((n) => n.chip === chip)) this.set(threadId, list.map((n) => (n.chip === chip && (n.state === 'attached' || n.state === 'sent') ? { ...n, state: 'draft' as const, chip: undefined } : n)));
    }
  }

  /** The accepted message owns these chips. The draft can change while sending. */
  accepted(threadId: string, context: readonly { id: string }[]): void {
    this.patch(threadId, n => n.chip && context.some(c => c.id === n.chip) ? { state: 'sent', chip: undefined } : null);
  }

  /** After reload a draft write may have failed. Keep those notes available for retry.
   *  Older builds marked an attached note sent. Only migrate it with a matching chip. */
  reconcile(threadId: string, context: readonly { id: string }[]): void {
    this.patch(threadId, note => {
      if (!note.chip) return null;
      const present = context.some(c => c.id === note.chip);
      if (note.state === 'attached' && !present) return { state: 'draft', chip: undefined };
      if (note.state === 'sent' && present) return { state: 'attached' };
      return null;
    });
  }

  remove(threadId: string, id: string): void {
    this.set(threadId, this.for(threadId).filter((n) => n.id !== id));
  }

  clear(threadId: string): void {
    this.set(threadId, []);
  }

  restore(threadId: string, list: readonly ReviewNote[]): void {
    this.set(threadId, [...list, ...this.for(threadId)].slice(-MAX_NOTES));
  }

  private set(threadId: string, list: ReviewNote[]): void {
    const next = { ...this.byThread };
    delete next[threadId];
    if (list.length) next[threadId] = list;
    const ids = Object.keys(next);
    for (const old of ids.slice(0, Math.max(0, ids.length - MAX_THREADS))) delete next[old];
    this.byThread = next;
    this.persist();
  }

  persist(): void {
    try {
      localStorage.setItem(KEY, JSON.stringify(this.byThread));
      this.failed = false;
    } catch {
      this.failed = true;
    }
  }
}

export const reviewNotes = new ReviewNotes();
