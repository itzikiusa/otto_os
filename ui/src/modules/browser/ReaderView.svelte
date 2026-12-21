<script lang="ts">
  import { isImeComposing } from '../../lib/safeNum';
  // Reader-mode page render. The fetched page's markdown is rendered through
  // the SAME sanitizing renderer Vault's reading view uses (`renderNote` from
  // `lib/render/markdown.ts`) — never `{@html}` on raw page content. No
  // wikilink/attachment resolution applies here (this isn't a vault note), so
  // `resolve`/`assetUrl` are no-ops.
  //
  // Mark mode: toggling "Mark element" arms a click-to-annotate overlay on the
  // rendered `.page` tree. A click on a rendered element (while armed) builds a
  // short, stable CSS selector scoped to `.page` via `buildSelector` (shared
  // with the live-tab picker overlay — see `./selector.ts`; id/data-attr, else
  // tag + nth-of-type per ancestor step — the DOM here is our own sanitized
  // render, not the original page, so it's almost always the nth-of-type
  // fallback), snapshots its outerHTML (excerpt) + textContent (text), and
  // opens an inline note composer. Saving
  // calls `browser.createAnnotation`, which the store also appends locally for
  // instant feedback (see browser.svelte.ts). Existing marks for this URL are
  // re-highlighted after every render by re-resolving each annotation's
  // selector against the live DOM — a selector that no longer matches (page
  // content changed) is silently skipped rather than erroring.

  import { tick, untrack } from 'svelte';
  import { toastError } from '../../lib/toastError';
  import { renderNote } from '../../lib/render/markdown';
  import { browser } from '../../lib/stores/browser.svelte';
  import Notice from '../../lib/components/Notice.svelte';
  import EmptyState from '../../lib/components/EmptyState.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import ReaderDiagnosticsBar from './ReaderDiagnosticsBar.svelte';
  import { buildSelector } from './selector';
  import { readerLinkAction } from './readerLinks';
  import {
    buildExcerptProvenance,
    readAnnotationProvenance,
    readPageProvenance,
    saveImmutableProvenance,
  } from './provenance';
  import {
    compareReaderToLiveDom,
    evaluateSelectorMultiMatch,
    reanchorAnnotation,
    selectHighlightSelector,
    type BlockCandidate,
    type ReaderLiveComparison,
    type ReanchorResult,
    type SelectorMultiMatchReport,
  } from './annotationTools';
  import {
    captureReadingPositionAnchor,
    computeRestoredScrollTop,
    loadSavedReaderScale,
    measureArticleBlocks,
    saveReaderScale,
  } from './readerScale';
  import { announce } from '../../lib/announce.svelte';
  import { scrollBehavior } from '../../lib/motion';
  import type { BrowserAnnotation, BrowserPage } from '../../lib/api/types';

  export interface ReaderMarkResolution {
    reanchor: ReanchorResult;
    multiMatch: SelectorMultiMatchReport;
    liveComparison: ReaderLiveComparison;
  }

  export interface LiveDomQueryMatch {
    url: string;
    text: string | null;
    tag: string | null;
    matchCount: number;
    unavailable?: boolean;
  }

  let {
    page,
    loading,
    error,
    requestedUrl = '',
    fromLocalCache = false,
    annotations,
    onmarkcreated,
    onresolutionschange,
    queryLiveDom,
    onretry,
    onopenurl,
    onfocusmarktoggle,
    onnavigate,
  }: {
    page: BrowserPage | null;
    loading: boolean;
    error: string;
    requestedUrl?: string;
    fromLocalCache?: boolean;
    /** Optional override annotation list (used when a redirect final URL differs from `activeTab.url`). */
    annotations?: readonly BrowserAnnotation[];
    onmarkcreated?: (ann: BrowserAnnotation) => void;
    onresolutionschange?: (url: string, res: Record<string, ReaderMarkResolution>) => void;
    /** Async live-DOM reader validating tab + URL after the read (OT-23.06). */
    queryLiveDom?: (selector: string, expectedUrl: string) => Promise<LiveDomQueryMatch | null>;
    onretry?: () => void;
    /** Empty state's next step: focus the address bar (⌘L). */
    onopenurl?: () => void;
    onfocusmarktoggle?: () => void;
    /** A link in the page was clicked: navigate this tab to its http(s) URL. */
    onnavigate?: (url: string) => void;
  } = $props();

  // Rendered HTML per fetched page object — the store's per-tab cache hands
  // back the same object, so switching back to a tab never re-renders it.
  const htmlCache = new WeakMap<BrowserPage, string>();
  function render(p: BrowserPage): string {
    let h = htmlCache.get(p);
    if (h === undefined) {
      h = renderNote(p.markdown, { resolve: () => null, assetUrl: () => null });
      // Compare the rendered heading, including entities and inline emphasis.
      // Parse only the first heading, never the full article a second time.
      const first = h.match(/^\s*<h([1-6])\b[^>]*>[\s\S]*?<\/h\1>/i);
      if (p.title && first) {
        const fragment = document.createElement('template');
        fragment.innerHTML = first[0];
        const clean = (s: string) => s.trim().replace(/\s+/g, ' ');
        if (clean(fragment.content.textContent ?? '') === clean(p.title)) h = h.slice(first[0].length);
      }
      htmlCache.set(p, h);
    }
    return h;
  }
  let html = $state('');
  /** A long page is parsing after its first paint (a "Rendering…" state, not a frozen window). */
  let rendering = $state(false);
  $effect(() => {
    const p = page;
    if (!p || htmlCache.has(p) || p.markdown.length < LONG_ARTICLE) {
      html = p ? render(p) : '';
      rendering = false;
      return;
    }
    html = '';
    rendering = true;
    let timer = 0;
    const raf = requestAnimationFrame(() => (timer = window.setTimeout(() => { html = render(p); rendering = false; })));
    return () => { cancelAnimationFrame(raf); clearTimeout(timer); };
  });
  // A long article (≥ 300 KB of markdown) skips layout/paint of its
  // off-screen blocks (`content-visibility: auto`, perf SB-16): the DOM stays
  // whole — find-in-page, marks and selectors are unaffected — but only what
  // is near the viewport is laid out.
  const LONG_ARTICLE = 300 * 1024;
  const longArticle = $derived((page?.markdown.length ?? 0) >= LONG_ARTICLE);

  let markMode = $state(false);
  let readerEl: HTMLDivElement | null = $state(null);
  let articleEl: HTMLElement | null = $state(null);
  let composerEl: HTMLTextAreaElement | null = $state(null);
  let pending: { selector: string; excerpt: string; text: string } | null = $state.raw(null);
  let noteText = $state('');
  let saving = $state(false);
  let pendingTarget: HTMLElement | null = null;
  let readerScale = $state(loadSavedReaderScale());
  let markResolutions = $state.raw<Record<string, ReaderMarkResolution>>({});
  let announcedAmbiguous = new Set<string>();

  /** Change reader text scale while keeping the exact visible reading paragraph anchored (OT-23.22). */
  function changeScale(nextPercent: number): void {
    const container = readerEl;
    const article = articleEl;
    const activeUrl = page?.url ?? '';
    const anchor =
      container && article && activeUrl
        ? captureReadingPositionAnchor(measureArticleBlocks(container, article), container.scrollTop, activeUrl)
        : null;
    readerScale = saveReaderScale(nextPercent);
    if (!anchor || !container || !article) return;
    requestAnimationFrame(() => {
      if (!readerEl || !articleEl || page?.url !== anchor.sourceUrl) return;
      const afterBlocks = measureArticleBlocks(readerEl, articleEl);
      readerEl.scrollTop = computeRestoredScrollTop(afterBlocks, anchor, anchor.sourceUrl, readerEl.scrollTop);
    });
  }

  /** Return live re-anchor, multi-match, and live-DOM comparison diagnostics for marks on the active page. */
  export function getMarkResolutions(): Record<string, ReaderMarkResolution> {
    return markResolutions;
  }

  /** Scroll the rendered page to a marked element by its selector. */
  export function scrollToMark(selector: string): void {
    const root = articleEl;
    if (!root || !selector) return;
    let el: Element | null = null;
    try {
      el = root.querySelector(selector);
    } catch {
      el = null;
    }
    if (el instanceof HTMLElement) {
      el.scrollIntoView({ block: 'center', behavior: scrollBehavior() });
    }
  }

  /** Read the current rendered text of `selector` for provenance drift diffing (OT-23.01). */
  export function currentSelectorText(selector: string): string | null {
    const root = articleEl;
    if (!root || !selector) return null;
    try {
      const el = root.querySelector(selector);
      const txt = el?.textContent?.trim() ?? '';
      return txt || null;
    } catch {
      return null;
    }
  }

  export function markState(): boolean | undefined {
    return articleEl ? markMode : undefined;
  }

  export function toggleMark(): void {
    if (!articleEl) return;
    markMode = !markMode;
    pending = null;
    if (markMode) announce(MARK_HINT);
  }
  const MARK_HINT = 'Choose a passage · ↑↓ to move · Enter to mark · Esc to stop';

  // A composer belongs to one fetched page, never the next URL or refresh.
  $effect(() => {
    void page;
    markMode = false;
    pending = null;
    pendingTarget = null;
    noteText = '';
  });

  // While marking, the rendered blocks form a roving keyboard selection.
  // Restore their original semantics as soon as marking ends.
  $effect(() => {
    const root = articleEl;
    if (!markMode || !root) return;
    void html;
    const nested = Array.from(root.querySelectorAll<HTMLElement>('a, button, input, select, textarea, [tabindex]'));
    const nestedTabs = nested.map(el => el.getAttribute('tabindex'));
    nested.forEach(el => { el.tabIndex = -1; });
    const blocks = Array.from(root.children).filter((el): el is HTMLElement => el instanceof HTMLElement);
    const previous = blocks.map((el) => [el.getAttribute('tabindex'), el.getAttribute('role')]);
    blocks.forEach((el, i) => { el.tabIndex = i === 0 ? 0 : -1; el.setAttribute('role', 'button'); });
    return () => {
      nested.forEach((el, i) => {
        const value = nestedTabs[i];
        if (value === null) el.removeAttribute('tabindex'); else el.setAttribute('tabindex', value);
      });
      blocks.forEach((el, i) => {
        for (const [j, attr] of ['tabindex', 'role'].entries()) {
          const value = previous[i][j];
          if (value === null) el.removeAttribute(attr); else el.setAttribute(attr, value);
        }
      });
    };
  });

  async function markElement(target: Element): Promise<void> {
    if (!articleEl) return;
    pendingTarget = target.closest<HTMLElement>('[role="button"]');
    const selector = buildSelector(target, articleEl);
    const excerpt = target.outerHTML.slice(0, 2000);
    const text = (target.textContent || '').trim().slice(0, 500);
    pending = { selector, excerpt, text };
    noteText = '';
    await tick();
    composerEl?.focus();
  }

  function onArticleClick(e: MouseEvent): void {
    if (!markMode) return followLink(e);
    if (!articleEl) return;
    const target = e.target as Element | null;
    if (!target || target === articleEl) return;
    e.preventDefault();
    void markElement(target);
  }

  // A page link moves this tab (guarded navigation), never the app's own
  // webview or a new window; a non-web scheme does nothing at all.
  function followLink(e: MouseEvent): void {
    const link = (e.target as Element | null)?.closest?.('a[href]');
    if (!link || !articleEl?.contains(link) || !page) return;
    const action = readerLinkAction(link.getAttribute('href'), page.url);
    if (action.kind === 'anchor') return;
    e.preventDefault();
    if (action.kind === 'open') onnavigate?.(action.url);
  }

  function onArticleKey(e: KeyboardEvent): void {
    if (!markMode || !articleEl) return;
    const blocks = Array.from(articleEl.children) as HTMLElement[];
    const i = blocks.findIndex(el => el === e.target || el.contains(e.target as Node));
    if (i < 0) return;
    if (e.key === 'Enter' || e.key === ' ') {
      e.preventDefault();
      void markElement(blocks[i]);
      return;
    }
    const next = e.key === 'ArrowDown' ? (i + 1) % blocks.length
      : e.key === 'ArrowUp' ? (i + blocks.length - 1) % blocks.length
      : e.key === 'Home' ? 0 : e.key === 'End' ? blocks.length - 1 : -1;
    if (next < 0) return;
    e.preventDefault();
    blocks.forEach((el, j) => { el.tabIndex = j === next ? 0 : -1; });
    blocks[next].focus();
  }

  function cancelMark(): void {
    pending = null;
    noteText = '';
    pendingTarget?.focus();
  }

  async function saveMark(): Promise<void> {
    if (!pending || !page || saving) return;
    saving = true;
    const selection = pending;
    const sourcePage = page;
    const pageProv = readPageProvenance(sourcePage);
    const excerptProv = pageProv
      ? buildExcerptProvenance({
          url: sourcePage.url,
          title: sourcePage.title || sourcePage.url,
          fetchedAt: pageProv.fetched_at,
          contentSha256: pageProv.content_sha256,
          selector: selection.selector,
          exactText: selection.text || selection.excerpt,
          pageText: sourcePage.markdown,
        })
      : null;
    try {
      const payload = {
        url: sourcePage.url,
        selector: selection.selector,
        excerpt: selection.excerpt,
        text: selection.text,
        comment: noteText.trim(),
        ...(excerptProv
          ? {
              title: excerptProv.title,
              fetched_at: excerptProv.fetched_at,
              content_sha256: excerptProv.content_sha256,
              quote_anchor: excerptProv.quote_anchor,
            }
          : {}),
      };
      const created = await browser.createAnnotation(payload as Parameters<typeof browser.createAnnotation>[0]);
      if (excerptProv && created) {
        saveImmutableProvenance(created.workspace_id, created.id, excerptProv);
      }
      if (created) onmarkcreated?.(created);
      if (page !== sourcePage || pending !== selection) return;
      pending = null;
      noteText = '';
      markMode = false;
      await tick();
      // Return focus to the trigger only if it was left on the (now removed)
      // composer: an attached agent's AskBar takes it on the new mark
      // (`browser.markTick`), and that nudge must win.
      const at = document.activeElement;
      if (!at || at === document.body) onfocusmarktoggle?.();
    } catch (e) {
      toastError('Couldn’t save mark', e);
    } finally {
      saving = false;
    }
  }

  // Live DOM comparison cache keyed by `${docGen}\u001f${page.url}\u001f${selector}` (OT-23.06).
  // Bumping `docGen` whenever `page` is replaced (including a refresh at the SAME
  // URL) invalidates stale comparisons and discards responses from older renders.
  let liveDomCache = $state.raw<Record<string, LiveDomQueryMatch>>({});
  let liveDomProbeSeq = 0;
  let lastLiveDomPageRef: BrowserPage | null = null;
  let liveDomDocGen = 0;

  // Re-highlight existing marks for this page whenever the rendered HTML or
  // the annotation list changes — detecting multi-match selectors (OT-23.26)
  // and re-anchoring via surrounding text after layout changes (OT-23.07).
  $effect(() => {
    void html;
    const currentPage = page;
    const anns = annotations ?? browser.annotations;
    const root = articleEl;
    const activeUrl = currentPage?.url ?? '';
    if (!root || !activeUrl) {
      markResolutions = {};
      return;
    }

    // Invalidate live DOM comparison cache per document generation (OT-23.06).
    if (currentPage !== lastLiveDomPageRef) {
      lastLiveDomPageRef = currentPage;
      liveDomDocGen++;
      liveDomProbeSeq++;
      untrack(() => {
        if (Object.keys(liveDomCache).length > 0) liveDomCache = {};
      });
    }
    const curGen = liveDomDocGen;

    root.querySelectorAll('[data-mark-id]').forEach((el) => {
      el.removeAttribute('data-mark-id');
      el.classList.remove('marked');
    });

    const blocks = Array.from(root.querySelectorAll<HTMLElement>('p, li, h1, h2, h3, h4, h5, h6, blockquote, td, th, pre'));
    const blockCandidates: BlockCandidate[] = blocks.map((el) => ({
      selector: buildSelector(el, root),
      text: (el.textContent ?? '').trim(),
    }));
    const nextRes: Record<string, ReaderMarkResolution> = {};
    const newlyAmbiguous: string[] = [];
    const selectorsToProbe: string[] = [];

    for (const a of anns) {
      if (a.url !== activeUrl) continue;
      let matchedEls: Element[] = [];
      try {
        matchedEls = Array.from(root.querySelectorAll(a.selector));
      } catch {
        matchedEls = [];
      }
      const matchedTexts = matchedEls.map((el) => (el.textContent ?? '').trim());
      const multiMatch = evaluateSelectorMultiMatch({
        sourceUrl: a.url,
        activePageUrl: activeUrl,
        selector: a.selector,
        matchedTexts,
      });
      if (multiMatch.ambiguousMultiMatch) {
        const key = `${activeUrl}\u001f${a.id}:${multiMatch.matchCount}`;
        if (!announcedAmbiguous.has(key)) {
          announcedAmbiguous.add(key);
          if (multiMatch.notification) newlyAmbiguous.push(multiMatch.notification);
        }
      }

      const prov = readAnnotationProvenance(a);
      const reanchor = reanchorAnnotation({
        sourceUrl: a.url,
        activePageUrl: activeUrl,
        originalSelector: a.selector,
        anchor: prov.quote_anchor ?? { exact: a.text || a.excerpt },
        selectorMatches: matchedEls.map((el) => ({
          selector: a.selector,
          text: (el.textContent ?? '').trim(),
        })),
        candidates: blockCandidates,
      });

      // OT-23.07: Use the resolved selector when re-anchored and NEVER highlight
      // an unrelated `matchedEls[0]` when a layout shift moved the quote or left
      // the match ambiguous/unresolved.
      const highlightSel = selectHighlightSelector(reanchor);
      let targetEl: Element | null = null;
      if (highlightSel) {
        try {
          targetEl = root.querySelector(highlightSel);
        } catch {
          targetEl = null;
        }
      }
      if (targetEl) {
        targetEl.setAttribute('data-mark-id', a.id);
        targetEl.classList.add('marked');
      }

      // OT-23.06: Compare Reader text against the ACTUAL live document element
      // (never against Reader's own sanitized article!), showing `unavailable`
      // when live DOM cannot be read or when the query redirected.
      const effectiveSel = highlightSel || a.selector;
      const cacheKey = `${curGen}\u001f${activeUrl}\u001f${effectiveSel}`;
      const liveHit = liveDomCache[cacheKey];
      if (!liveHit && queryLiveDom) {
        selectorsToProbe.push(effectiveSel);
      }
      const liveComparison = liveHit
        ? compareReaderToLiveDom({
            sourceUrl: a.url,
            activePageUrl: activeUrl,
            selector: effectiveSel,
            readerText: a.text || a.excerpt,
            liveText: liveHit.text,
            liveTag: liveHit.tag,
            matchCount: liveHit.matchCount,
            unavailable: liveHit.unavailable,
          })
        : compareReaderToLiveDom({
            sourceUrl: a.url,
            activePageUrl: activeUrl,
            selector: effectiveSel,
            readerText: a.text || a.excerpt,
            liveText: null,
            unavailable: true,
          });

      nextRes[a.id] = { reanchor, multiMatch, liveComparison };
    }
    markResolutions = nextRes;
    untrack(() => onresolutionschange?.(activeUrl, nextRes));
    if (newlyAmbiguous.length > 0) {
      announce(newlyAmbiguous[0]);
    }
    if (queryLiveDom && selectorsToProbe.length > 0) {
      const seq = ++liveDomProbeSeq;
      const uniqueSels = [...new Set(selectorsToProbe)];
      void Promise.all(
        uniqueSels.map(async (sel) => {
          const hit = await queryLiveDom(sel, activeUrl).catch(() => null);
          return [sel, hit] as const;
        }),
      ).then((results) => {
        if (seq !== liveDomProbeSeq || curGen !== liveDomDocGen || page !== currentPage || page?.url !== activeUrl) return;
        const updates: Record<string, LiveDomQueryMatch> = {};
        for (const [sel, hit] of results) {
          const key = `${curGen}\u001f${activeUrl}\u001f${sel}`;
          updates[key] =
            hit && hit.url === activeUrl
              ? hit
              : { url: activeUrl, text: null, tag: null, matchCount: 0, unavailable: true };
        }
        liveDomCache = { ...liveDomCache, ...updates };
      });
    }
  });
  /** Attach delegated click/key listeners via action so `<article>` needs no
   *  `svelte-ignore a11y_no_noninteractive_element_interactions` suppression. */
  function articleInteraction(node: HTMLElement) {
    node.addEventListener('click', onArticleClick);
    node.addEventListener('keydown', onArticleKey);
    return {
      destroy() {
        node.removeEventListener('click', onArticleClick);
        node.removeEventListener('keydown', onArticleKey);
      },
    };
  }
