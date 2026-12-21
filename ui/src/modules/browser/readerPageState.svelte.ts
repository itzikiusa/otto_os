import { untrack } from 'svelte';
import { ws } from '../../lib/stores/workspace.svelte';
import { auth } from '../../lib/stores/auth.svelte';
import { browser } from '../../lib/stores/browser.svelte';
import * as browserApi from '../../lib/api/browser';
import type { LiveDomQueryMatch, ReaderMarkResolution } from './ReaderView.svelte';
import { identityScopeKey } from './identityScope';
import { api } from '../../lib/api/client';
import type { BrowserAnnotation, BrowserQueryResp } from '../../lib/api/types';

/** Reader data belongs to a single mounted view and identity. Keep the
 * scoped page ownership, redirected marks and selected text under one reset. */
export function createReaderPageState(isEmbedded: () => boolean, pane: () => HTMLDivElement | null) {
  let selectedExcerpt = $state('');
  let selectedExcerptUrl = $state('');
  let indexedTextByKey = $state.raw<Record<string, string>>({});
  let canonicalByUrl = $state.raw<Record<string, string>>({});
  let redirectedUrl = $state('');
  let redirectedAnnotations = $state.raw<BrowserAnnotation[] | null>(null);
  let unresolvedByUrl = $state.raw<Map<string, Set<string>>>(new Map());
  let liveMarkResolutions = $state.raw<Record<string, ReaderMarkResolution>>({});

  // Bind store user scope immediately before any initial loadTabs/loadPage call (OT-23.02).
  browser.setUserScope(auth.me?.id ?? null);

  const tabTextKey = (scope: string, tabId: string, url: string) =>
    `${scope}\u001f${tabId}\u001f${url.trim()}`;

  // OT-23.02 & OT-23.12: Partition Reader page visibility reactively by
  // `(workspaceId, userId)` using the store's own atomic `pageOwnerScope` so
  // first load & refresh render immediately with no WeakSet race or loading-flag heuristic.
  const activeScopeKey = $derived(identityScopeKey(ws.currentId, auth.me?.id ?? null));
  const scopedPage = $derived.by(() => {
    const pg = browser.page;
    const scope = activeScopeKey;
    if (!pg || !scope) return null;
    return browser.pageOwnerScope === scope ? pg : null;
  });
  const fromLocalCache = $derived(
    Boolean(scopedPage && browser.pageFromCache && browser.pageOwnerScope === activeScopeKey),
  );

  // Keep store user scope synced on identity change and force an identity-scoped
  // refresh if the store's cached page belongs to a different identity.
  $effect(() => {
    const uid = auth.me?.id ?? null;
    const scope = activeScopeKey;
    const tab = browser.activeTab;
    const pg = browser.page;
    const owner = browser.pageOwnerScope;
    const loading = browser.loadingPage;
    untrack(() => {
      browser.setUserScope(uid);
      if (pg && scope && owner !== scope && !loading && tab && tab.mode !== 'live' && tab.url) {
        void browser.loadPage(tab.url, { fresh: true });
      }
    });
  });

  // OT-23.14: Bind selections, marks, and handoff metadata to the displayed
  // final URL (post-redirect) while keeping `activeTab.url` as `requestedUrl`.
  const displayedUrl = $derived(
    browser.activeTab?.mode !== 'live' && scopedPage?.url
      ? scopedPage.url
      : (browser.activeTab?.url ?? ''),
  );

  // When a Reader navigation redirected A -> B, initialize a B-specific list
  // BEFORE reading so marks created while `listAnnotations(B)` is delayed are
  // preserved and merged into the settled response (OT-23.14).
  $effect(() => {
    const wid = ws.currentId;
    const tabUrl = browser.activeTab?.url ?? '';
    const finalUrl = scopedPage?.url ?? '';
    if (!wid || !finalUrl || finalUrl === tabUrl) {
      redirectedUrl = '';
      redirectedAnnotations = null;
      return;
    }
    redirectedUrl = finalUrl;
    redirectedAnnotations = [];
    let canceled = false;
    void browserApi
      .listAnnotations(wid, finalUrl)
      .then((list) => {
        if (canceled || redirectedUrl !== finalUrl) return;
        const current = untrack(() => redirectedAnnotations ?? []);
        const byId = new Map<string, BrowserAnnotation>();
        for (const item of list) byId.set(item.id, item);
        for (const local of current) {
          if (local.url === finalUrl && !byId.has(local.id)) byId.set(local.id, local);
        }
        redirectedAnnotations = [...byId.values()];
      })
      .catch(() => {
        // Keep any locally created marks for B if the read fails.
      });
    return () => {
      canceled = true;
    };
  });

  const effectiveAnnotations = $derived(redirectedAnnotations ?? browser.annotations);

  const workspaceUnresolvedIds = $derived.by(() => {
    const out = new Set<string>();
    for (const ids of unresolvedByUrl.values()) {
      for (const id of ids) out.add(id);
    }
    return out;
  });

  // OT-23.08: Keep registry reads untracked and return without writing when
  // the unresolved ID set for `url` is unchanged so Reader effects settle.
  function onReaderResolutionsChange(url: string, res: Record<string, ReaderMarkResolution>): void {
    const unresolvedOnUrl: string[] = [];
    for (const [id, item] of Object.entries(res)) {
      if (item.reanchor.status === 'unresolved') unresolvedOnUrl.push(id);
    }
    // Reader reports from its highlighting effect. Reading our own output
    // there would subscribe that effect to the map it is about to replace.
    const current = untrack(() => unresolvedByUrl);
    const prior = current.get(url);
    if ((prior?.size ?? 0) === unresolvedOnUrl.length && unresolvedOnUrl.every((id) => prior?.has(id))) return;
    const next = new Map(current);
    if (unresolvedOnUrl.length > 0) next.set(url, new Set(unresolvedOnUrl));
    else next.delete(url);
    unresolvedByUrl = next;
  }

  // OT-23.06: Query the actual live document element for Reader-vs-live DOM comparison,
  // validating active tab ID, displayed URL, AND the server's post-redirect `resolved_url`
  // so a query that redirected A -> B never compares B's element against A's mark.
  async function queryLiveDomForReader(selector: string, expectedUrl: string): Promise<LiveDomQueryMatch | null> {
    const wid = ws.currentId;
    const expectedTabId = browser.activeId;
    const expectedScope = activeScopeKey;
    if (!wid || !expectedUrl || !selector) return null;
    try {
      const resp = await api.get<BrowserQueryResp>(
        `/workspaces/${encodeURIComponent(wid)}/browser/query?url=${encodeURIComponent(expectedUrl)}&selector=${encodeURIComponent(selector)}&fresh=1`,
      );
      if (activeScopeKey !== expectedScope || browser.activeId !== expectedTabId || displayedUrl !== expectedUrl) return null;
      const resolvedUrl =
        typeof resp?.resolved_url === 'string' && resp.resolved_url.trim()
          ? resp.resolved_url.trim()
          : expectedUrl;
      if (resolvedUrl !== expectedUrl.trim()) {
        return { url: resolvedUrl, text: null, tag: null, matchCount: 0, unavailable: true };
      }
      const list = resp?.matches ?? [];
      if (list.length === 0) {
        return { url: resolvedUrl, text: null, tag: null, matchCount: 0 };
      }
      const first = list[0];
      const tagMatch = /^<\s*([a-z0-9-]+)/i.exec(first.outer_html || '');
      return {
        url: resolvedUrl,
        text: first.text ?? '',
        tag: tagMatch ? tagMatch[1].toLowerCase() : null,
        matchCount: list.length,
      };
    } catch {
      if (activeScopeKey !== expectedScope || browser.activeId !== expectedTabId || displayedUrl !== expectedUrl) return null;
      return { url: expectedUrl, text: null, tag: null, matchCount: 0, unavailable: true };
    }
  }

  let lastExcerptUrl: string | undefined;
  $effect(() => {
    const curUrl = displayedUrl;
    if (lastExcerptUrl !== undefined && curUrl !== lastExcerptUrl) {
      selectedExcerpt = '';
      selectedExcerptUrl = '';
      liveMarkResolutions = {};
    }
    lastExcerptUrl = curUrl;
  });

  // OT-23.23: Key indexed research text by `(scopeKey, tabId, documentUrl)` and
  // evict any stale entries for a tab when it navigates or switches to Live mode.
  $effect(() => {
    const scope = activeScopeKey;
    const tab = browser.activeTab;
    const pg = scopedPage;
    if (!scope || !tab) return;
    untrack(() => {
      const prefix = `${scope}\u001f${tab.id}\u001f`;
      const currentKey = tabTextKey(scope, tab.id, tab.url);
      if (tab.mode === 'live' || !pg || (pg.url !== tab.url && (pg as { requested_url?: string }).requested_url !== tab.url)) {
        // Evict stale entries for this tab whose URL no longer matches `tab.url`.
        let changed = false;
        const next: Record<string, string> = {};
        for (const [k, v] of Object.entries(indexedTextByKey)) {
          if (k.startsWith(prefix) && (tab.mode === 'live' || k !== currentKey)) {
            changed = true;
            continue;
          }
          next[k] = v;
        }
        if (changed) indexedTextByKey = next;
        return;
      }
      const nextText = pg.markdown || '';
      const canon = (pg as { canonical_url?: string }).canonical_url;
      let changed = indexedTextByKey[currentKey] !== nextText;
      const next: Record<string, string> = {};
      for (const [k, v] of Object.entries(indexedTextByKey)) {
        if (k.startsWith(prefix) && k !== currentKey) {
          changed = true;
          continue;
        }
        next[k] = v;
      }
      next[currentKey] = nextText;
      if (changed) indexedTextByKey = next;
      if (canon && canonicalByUrl[tab.url] !== canon) canonicalByUrl = { ...canonicalByUrl, [tab.url]: canon };
    });
  });

  $effect(() => {
    if (!isEmbedded()) return;
    const captureSelection = (): void => {
      const root = pane();
      if (!root) return;
      const sel = typeof window !== 'undefined' ? window.getSelection?.() : null;
      if (!sel || sel.isCollapsed) return;
      const anchor = sel.anchorNode;
      const focus = sel.focusNode;
      if (!anchor || !focus || !root.contains(anchor) || !root.contains(focus)) return;
      const picked = sel.toString().trim();
      if (picked) { selectedExcerpt = picked; selectedExcerptUrl = displayedUrl; }
    };
    document.addEventListener('selectionchange', captureSelection);
    return () => document.removeEventListener('selectionchange', captureSelection);
  });

  function clearSelection(): void {
    selectedExcerpt = '';
    selectedExcerptUrl = '';
  }

  function reset(_lastBrowserScopeKey: string | undefined): void {
    clearSelection();
    indexedTextByKey = {};
    canonicalByUrl = {};
    redirectedUrl = '';
    redirectedAnnotations = null;
    unresolvedByUrl = new Map();
    liveMarkResolutions = {};
    browser.setUserScope(auth.me?.id ?? null);
    const wid = ws.currentId;
    if (wid) {
      void browser.loadTabs(wid);
      const tab = browser.activeTab;
      if (tab && tab.mode !== 'live' && tab.url) {
        void browser.loadPage(tab.url, { fresh: true });
      }
    }
  }

  return {
    reset, clearSelection, onReaderResolutionsChange, queryLiveDomForReader,
    onMarkCreated(ann: BrowserAnnotation) {
      if (!redirectedUrl || ann.url !== redirectedUrl) return;
      const cur = redirectedAnnotations ?? [];
      if (!cur.some((x) => x.id === ann.id)) {
        redirectedAnnotations = [...cur, ann];
      }
    },
    get selectedExcerpt() { return selectedExcerpt; },
    get selectedExcerptUrl() { return selectedExcerptUrl; },
    get indexedTextByKey() { return indexedTextByKey; },
    get canonicalByUrl() { return canonicalByUrl; },
    get fromLocalCache() { return fromLocalCache; },
    get activeScopeKey() { return activeScopeKey; },
    get scopedPage() { return scopedPage; },
    get displayedUrl() { return displayedUrl; },
    get effectiveAnnotations() { return effectiveAnnotations; },
    get redirectedAnnotations() { return redirectedAnnotations; },
    get unresolvedByUrl() { return unresolvedByUrl; },
    get workspaceUnresolvedIds() { return workspaceUnresolvedIds; },
    get liveMarkResolutions() { return liveMarkResolutions; },
    set liveMarkResolutions(value: Record<string, ReaderMarkResolution>) { liveMarkResolutions = value; },
  };
}
