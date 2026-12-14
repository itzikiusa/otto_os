// The Jira issue an Overview tab shows (architecture-5-04): the full issue
// (`/issues/.../full`), its development info (linked branches / commits / PRs
// via Jira dev-status) and the `JiraIssueEditor` that writes to it. Lifted out
// of OverviewTab so the tab keeps the story body and its own inline editors,
// and `JiraIssueSection.svelte` renders the Details sidebar from this.
//
// Every loader captures its story and re-checks `host.isCurrent(s)` after the
// await, so a response for a story the tab has left never lands.

import * as issues from '../../lib/api/issues';
import { loadErrorText } from '../../lib/loadError';
import { JiraIssueEditor, type EditedIssue } from './jira/issueEditorState.svelte';
import type { DevStatus, IssueFull } from './types';

// The issues API wraps a provider refusal as 403 and provider rate limits
// and missing issues as 502. Match the transport's prefix only. The rest
// of the message can contain arbitrary response text from another service.
function jiraReadError(err: unknown): string {
  if (!err || typeof err !== 'object' || !('status' in err)) return loadErrorText(err);
  const text = 'message' in err && typeof err.message === 'string' ? err.message : '';
  if (err.status === 401) return 'Your Otto session expired. Sign in again, then retry.';
  if (err.status === 403) {
    return /^(?:forbidden: )?jira issue full \S+ was refused \(401\b/i.test(text)
      ? 'Jira rejected the account. Reconnect the issue account and retry.'
      : 'Access denied. Check permissions for this issue and account.';
  }
  if (err.status === 404 || err.status === 410 ||
    (err.status === 502 && /^(?:upstream: )?jira issue full \S+ failed \((?:404|410)\b/i.test(text))) {
    return 'This issue or account is no longer available. Check its address and access.';
  }
  if (err.status === 429 || (err.status === 502 && /^(?:upstream: )?jira rate limited\b/i.test(text))) {
    const wait = /^.*?rate limited — retry in (\d{1,9})s$/i.exec(text)?.[1];
    return 'Jira is limiting requests. ' + (wait ? 'Retry in ' + wait + ' seconds.' : 'Wait before retrying.');
  }
  if (err.status === 0 || err.status === 504) return 'The request timed out. Check the connection and retry.';
  return 'Jira is unavailable. Check the connection and retry.';
}

export interface JiraIssueHost {
  /** The story the tab shows (null while none is loaded). */
  story(): EditedIssue | null;
  isCurrent(s: EditedIssue): boolean;
  /** After a status move (the story list shows the status too). */
  afterTransition(): Promise<void>;
}

export class JiraIssue {
  full = $state<IssueFull | null>(null);
  loading = $state(false);
  error = $state<string | null>(null);
  checkedAt = $state<number | null>(null);
  private read = 0;
  private devRead = 0;

  // Development info: lazily fetched once the section is expanded.
  dev = $state<DevStatus | null>(null);
  devLoading = $state(false);
  devLoaded = $state(false); // guards the lazy-load (distinct from "has data")
  devError = $state<string | null>(null);

  /** Status, assignee and the editmeta field editor (jira/issueEditorState).
   *  Every write is a confirmed live Jira write against THIS tab's story. */
  readonly editor: JiraIssueEditor;
  private readonly host: JiraIssueHost;

  constructor(host: JiraIssueHost) {
    this.host = host;
    this.editor = new JiraIssueEditor({
      issue: () => host.story(),
      full: () => this.full,
      setFull: (full) => { this.full = full; },
      isCurrent: (s) => host.isCurrent(s),
      reload: () => this.load(),
      afterTransition: () => host.afterTransition(),
    });
  }

  /** Drop loaded or in-flight dev-status data so the next expand or retry fetches fresh. */
  clearDev(): void {
    ++this.devRead;
    this.dev = null;
    this.devLoading = false;
    this.devLoaded = false;
    this.devError = null;
  }

  /** The tab switched stories. Loading flags too: a stale `loading` blocked
   *  B's own /full load and let A's response win (S18-02). */
  reset(): void {
    ++this.read;
    this.checkedAt = null;
    this.full = null;
    this.error = null;
    this.loading = false;
    this.editor.reset();
    this.clearDev();
  }

  async load(): Promise<void> {
    const s = this.host.story();
    if (!s) return;
    const request = ++this.read;
    const current = () => request === this.read && this.host.isCurrent(s);
    this.loading = true;
    this.error = null;
    try {
      // Back can return to the same key while the last visit's GET is still
      // in flight. Joining it would give stale fields a new checkedAt time.
      const full = await issues.issueFull(s.account_id, s.source_key, undefined, { noDedupe: true });
      if (!current()) return;
      this.full = full;
      this.checkedAt = Date.now();
    } catch (e) {
      if (!current()) return;
      // Never leave editable issue fields or old activity visible after
      // access changes. The saved story and its local tasks stay available.
      this.error = jiraReadError(e);
      this.full = null;
      this.clearDev();
    } finally {
      if (current()) this.loading = false;
    }
  }

  // Best-effort dev-status fetch. Early-returns once loaded (or while the
  // parent issue is unavailable) so expand, retry and refresh stay aligned.
  async loadDev(): Promise<void> {
    const s = this.host.story();
    if (this.devLoaded || this.devLoading || !s || !this.full || !this.host.isCurrent(s)) return;
    const request = ++this.devRead;
    const current = () => request === this.devRead && this.host.isCurrent(s);
    this.devLoading = true;
    this.devError = null;
    try {
      const dev = await issues.devStatus(s.account_id, s.source_key, this.full?.id, { noDedupe: true });
      if (!current()) return;
      this.dev = dev;
    } catch (e) {
      if (current()) this.devError = jiraReadError(e);
    } finally {
      // Mark loaded even on error: the on-open $effect gates on `devLoaded`, so
      // leaving it false after a failed fetch would re-trigger this every time
      // the request settles → an infinite retry loop. (Same guard rationale as
      // ensureEditmeta's `editmetaError` gate.) `reloadDev` resets it to force a
      // fresh fetch.
      if (current()) {
        this.devLoaded = true;
        this.devLoading = false;
      }
    }
  }

  /** Force the dev-status section to repopulate with fresh data (Refresh). */
  async reloadDev(): Promise<void> {
    this.clearDev();
    await this.loadDev();
  }

  /** Re-fetch the full issue on Refresh, then reload Development only when the
   *  issue loaded and the section is open (otherwise drop stale dev info). */
  async refresh(devOpen: boolean | (() => boolean)): Promise<void> {
    const s = this.host.story();
    if (!s) return;
    await this.load();
    if (!this.host.isCurrent(s) || !this.full) return;
    if (typeof devOpen === 'function' ? devOpen() : devOpen) await this.reloadDev();
    else this.clearDev();
  }
}
