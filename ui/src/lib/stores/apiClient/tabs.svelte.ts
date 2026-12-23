import { safeJsonParseObject } from '../../safeJson.ts';
// The API client's open request tabs: the drafts, the active index, their
// per-workspace persistence and each tab's response slot. Split out of
// apiClient.svelte.ts (arch-6-03); the store keeps `tabs`, `draft`,
// `lastResponse`, … as forwarding members, so the UI still reads `apiClient.*`.
//
// Open-tab persistence: open request tabs survive app relaunches. The full
// drafts + active index are written per-workspace to localStorage (same
// pattern as the Git page's open repo tabs) and restored by loadAll(). Two
// windows on the same workspace are last-write-wins per debounce window —
// acceptable for a device-local editor.
//
// Per-tab response slots: every request tab keeps its own response / error /
// test results / script logs / in-flight send, so switching tabs never blanks
// a response, a send in one tab never cancels another tab's, and a response
// that lands while its tab is in the background is kept (not discarded). In
// memory only — bodies are large — and capped at MAX_TAB_RESPONSES idle slots
// (LRU).

import type { ApiAuth, ApiRequest, ApiResponse, Id } from '../../api/types';
import type { TestResult } from '../../api/scripts';
import { stillLost, stripSecretsForStorage } from '../../api/apiSecretShapes';
import { withoutHeaderSecrets } from '../../api/messageShape';
import { confirmer } from '../../confirm.svelte';
import type { ApiClientStore } from '../apiClient.svelte';
import {
  blankDraft, emptySlot, MAX_TAB_RESPONSE_BYTES, MAX_TAB_RESPONSES, sanitizeDraft, tabResponseBytes, tabsKey, TABS_FALLBACK_BODY_MAX, TABS_WRITE_DELAY_MS,
  type ApiDraft, type PersistedTabs, type TabResponse,
} from './model';
import { baseWithout, bodyUntouched, editedSince, followRow, RESTORE_SAVED_BODY_REASON, rowDraft, savedBase } from './revisions';
import { requestLabels } from './tabLabels';
import { newId } from '../../id';

const MAX_SESSION_BODY_BYTES = 10 * 1024 * 1024;

/** The store members this part reads and calls (its whole contract with the façade). */
export type TabsHost = Pick<ApiClientStore, 'fullRequests' | 'wsId' | 'upsertRequest' | 'isDirty'>;

export class ApiTabs {
  /** Open request tabs; the active one is edited via `draft`. */
  tabs: ApiDraft[] = $state([blankDraft()]);
  activeTab = $state(0);
  /** tabId → that tab's response state. Raw: slots are replaced wholesale. */
  responses: Map<string, TabResponse> = $state.raw(new Map());
  /** Workspace whose tabs are in memory; null until the first restore. Gates
   *  persistence so a not-yet-restored blank tab can't clobber a saved set. */
  wid: Id | null = null;
  private writeTimer: ReturnType<typeof setTimeout> | null = null;
  /** Per-tab JSON serialization cache keyed by tab object reference so
   *  untouched tabs are not re-stripped / re-serialized on every keystroke. */
  private tabJsonCache = new WeakMap<ApiDraft, { saved: ApiRequest | undefined; json: string }>();
  /** In-session cache of oversized (>200 KB) tab bodies keyed by `wid:tabId` so
   *  workspace switches inside the same session never lose large bodies (UX #75). */
  private sessionBodies = new Map<string, string>();
  private sessionBodyBytes = 0;

  private rememberSessionBody(wid: Id, tabId: string | undefined, body: string): void {
    if (!tabId) return;
    const key = `${wid}:${tabId}`;
    const prev = this.sessionBodies.get(key);
    if (prev !== undefined) {
      this.sessionBodyBytes -= prev.length * 2;
      this.sessionBodies.delete(key);
    }
    const bytes = body.length * 2;
    if (bytes > MAX_SESSION_BODY_BYTES) return;
    this.sessionBodies.set(key, body);
    this.sessionBodyBytes += bytes;
    while (this.sessionBodyBytes > MAX_SESSION_BODY_BYTES && this.sessionBodies.size > 1) {
      const oldest = this.sessionBodies.entries().next().value;
      if (!oldest) break;
      this.sessionBodyBytes -= oldest[1].length * 2;
      this.sessionBodies.delete(oldest[0]);
    }
  }

