// Unfinished text is separate from saved review notes. It must survive a pane
// switch or reload without being included in "Send to agent".
import { daemonOrigin } from '../../../lib/api/client';
import { safeJsonParseArray } from '../../../lib/safeJson';
import { auth } from '../../../lib/stores/auth.svelte';
import type { ReviewNote } from './reviewNotes';
import { reviewNotes } from './reviewNotes.svelte';

export type NoteAnchor = Pick<ReviewNote, 'repoId' | 'target' | 'path' | 'oldLines' | 'newLines' | 'quote'>;
type Unfinished = NoteAnchor & { comment: string };
const fields = ['repoId', 'target', 'path', 'oldLines', 'newLines', 'quote'] as const;
const valid = (note: Unfinished) => !!note && typeof note.comment === 'string' && fields.every(k => typeof note[k] === 'string');
// Include the actual quoted lines. A refresh can put an unrelated change at
// precisely the same line number and hunk index.
export const sameAnchor = (a: NoteAnchor, b: NoteAnchor) => fields.every(k => a[k] === b[k]);
const memory = new Map<string, Unfinished[]>();

export class ReviewDrafts {
  private key: string;
  list = $state.raw<Unfinished[]>([]);
  failed = $state(false);

  constructor(threadId: string | null) {
    this.key = 'otto_review_drafts_v1:' + JSON.stringify([daemonOrigin(), auth.me?.id, threadId]);
    if (!threadId) return;
    const pending = memory.get(this.key);
    if (pending) {
      this.list = pending;
      this.failed = true;
      return;
    }
    try {
      this.list = safeJsonParseArray<Unfinished>(localStorage.getItem(this.key), []).filter(valid);
    } catch {
      this.failed = true;
    }
  }

  text(anchor: NoteAnchor): string {
    return this.list.find(n => sameAnchor(anchor, n))?.comment ?? '';
  }

  remember(anchor: NoteAnchor, comment: string): void {
    const next = this.list.filter(n => !sameAnchor(anchor, n));
    if (comment) next.push({ ...anchor, comment });
    this.list = next;
    this.persist();
  }

  persist(): void {
    // If saving the finished note failed, don't delete its only durable
    // copy. Retry writes the review first, then removes the backup.
    if (reviewNotes.failed) {
      memory.set(this.key, this.list);
      this.failed = true;
      return;
    }
    try {
      if (this.list.length) localStorage.setItem(this.key, JSON.stringify(this.list));
      else localStorage.removeItem(this.key);
      memory.delete(this.key);
      this.failed = false;
    } catch {
      memory.set(this.key, this.list);
      this.failed = true;
    }
  }
}
