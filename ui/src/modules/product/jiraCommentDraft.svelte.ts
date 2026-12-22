import type { ProductStory } from './types';
import { receiptScope } from '../../lib/receipts/send';
import { usePageActive } from '../../lib/pageActive.svelte';
import { ssGet, ssRemove, ssSet } from '../../lib/storage';

// Keep editable text in this tab only, separate from the receipt journal.
// A background refresh can replace the story object without changing its key.
export function commentKey(story: ProductStory | null) {
  const scope = receiptScope();
  if (!scope || story?.source_kind !== 'jira' || !story.account_id || !story.source_key) return '';
  return 'otto_jira_comment:' + JSON.stringify([scope, story.workspace_id, story.id, story.account_id, story.source_key]);
}

export class JiraCommentDraft {
  // The posting view can unmount while Jira is replying. Only keep the
  // draft shared while the write is pending, and only within this document.
  private static readonly pending = new Map<string, JiraCommentDraft>();
  private readonly key: string;
  private value = $state('');
  private revision = 0;
  sending = $state(false);

  static open(key: string) {
    return this.pending.get(key) ?? new JiraCommentDraft(key);
  }

  private constructor(key: string) {
    this.key = key;
    if (key) this.value = ssGet(key) ?? '';
  }

  get text() { return this.value; }
  set text(value: string) {
    ++this.revision;
    this.value = value;
    if (!this.key) return;
    if (value) ssSet(this.key, value);
    else ssRemove(this.key);
  }

  async submit(send: () => Promise<unknown>) {
    const revision = this.revision;
    if (this.key) JiraCommentDraft.pending.set(this.key, this);
    this.sending = true;
    try {
      await send();
      if (revision === this.revision) this.text = '';
    } finally {
      this.sending = false;
      if (this.key) JiraCommentDraft.pending.delete(this.key);
    }
  }
}

/** The comment box is locked while this visit's own post is on its way. Leaving
 *  the page frees it for the next comment (the draft still blocks a second
 *  send); a kept page is hidden, not removed, so leaving has to be noticed. */
export function usePosting() {
  const isPageActive = usePageActive();
  let on = $state(false);
  $effect(() => { if (!isPageActive()) on = false; });
  return {
    get on() { return on; },
    set on(value: boolean) { on = value; },
  };
}