  private forgetSessionBody(tabId: string | undefined): void {
    if (!tabId || !this.wid) return;
    const key = `${this.wid}:${tabId}`;
    const prev = this.sessionBodies.get(key);
    if (prev !== undefined) {
      this.sessionBodyBytes -= prev.length * 2;
      this.sessionBodies.delete(key);
    }
  }

  /** A tab as it is written to localStorage: without plaintext credentials and
   *  oversized bodies. A credential of the saved request is written only when it
   *  is the tab's own: `saved` may be a newer version than the tab came from. */
  private forStorage(tab: ApiDraft, saved: ApiRequest | undefined): ApiDraft {
    const { lost, ...stripped } = stripSecretsForStorage(tab, saved, !!tab.base && saved?.updated_at === tab.base.version);
    if (tab.message) stripped.message = withoutHeaderSecrets(tab.message, saved?.extras?.message);
    const missing = [...stillLost(tab, tab.lostCredentials ?? []), ...(tab.requestId ? lost : [])];
    if (tab.base && lost.length && !editedSince(tab, tab.base)) stripped.base = baseWithout(stripped, tab.base);
    stripped.lostCredentials = missing.length ? missing : undefined;
    return this.boundTabForStorage(stripped, saved);
  }

  /** Cap oversized bodies before writing to localStorage without ever silently
   *  turning them into runnable/savable empty bodies on restore (UX #75). */
  private boundTabForStorage(stripped: ApiDraft, saved: ApiRequest | undefined): ApiDraft {
    if (stripped.body.length <= TABS_FALLBACK_BODY_MAX) {
      this.forgetSessionBody(stripped.tabId);
      return stripped;
    }
    if (this.wid) this.rememberSessionBody(this.wid, stripped.tabId, stripped.body);
    const matchesSaved = Boolean(stripped.requestId &&
      (stripped.base ? bodyUntouched(stripped, stripped.base) : saved && stripped.body === saved.body));
    return {
      ...stripped,
      body: '',
      historyReplay: matchesSaved
        ? { reason: RESTORE_SAVED_BODY_REASON, body: '', requestId: stripped.requestId! }
        : {
            reason: stripped.requestId
              ? 'The request body exceeded the 200 KB tab-storage limit and was not persisted. Reload the saved request or replace the body before sending or saving.'
              : 'The request body exceeded the 200 KB tab-storage limit and was not persisted. Replace the body before sending or saving.',
            body: '',
            ...(stripped.requestId ? { requestId: stripped.requestId } : {}),
          },
    };
  }

  constructor(private readonly host: TabsHost) {
    // Flush a pending debounced write when the window/app goes away, so the
    // last keystrokes before quit are not lost.
    if (typeof window !== 'undefined') {
      window.addEventListener('pagehide', () => this.flush());
    }
  }

  /** The request currently in the builder (proxies the active tab). */
  get draft(): ApiDraft {
    return this.tabs[this.activeTab] ?? this.tabs[0];
  }
  set draft(d: ApiDraft) {
    this.tabs[this.activeTab] = {...d, tabId: d.tabId ?? this.tabs[this.activeTab]?.tabId ?? newId()};
    this.persist();
  }
  /** A short label for a tab. */
  tabLabel(d: ApiDraft): string {
    const others = this.tabs.filter(tab => tab.tabId !== d.tabId);
    return requestLabels([d, ...others])[0].title;
  }
  openTab(d: ApiDraft = blankDraft()): void {
    this.tabs = [...this.tabs, {...d, tabId: newId()}];
    this.activeTab = this.tabs.length - 1;
    this.persist();
  }
  /** Switching keeps every tab's response slot — the target tab shows its own
   *  last response (or its in-flight send), never a blank pane. */
  switchTab(i: number): void {
    if (i >= 0 && i < this.tabs.length) {
      this.activeTab = i;
      this.persist();
    }
  }
  clearCollectionHints(removed: ReadonlySet<Id>): void {
    if (!this.tabs.some(t => t.collectionHint && removed.has(t.collectionHint))) return;
    this.tabs = this.tabs.map(t => t.collectionHint && removed.has(t.collectionHint) ? { ...t, collectionHint: null } : t);
    this.persist();
  }