</script>

{#if page?.degraded && !(browser.summary && browser.summaryDegraded) && !loading && !error && !rendering}
  <Notice tone="warn" title="Some content may be missing">This page was fetched without running JavaScript.</Notice>
{/if}

{#if page && !loading && !error && !rendering}
  <div class="reader-bar-host">
    <ReaderDiagnosticsBar
      {page}
      {requestedUrl}
      {fromLocalCache}
      {readerScale}
      onscalechange={changeScale}
    />
  </div>
{/if}

<div class="reader" bind:this={readerEl}>
  {#if loading || error || rendering}
    <!-- Loading → skeleton; a failed fetch → inline cause + Retry (never a
         dead end, never a raw toast). -->
    <LoadState what="this page" variant="page" loading={loading || rendering} {error} empty {onretry} />
  {:else if !page}
    <EmptyState
      variant="page"
      icon="compass"
      title="Open a page"
      body="Type a URL in the address bar to read it here as clean text. Mark passages to hand them to an agent."
      actionLabel={onopenurl ? 'Enter a URL' : undefined}
      actionIcon="search"
      onaction={onopenurl}
    />
  {:else}
    <!-- Delegated handlers: in mark mode each top-level block is a
         role="button" with tabindex (see the effect above) and the article
         routes its clicks and Enter/Space/arrows to it via action. -->
    <article
      class="page md-body"
      class:mark-armed={markMode}
      class:long={longArticle}
      style:--reader-scale={readerScale / 100}
      bind:this={articleEl}
      use:articleInteraction
    >
      <h2 class="page-title">{page.title || page.url}</h2>
      <!-- eslint-disable-next-line svelte/no-at-html-tags -->
      {@html html}
    </article>

    {#if pending}
      <div class="mark-composer">
        <p class="composer-excerpt">{pending.text.slice(0, 140)}</p>
        <textarea dir="auto"
          bind:this={composerEl}
          bind:value={noteText}
          placeholder="Check this price against last week’s"
          aria-label="Note for this mark"
          rows="2"
          onkeydown={(e) => {
            if (e.key === 'Escape') { e.preventDefault(); cancelMark(); }
            else if (e.key === 'Enter' && !isImeComposing(e) && (e.metaKey || e.ctrlKey)) { e.preventDefault(); void saveMark(); }
          }}
        ></textarea>
        <div class="composer-actions">
          <button class="btn" onclick={cancelMark}>Cancel</button>
          <button class="btn primary" disabled={saving} onclick={saveMark} title="Save mark (⌘↩)">
            {saving ? 'Saving…' : 'Save mark'}
          </button>
        </div>
      </div>
    {/if}
  {/if}
</div>

<svelte:window onkeydown={(e) => { if (e.key === 'Escape' && markMode && !pending) { markMode = false; onfocusmarktoggle?.(); } }} />

<style>
  .reader-bar-host {
    flex-shrink: 0;
    padding-block-start: 8px;
    padding-inline: clamp(14px, 4vw, 40px);
    background: var(--bg);
    border-block-end: 1px solid var(--separator);
    z-index: 2;
  }
  .reader {
    flex: 1;
    min-width: 0;
    overflow-y: auto;
    padding: clamp(16px, 3vw, 32px) clamp(14px, 4vw, 40px) 48px;
    position: relative;
  }
  /* The reading surface (patterns.md §10): --fs-l at 1.6 in the 760 px column,
     scaled smoothly via --reader-scale while preserving anchor scroll position. */
  .page {
    --reader-scale: 1;
    max-inline-size: var(--read-col);
    margin: 0 auto;
    color: var(--text);
    font-size: calc(var(--fs-l) * var(--reader-scale));
    line-height: 1.6;
    overflow-wrap: anywhere;
  }
  .page.mark-armed {
    cursor: crosshair;
  }
  .page.mark-armed :global(*:hover),
  .page.mark-armed :global([role="button"]:focus-visible) {
    outline: 1px dashed var(--accent-text);
    outline-offset: 2px;
  }
  .page.long > :global(*) {
    content-visibility: auto;
    contain-intrinsic-size: auto 3em;
  }
  .page :global(.marked) {
    background: color-mix(in srgb, var(--warning) 30%, transparent);
    border-radius: 2px;
  }
  .page-title {
    font-size: var(--fs-xl);
    font-weight: 600;
    line-height: 1.25;
    margin: 0 0 18px;
    padding-block-end: 12px;
    border-block-end: 1px solid var(--separator);
  }
  .mark-composer {
    position: sticky;
    bottom: 0;
    max-inline-size: var(--read-col);
    margin: 12px auto 0;
    padding: 10px 12px;
    border: 1px solid var(--accent);
    border-radius: var(--radius-m);
    background: var(--surface);
    box-shadow: none;
    display: flex;
    flex-direction: column;
    gap: 6px;
  }
  .composer-excerpt {
    margin: 0;
    font-size: var(--fs-s);
    color: var(--text-dim);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .mark-composer textarea {
    width: 100%;
    box-sizing: border-box;
    background: var(--bg);
    color: var(--text);
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    padding: 6px 10px;
    font: inherit;
    font-size: var(--fs-m);
    resize: vertical;
  }
  .composer-actions {
    display: flex;
    justify-content: flex-end;
    gap: 6px;
  }
</style>