  closeTab(i: number): void {
    if (!this.tabs[i]) return;
    const id = this.tabs[i]?.tabId;
    this.dropSlot(id);
    this.forgetSessionBody(id);
    if (this.tabs.length === 1) {
      this.tabs = [blankDraft()];
      this.activeTab = 0;
    } else {
      this.tabs = this.tabs.filter((_, idx) => idx !== i);
      if (this.activeTab >= this.tabs.length) this.activeTab = this.tabs.length - 1;
      else if (i < this.activeTab) this.activeTab -= 1;
    }
    this.persist();
  }

  /** Single batched dirty-tab confirmation for multi-tab close operations. */
  private async confirmCloseBatch(targets: readonly ApiDraft[]): Promise<boolean> {
    const dirty = targets.filter((t) => this.host.isDirty(t, 'discard'));
    const uncertain = dirty.some(t => t.requestId && !t.base && !this.host.fullRequests.has(t.requestId));
    if (dirty.length === 0) return true;
    if (dirty.length === 1) {
      const t = dirty[0];
      return confirmer.ask(
        `“${this.tabLabel(t)}” ${uncertain ? 'may have' : 'has'} unsaved changes. Close the tab and discard them?${t.requestId ? ' The saved request is kept.' : ' This unsaved draft will be removed.'}`,
        { title: 'Discard changes?', confirmLabel: 'Discard changes', danger: true },
      );
    }
    const preview = dirty.slice(0, 5).map((t) => `• ${this.tabLabel(t)}`);
    if (dirty.length > 5) preview.push(`• …and ${dirty.length - 5} more`);
    return confirmer.ask(
      `${dirty.length} tabs ${uncertain ? 'may have' : 'have'} unsaved changes. Close them and discard their changes?\n\n${preview.join('\n')}`,
      { title: `Discard changes in ${dirty.length} tabs?`, confirmLabel: 'Discard changes', danger: true },
    );
  }

  /** Remove all tabs whose `tabId` is in `dropIds`, keeping `preferredId` active when present. */
  private removeTabsById(dropIds: ReadonlySet<string | undefined>, preferredId?: string): void {
    for (const id of dropIds) {
      this.dropSlot(id);
      this.forgetSessionBody(id);
    }
    const remaining = this.tabs.filter((t) => !dropIds.has(t.tabId));
    if (remaining.length === 0) {
      this.tabs = [blankDraft()];
      this.activeTab = 0;
    } else {
      this.tabs = remaining;
      if (preferredId) {
        const idx = remaining.findIndex((t) => t.tabId === preferredId);
        this.activeTab = idx >= 0 ? idx : Math.min(this.activeTab, remaining.length - 1);
      } else {
        this.activeTab = Math.min(this.activeTab, remaining.length - 1);
      }
    }
    this.persist();
  }

  /** Bumped when a saved version replaced the URL of the tab in front, so the
   *  builder drops its half-typed copy of the old one. */
  loads = $state(0);

  /** The saved request now reads `row`: bring the tabs showing it along
   *  (`followRow`), except those `hold` keeps back. */
  follow(row: ApiRequest, hold: (tab: ApiDraft) => boolean): void {
    if (!this.tabs.some((t) => t.requestId === row.id)) return;
    const next = savedBase(row);
    const tabs = this.tabs.map((t) => (t.requestId !== row.id || hold(t) ? t : followRow(t, row, next)));
    if (tabs.every((t, i) => t === this.tabs[i])) return;
    this.replaceTabs(tabs);
  }

  private replaceTabs(tabs: ApiDraft[]): void {
    const url = (d: ApiDraft) => JSON.stringify([d.url, d.query]);
    const before = url(this.draft);
    this.tabs = tabs;
    if (url(this.draft) !== before) this.loads++;
    this.persist();
  }

  /** Replace a tab's content, edits included, by a saved version. */
  showRow(tabId: string | undefined, row: ApiRequest, name = row.name): void {
    this.replaceTabs(this.tabs.map((t) => (t.tabId === tabId ? { ...rowDraft(row), tabId, name } : t)));
  }

  /** A save, import or another editor can change a target during confirmation. */
  private stillCurrent(targets: readonly ApiDraft[]): boolean {
    const current = new Set(this.tabs);
    return targets.every(t => current.has(t));
  }

  /** Close every tab except the one at index `i`, confirming all dirty tabs once. */
  async closeOtherTabs(i: number): Promise<boolean> {
    if (i < 0 || i >= this.tabs.length) return false;
    const keepId = this.tabs[i].tabId;
    const targets = this.tabs.filter((_, idx) => idx !== i);
    if (targets.length === 0) return false;
    const dropIds = new Set(targets.map((t) => t.tabId));
    if (!(await this.confirmCloseBatch(targets)) || !this.stillCurrent(targets)) return false;
    this.removeTabsById(dropIds, keepId);
    return true;
  }

  /** Close every tab to the right of index `i`, confirming all dirty tabs once. */
  async closeTabsToRight(i: number): Promise<boolean> {
    if (i < 0 || i >= this.tabs.length - 1) return false;
    const activeId = this.tabs[this.activeTab]?.tabId;
    const targets = this.tabs.slice(i + 1);
    if (targets.length === 0) return false;
    const dropIds = new Set(targets.map((t) => t.tabId));
    if (!(await this.confirmCloseBatch(targets)) || !this.stillCurrent(targets)) return false;
    this.removeTabsById(dropIds, activeId);
    return true;
  }

  /** Close every open tab (resetting to one clean blank tab), confirming all dirty tabs once. */
  async closeAllTabs(): Promise<boolean> {
    if (this.tabs.length === 0) return false;
    const targets = [...this.tabs];
    const dropIds = new Set(targets.map((t) => t.tabId));
    if (!(await this.confirmCloseBatch(targets)) || !this.stillCurrent(targets)) return false;
    this.removeTabsById(dropIds);
    return true;
  }

  // ── Persistence ───────────────────────────────────────────────────────────

  /** Queue a debounced write of the open tabs to this workspace's slot. */
  persist(): void {
    if (this.wid === null) return;
    if (this.writeTimer !== null) clearTimeout(this.writeTimer);
    this.writeTimer = setTimeout(() => this.flush(), TABS_WRITE_DELAY_MS);
  }

  /** Write immediately (debounce elapsed, workspace swap, or page hide). */
  flush(): void {
    if (this.writeTimer !== null) {
      clearTimeout(this.writeTimer);
      this.writeTimer = null;
    }
    if (this.wid === null || typeof localStorage === 'undefined') return;
    const key = tabsKey(this.wid);
    // Never at rest outside the Keychain: plaintext credentials typed into a
    // tab (or imported from curl / fetched via OAuth) are stripped from the
    // persisted copy (see forStorage).
    // Cache serialized JSON per tab ref and cap oversized bodies upfront
    // before hitting QuotaExceededError.
    const rawTabs = this.tabs;
    const tabJsons: string[] = new Array(rawTabs.length);
    for (let i = 0; i < rawTabs.length; i++) {
      const tab = rawTabs[i];
      const saved = tab.requestId ? this.host.fullRequests.get(tab.requestId) : undefined;
      const cached = this.tabJsonCache.get(tab);
      if (cached && cached.saved === saved) {
        tabJsons[i] = cached.json;
        continue;
      }
      const snap = $state.snapshot(tab) as ApiDraft;
      const json = JSON.stringify(this.forStorage(snap, saved));
      this.tabJsonCache.set(tab, { saved, json });
      tabJsons[i] = json;
    }
    const payload = `{"tabs":[${tabJsons.join(',')}],"active":${this.activeTab}}`;
    try {
      localStorage.setItem(key, payload);
    } catch {
      // Quota: retry once without the heavyweight fields (proto uploads, huge
      // bodies) — a slim tab set beats losing the whole set.
      try {
        const slim = ($state.snapshot(this.tabs) as ApiDraft[]).map((t) => {
          const saved = t.requestId ? this.host.fullRequests.get(t.requestId) : undefined;
          return { ...this.forStorage(t, saved), proto: '' };
        });
        localStorage.setItem(key, JSON.stringify({ tabs: slim, active: this.activeTab }));
      } catch {
        /* storage unavailable — non-fatal */
      }
    }
  }

  /** Swap in `wid`'s persisted tabs: flush the previous workspace's pending
   *  write first so nothing is lost, and abort every slot's send. The store's
   *  `restoreTabs` resets the workspace's other state around this. */
  swapTo(wid: Id): void {
    this.flush();
    this.resetResponses();
    const previousHome = this.wid;
    this.wid = wid;
    let next: ApiDraft[] = [];
    let active = 0;
    try {
      const raw = localStorage.getItem(tabsKey(wid));
      if (raw) {
        const p = safeJsonParseObject<Partial<PersistedTabs>>(raw, {});
        const seen = new Set<string>();
        next = (Array.isArray(p.tabs) ? p.tabs : [])
          .map(sanitizeDraft)
          .filter((d): d is ApiDraft => d !== null)
          .map((d) => {
            if (!d.tabId || seen.has(d.tabId)) d.tabId = newId();
            seen.add(d.tabId);
            if (d.body === '' && d.historyReplay?.body === '' && d.tabId) {
              // A home migration copies the persisted tab id but leaves
              // oversized bodies in the previous home's session cache.
              const cached = this.sessionBodies.get(`${wid}:${d.tabId}`) ??
                (previousHome ? this.sessionBodies.get(`${previousHome}:${d.tabId}`) : undefined);
              if (cached !== undefined) return { ...d, body: cached, historyReplay: undefined };
            }
            return d;
          });
        if (typeof p.active === 'number' && Number.isFinite(p.active)) active = Math.trunc(p.active);
      }
    } catch {
      /* corrupt/unavailable → start fresh */
    }
    if (next.length === 0) next = [blankDraft()];
    this.tabs = next;
    this.activeTab = Math.min(Math.max(0, active), next.length - 1);
  }

  /** OAuth may finish after navigation. Update the owning workspace's tabs,
   * keeping auth edits made after the flow started. Saved values are markers. */
  applySavedAuth(wid: Id, request: ApiRequest, previousAuth: ApiAuth): void {
    const before = JSON.stringify(previousAuth);
    // The new auth is this window's own, so it is part of what the tab came
    // from; `follow` then sees any other change the row carries.
    const update = (tab: ApiDraft): ApiDraft => tab.requestId === request.id && JSON.stringify(tab.auth) === before
      ? {...tab,auth:{...request.auth},base:tab.base && {...tab.base,auth:savedBase(request).auth}} : tab;
    if (this.wid === wid) {
      this.tabs = this.tabs.map(update); this.persist();
      if (this.host.wsId() === wid) this.host.upsertRequest(request);
    } else {
      try {
        const raw = localStorage.getItem(tabsKey(wid));
        if (raw) {const saved = safeJsonParseObject<Partial<PersistedTabs>>(raw, {}); if (Array.isArray(saved.tabs)) {
          saved.tabs = saved.tabs.map(update);localStorage.setItem(tabsKey(wid),JSON.stringify(saved));
        }}
      } catch { /* The server retains the saved request if browser storage is unavailable. */ }
    }
  }

  // ── Per-tab response slots ────────────────────────────────────────────────

  slot(tabId: string | null | undefined): TabResponse | undefined {
    return tabId ? this.responses.get(tabId) : undefined;
  }
  /** Merge `patch` into `tabId`'s slot (moving it to most-recent), evicting
   *  the least-recently-touched idle slots beyond the count OR 24 MiB byte cap
   *  (always preserving `tabId` and the currently active tab). */
  patchSlot(tabId: string | null | undefined, patch: Partial<TabResponse>): void {
    if (!tabId) return;
    const next = new Map(this.responses);
    const prev = next.get(tabId) ?? emptySlot();
    next.delete(tabId);
    next.set(tabId, { ...prev, ...patch, at: Date.now() });
    const activeId = this.draft?.tabId;
    let totalBytes = 0;
    for (const v of next.values()) totalBytes += tabResponseBytes(v);
    for (const [k, v] of next) {
      if (next.size <= MAX_TAB_RESPONSES && totalBytes <= MAX_TAB_RESPONSE_BYTES) break;
      if (k !== tabId && k !== activeId && !v.sending) {
        totalBytes -= tabResponseBytes(v);
        next.delete(k);
      }
    }
    this.responses = next;
  }
  /** Abort `tabId`'s in-flight send (if any) and forget its slot. */
  dropSlot(tabId: string | null | undefined): void {
    const s = this.slot(tabId);
    if (!s || !tabId) return;
    s.ctrl?.abort();
    const next = new Map(this.responses);
    next.delete(tabId);
    this.responses = next;
  }
  /** Abort every tab's send and clear all slots (workspace swap). */
  resetResponses(): void {
    for (const s of this.responses.values()) s.ctrl?.abort();
    this.responses = new Map();
  }

  /** The active tab's last response, shown in the ResponseViewer. */
  get lastResponse(): ApiResponse | null {
    return this.slot(this.draft?.tabId)?.resp ?? null;
  }
  set lastResponse(resp: ApiResponse | null) {
    this.patchSlot(this.draft?.tabId, { resp, history: null });
  }
  /** Why the active tab's last send failed (shown inline in the response
   *  pane instead of the previous response); null after a success. */
  get lastError(): string | null {
    return this.slot(this.draft?.tabId)?.error ?? null;
  }
  set lastError(error: string | null) {
    this.patchSlot(this.draft?.tabId, { error });
  }
  /** The active tab has a send in flight. */
  get sending(): boolean {
    return this.slot(this.draft?.tabId)?.sending ?? false;
  }
  /** Combined pre/post script console output for the active tab's last run. */
  get scriptLogs(): string[] {
    return this.slot(this.draft?.tabId)?.logs ?? [];
  }
  /** Post-response test results for the active tab's last run. */
  get testResults(): TestResult[] {
    return this.slot(this.draft?.tabId)?.tests ?? [];
  }
  /** The active tab's response was restored from a history entry (not sent
   *  in this session) — the ResponseViewer's "From history" banner. */
  get responseFromHistory(): TabResponse['history'] {
    return this.slot(this.draft?.tabId)?.history ?? null;
  }
  /** Tab-chip indicator: `sending` while in flight, else the outcome of the
   *  tab's last send (`ok` 2xx/3xx, `fail` 4xx/5xx or an error), or null. */
  tabStatus(tabId: string | null | undefined): 'sending' | 'ok' | 'fail' | null {
    const s = this.slot(tabId);
    if (!s) return null;
    if (s.sending) return 'sending';
    if (s.error) return 'fail';
    if (s.resp) return s.resp.status >= 400 ? 'fail' : 'ok';
    return null;
  }
  /** Cancel `tabId`'s in-flight send (default: the active tab's). Other
   *  tabs' sends are untouched. No-op when idle. */
  cancelExecute(tabId: string | null | undefined = this.draft?.tabId): void {
    const s = this.slot(tabId);
    if (!s?.ctrl && !s?.sending) return;
    s.ctrl?.abort();
    this.patchSlot(tabId, { ctrl: null, sending: false });
  }
}
