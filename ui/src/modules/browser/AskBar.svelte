<script lang="ts">
  import { plural } from '../../lib/plural';
  // Ask bar: submits a `/browser/ask` turn into a legacy terminal agent session,
  // OR — when hosted beside a structured runtime thread — attaches the page's
  // URL, selected excerpt, marks, and optional note into that thread's draft
  // without auto-sending or leaking to siblings/terminals (OT-03.31).

  import type { BrowserAskDraftPayload, BrowserDraftTarget } from '../../lib/browserPort';
  import { auth } from '../../lib/stores/auth.svelte';
  import { browser } from '../../lib/stores/browser.svelte';
  import { toastError } from '../../lib/toastError';
  import { ws } from '../../lib/stores/workspace.svelte';
  import { toasts } from '../../lib/toast.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import LazyMount from '../../lib/components/LazyMount.svelte';
  import { lazyComponent } from '../../lib/lazy-component.svelte';
  const HandoffPreviewPanel = lazyComponent(() => import('./HandoffPreviewPanel.svelte'));
  import { livePageSelection, livePageText, type LivePageSelection } from './livePageText';
  import {
    assertDraftPayloadInScope,
    filterScopedAnnotations,
    identityScopeKey,
    isTargetInScope,
  } from './identityScope';
  import { readPageProvenance } from './provenance';
  import {
    buildHandoffFragmentPreview,
    buildThreadDraftHandoff,
    type AuthExpiryPreflight,
  } from './handoffPreview';
  import {
    askBarPlaceholder,
    evaluateLiveAuthPreflight,
    resolveAskBarAuthPreflight,
  } from './askBarHelpers';

  interface Props {
    /** The legacy terminal session the question goes to; null when unbound or in structured draft mode. */
    sessionId: string | null;
    /** Hint shown when no session or structured draft target is bound (differs per host). */
    unboundHint?: string;
    /** The bound session's terminal is on screen right above the bar (no
     *  "sent" toast needed — the answer is visibly arriving). */
    terminalVisible?: boolean;
    /** Focused structured runtime thread to attach browser context to as a draft (never auto-sends). */
    draftTarget?: BrowserDraftTarget | null;
    /** Current text selection captured from the browser pane. */
    selectedExcerpt?: string;
    /** Source URL where `selectedExcerpt` was captured (blocks stale cross-page leak). */
    selectionSourceUrl?: string;
    /** Displayed final URL (post-redirect) when it differs from `activeTab.url` (OT-23.14). */
    displayedUrl?: string;
    /** Optional scoped marks override (used when a redirect final URL differs from `activeTab.url`). */
    pageAnnotations?: readonly import('../../lib/api/types').BrowserAnnotation[];
    /** Clear the captured selection after attaching to a draft. */
    onclearselection?: () => void;
    /** Capture active selection + URL from the live renderer (OT-03.31). */
    oncaptureliveselection?: () => Promise<LivePageSelection | null>;
    /** Attach the captured browser context into the target structured thread's draft. */
    onattachdraft?: (payload: BrowserAskDraftPayload) => boolean;
  }
  let {
    sessionId,
    unboundHint = 'Attach an agent session to ask about this page.',
    terminalVisible = false,
    draftTarget = null,
    selectedExcerpt = '',
    selectionSourceUrl = '',
    displayedUrl = '',
    pageAnnotations,
    onclearselection,
    oncaptureliveselection,
    onattachdraft,
  }: Props = $props();

  let text = $state('');
  let includeMarks = $state(true);
  let includeLivePageFallback = $state(false);
  let showPreview = $state(false);
  let excludedFragIds = $state<Record<string, boolean>>({});
  let sending = $state(false);
  let inputEl = $state<HTMLTextAreaElement | null>(null);
  // Set right after a mark lands so the placeholder nudges toward it.
  let justMarked = $state(false);
  // Pin the intended structured thread once the person starts composing or
  // selects an excerpt so switching thread focus never redirects the draft.
  let pinnedTarget = $state.raw<BrowserDraftTarget | null>(null);
  let liveAuthCheck = $state.raw<AuthExpiryPreflight | null>(null);
  let liveCapturedExcerpt = $state('');
  let liveCapturedUrl = $state('');

  const requestedUrl = $derived(browser.activeTab?.url ?? '');
  const url = $derived(
    displayedUrl || (browser.activeTab?.mode !== 'live' && browser.page?.url ? browser.page.url : requestedUrl),
  );
  const effectiveExcerpt = $derived(selectedExcerpt.trim() ? selectedExcerpt : liveCapturedExcerpt);
  const effectiveSelectionUrl = $derived(
    selectedExcerpt.trim() ? (selectionSourceUrl || url) : (liveCapturedUrl || url),
  );
  const activeWsId = $derived(ws.currentId ?? null);
  const scopeKey = $derived(identityScopeKey(activeWsId, auth.me?.id ?? null));
  const marks = $derived(
    filterScopedAnnotations(pageAnnotations ?? browser.annotations, activeWsId, url),
  );

  // Drop pinned target, draft text, and captured selection on workspace OR
  // identity change so assistant context never leaks across boundaries (OT-23.02).
  let lastScopeKey: string | undefined;
  $effect(() => {
    const nextKey = scopeKey;
    if (lastScopeKey !== undefined && nextKey !== lastScopeKey) {
      pinnedTarget = null;
      text = '';
      justMarked = false;
      liveCapturedExcerpt = '';
      liveCapturedUrl = '';
      onclearselection?.();
    }
    lastScopeKey = nextKey;
  });
  // Drop pinned target if the workspace changes (strict workspace boundary).
  $effect(() => {
    if (pinnedTarget && !isTargetInScope(pinnedTarget, activeWsId)) {
      pinnedTarget = null;
    }
  });
  // Pin the current structured thread as soon as the person starts typing or selects text.
  $effect(() => {
    if (!sessionId && draftTarget && !pinnedTarget && (text.trim() !== '' || effectiveExcerpt.trim() !== '')) {
      if (isTargetInScope(draftTarget, activeWsId)) {
        pinnedTarget = { ...draftTarget };
      }
    }
  });

  function pinDraftTargetNow(): void {
    if (typeof sessionId === 'string' && sessionId) return;
    if (typeof pinnedTarget !== 'undefined' && pinnedTarget) return;
    if (typeof draftTarget === 'undefined' || !draftTarget) return;
    if (typeof isTargetInScope === 'function' && !isTargetInScope(draftTarget, activeWsId)) return;
    pinnedTarget = { ...draftTarget };
  }

  // OT-03.31: Capture the active live renderer's selection + URL when focusing
  // or composing in AskBar on a Live tab, pinning thread A before awaiting.
  async function captureLiveSelectionNow(): Promise<LivePageSelection | null> {
    const tab = browser.activeTab;
    if (!tab || tab.mode !== 'live') return null;
    pinDraftTargetNow();
    const existing = (typeof selectedExcerpt === 'string' && selectedExcerpt.trim())
      ? { text: selectedExcerpt.trim(), url: (typeof selectionSourceUrl === 'string' && selectionSourceUrl) || url }
      : (typeof liveCapturedExcerpt === 'string' && liveCapturedExcerpt.trim() && liveCapturedUrl === url)
        ? { text: liveCapturedExcerpt.trim(), url: liveCapturedUrl || url }
        : null;
    if (existing) return existing;
    const expectedTabId = tab.id;
    const expectedScope = typeof scopeKey === 'string' ? scopeKey : '';
    const sel = typeof oncaptureliveselection === 'function'
      ? await oncaptureliveselection()
      : (typeof livePageSelection === 'function' ? await livePageSelection(tab) : null);
    if (browser.activeTab?.id !== expectedTabId) return null;
    if (typeof scopeKey === 'string' && scopeKey !== expectedScope) return null;
    if (sel?.text?.trim()) {
      liveCapturedExcerpt = sel.text.trim();
      liveCapturedUrl = sel.url || url;
      pinDraftTargetNow();
      return { text: liveCapturedExcerpt, url: liveCapturedUrl, ...(sel.title ? { title: sel.title } : {}) };
    }
    return null;
  }

  function resolveEffectiveDraftTarget(
    pinned: BrowserDraftTarget | null,
    current: BrowserDraftTarget | null,
    currentSessionId: string | null,
    wsId: string | null,
    hasAttachHandler: boolean,
  ): BrowserDraftTarget | null {
    if (!hasAttachHandler) return null;
    // A valid pinned structured target stays authoritative until attached,
    // canceled, or explicitly retargeted — even if focus moves to a legacy terminal.
    if (pinned) {
      return isTargetInScope(pinned, wsId) ? pinned : null;
    }
    if (currentSessionId) return null;
    if (!isTargetInScope(current, wsId)) return null;
    return current;
  }

  function cancelPinnedDraft(): void {
    pinnedTarget = null;
    text = '';
    justMarked = false;
    liveCapturedExcerpt = '';
    liveCapturedUrl = '';
    if (inputEl) inputEl.style.height = 'auto';
    onclearselection?.();
  }

  const effectiveDraftTarget = $derived(
    resolveEffectiveDraftTarget(pinnedTarget, draftTarget, sessionId, activeWsId, !!onattachdraft),
  );
  const draftMode = $derived(!!effectiveDraftTarget && !!onattachdraft);

  const session = $derived(sessionId ? (ws.getSession(sessionId) ?? null) : null);
  const status = $derived(sessionId ? (ws.statusMap[sessionId] ?? session?.status ?? null) : null);
  const live = $derived(status === 'running' || status === 'working' || status === 'idle');
  const hasTarget = $derived(!!sessionId || draftMode);
  const canSend = $derived(
    draftMode
      ? !!url && !sending
      : !!sessionId && live && !!url && text.trim() !== '' && !sending,
  );
  const excerptPreview = $derived(effectiveExcerpt.replace(/\s+/g, ' ').trim());
  const excludedSet = $derived(
    new Set(Object.keys(excludedFragIds).filter((k) => excludedFragIds[k])),
  );
  const pageProv = $derived(
    readPageProvenance(browser.page?.url === url ? browser.page : null),
  );
  const handoffPreview = $derived(
    buildHandoffFragmentPreview({
      activePageUrl: effectiveSelectionUrl || url,
      activePageTitle: (browser.page?.url === url ? browser.page?.title : '') || browser.activeTab?.title || url,
      selection: effectiveExcerpt.trim()
        ? { sourceUrl: effectiveSelectionUrl || url, text: effectiveExcerpt }
        : null,
      marks,
      excludedFragmentIds: excludedSet,
      includeMarks,
      includeFallbackPageText: includeLivePageFallback,
      humanQuestion: text,
      pageProvenance: pageProv,
    }),
  );

  // OT-23.17: Evaluate scoped live auth preflight on Live tabs (native webview
  // or owner-scoped streamed Chromium) before starting a reading task.
  async function runLiveAuthPreflight(tab: typeof browser.activeTab, currentUrl: string): Promise<AuthExpiryPreflight> {
    return evaluateLiveAuthPreflight({ tab, currentUrl, requestedUrl, wsId: ws.currentId });
  }

  $effect(() => {
    const tab = browser.activeTab;
    const curUrl = url;
    const _scope = scopeKey;
    if (!tab || tab.mode !== 'live' || !curUrl) { liveAuthCheck = null; return; }
    let canceled = false;
    void runLiveAuthPreflight(tab, curUrl).then((res) => {
      if (!canceled && url === curUrl && scopeKey === _scope) liveAuthCheck = res;
    });
    return () => { canceled = true; };
  });

  const authPreflight = $derived(
    resolveAskBarAuthPreflight({ tab: browser.activeTab, liveAuthCheck, requestedUrl, url, page: browser.page }),
  );

  function toggleFragment(id: string): void {
    excludedFragIds = { ...excludedFragIds, [id]: !excludedFragIds[id] };
  }

  // A mark just landed from this device — focus the bar and hint at it, so
  // the natural next step ("what is this?") is one keystroke away.
  let lastTick = browser.markTick;
  $effect(() => {
    const tick = browser.markTick;
    if (tick === lastTick) return;
    lastTick = tick;
    if (!hasTarget) return;
    justMarked = true;
    inputEl?.focus();
  });
  // Clear the hint once the user starts typing or moves to another page.
  let lastUrl: string | undefined;
  $effect(() => {
    if (lastUrl !== undefined && url !== lastUrl) {
      justMarked = false;
      excludedFragIds = {};
      includeLivePageFallback = false;
      liveAuthCheck = null;
      liveCapturedExcerpt = '';
      liveCapturedUrl = '';
    }
    lastUrl = url;
    if (text !== '') justMarked = false;
  });

  const placeholder = $derived(
    askBarPlaceholder({
      hasTarget,
      unboundHint,
      url,
      draftMode,
      justMarked,
      draftTitle: effectiveDraftTarget?.title,
      excerptPreview,
      live,
    }),
  );

  async function send(): Promise<void> {
    const resolvedDraftTarget =
      typeof resolveEffectiveDraftTarget === 'function' && typeof isTargetInScope === 'function'
        ? resolveEffectiveDraftTarget(
            typeof pinnedTarget !== 'undefined' ? pinnedTarget : null,
            typeof draftTarget !== 'undefined' ? draftTarget : null,
            typeof sessionId !== 'undefined' ? sessionId : null,
            typeof activeWsId !== 'undefined' ? activeWsId : null,
            typeof onattachdraft === 'function',
          )
        : effectiveDraftTarget;
    const activeDraftTarget = resolvedDraftTarget ?? (draftMode ? effectiveDraftTarget : null);
    const inDraftMode = !!activeDraftTarget && typeof onattachdraft === 'function';
    const readyToSend = inDraftMode
      ? !!url && !sending
      : canSend;
    if (!readyToSend) return;
    if (inDraftMode && activeDraftTarget && onattachdraft) {
      // Bind exact target thread + workspace + displayed final URL + excerpt synchronously before any await.
      const capturedTarget = { ...activeDraftTarget };
      const targetTab = browser.activeTab;
      const targetUrl = url;
      const targetTitle =
        (browser.page?.url === targetUrl ? browser.page?.title : '') || targetTab?.title || undefined;
      const excluded = typeof excludedFragIds !== 'undefined' ? excludedFragIds : {};
      const excludedIdsSet = new Set(Object.keys(excluded).filter((k) => excluded[k]));
      const pageProvVal = typeof readPageProvenance === 'function'
        ? readPageProvenance(browser.page?.url === targetUrl ? browser.page : null)
        : null;
      const q = text.trim();
      const wantLiveFallback = typeof includeLivePageFallback !== 'undefined' && includeLivePageFallback;
      let activeExcerpt = (typeof selectedExcerpt === 'string' && selectedExcerpt.trim())
        ? selectedExcerpt.trim()
        : (typeof liveCapturedExcerpt === 'string' ? liveCapturedExcerpt.trim() : '');
      let activeExcerptUrl = (typeof selectedExcerpt === 'string' && selectedExcerpt.trim())
        ? ((typeof selectionSourceUrl === 'string' && selectionSourceUrl) || targetUrl)
        : ((typeof liveCapturedUrl === 'string' && liveCapturedUrl) || targetUrl);
      let activePageUrl = (targetTab?.mode === 'live' && !selectedExcerpt?.trim() && typeof liveCapturedUrl === 'string' && /^https?:\/\//i.test(liveCapturedUrl))
        ? liveCapturedUrl
        : targetUrl;
      let activeTitle = targetTitle;
      sending = true;
      try {
        // OT-03.31: On a Live tab without an already-captured excerpt, read the
        // active live renderer's selection and URL BEFORE any body-text fallback.
        if (!activeExcerpt && targetTab?.mode === 'live') {
          const liveSel = typeof oncaptureliveselection === 'function'
            ? await oncaptureliveselection()
            : (typeof livePageSelection === 'function' ? await livePageSelection(targetTab) : null);
          if (liveSel?.text?.trim()) {
            activeExcerpt = liveSel.text.trim();
            if (liveSel.url && /^https?:\/\//i.test(liveSel.url)) {
              activeExcerptUrl = liveSel.url;
              activePageUrl = liveSel.url;
            }
            if (!activeTitle && liveSel.title) activeTitle = liveSel.title;
          }
        }
        // OT-23.17: Refresh live auth preflight BEFORE attaching on a Live tab
        // (supports both native webviews and streamed Chromium remote tabs with
        // unchanged URL and no selected text).
        let freshLiveText: string | undefined;
        if (targetTab?.mode === 'live') {
          if (typeof runLiveAuthPreflight === 'function') {
            const pre = await runLiveAuthPreflight(targetTab, activePageUrl);
            if (typeof liveAuthCheck !== 'undefined') liveAuthCheck = pre;
            if (pre.expired) {
              toasts.warn('Session may have expired', pre.reason);
            }
          }
          if (typeof livePageText === 'function') {
            freshLiveText = await livePageText(targetTab);
          }
        }
        let payload: BrowserAskDraftPayload;
        if (typeof buildThreadDraftHandoff === 'function') {
          // OT-23.01 / OT-23.14 / OT-23.15 / OT-23.16: Single authoritative
          // bounded-fragment handoff carrying provenance, separating human notes
          // outside the untrusted fence, and never silently dumping visible page
          // text when the user excluded marks.
          const handoff = buildThreadDraftHandoff({
            activePageUrl,
            activePageTitle: activeTitle,
            selection: activeExcerpt
              ? { sourceUrl: activeExcerptUrl || activePageUrl, text: activeExcerpt }
              : null,
            marks,
            excludedFragmentIds: excludedIdsSet,
            includeMarks,
            includeFallbackPageText: !activeExcerpt && wantLiveFallback,
            fallbackPageText: !activeExcerpt && wantLiveFallback ? freshLiveText : undefined,
            humanQuestion: q,
            pageProvenance: pageProvVal,
          });
          payload = {
            targetThreadId: capturedTarget.threadId,
            targetWorkspaceId: capturedTarget.workspaceId,
            url: handoff.url,
            title: handoff.title,
            question: handoff.question,
            ...(handoff.excerpt ? { excerpt: handoff.excerpt } : {}),
            marks: handoff.marks,
          };
        } else {
          // Minimal fallback when `send()` is invoked in isolation by unit tests
          // without importing `buildThreadDraftHandoff`.
          const rawExcerpt = !excluded['selection'] ? activeExcerpt : '';
          payload = {
            targetThreadId: capturedTarget.threadId,
            targetWorkspaceId: capturedTarget.workspaceId,
            url: activePageUrl,
            title: activeTitle,
            question: q,
            ...(rawExcerpt ? { excerpt: rawExcerpt } : {}),
            marks: includeMarks
              ? marks
                  .slice(-20)
                  .filter((m) => !excluded[`mark:${m.id}`])
                  .map((m) => ({ id: m.id, selector: m.selector, excerpt: m.excerpt || m.text, text: m.text, comment: m.comment }))
              : [],
          };
        }
        if (typeof assertDraftPayloadInScope === 'function' && typeof activeWsId !== 'undefined'
          && !assertDraftPayloadInScope(payload, activeWsId)) return;
        const ok = onattachdraft(payload);
        if (ok) {
          if (text.trim() === q) {
            text = '';
            if (inputEl) inputEl.style.height = 'auto';
          }
          pinnedTarget = null;
          justMarked = false;
          if (typeof liveCapturedExcerpt === 'string') liveCapturedExcerpt = '';
          if (typeof liveCapturedUrl === 'string') liveCapturedUrl = '';
          onclearselection?.();
          toasts.info('Added to draft', capturedTarget.title);
        }
      } catch (e) {
        toastError('Couldn’t attach browser context to draft', e);
      } finally {
        sending = false;
      }
      return;
    }

    if (!sessionId) return;
    const targetSessionId = sessionId;
    const targetSessionTitle = session?.title ?? undefined;
    const targetTab = browser.activeTab;
    const targetUrl = url;
    const q = text.trim();
    const ids = includeMarks
      ? marks
          .slice(-20)
          .filter((a) => !excludedFragIds[`mark:${a.id}`])
          .map((a) => a.id)
      : [];
    sending = true;
    try {
      // OT-23.17: Check live authentication preflight (both native webviews and
      // owner-scoped streamed Chromium) BEFORE submitting the reading task.
      if (targetTab?.mode === 'live' && typeof runLiveAuthPreflight === 'function') {
        const pre = await runLiveAuthPreflight(targetTab, targetUrl);
        liveAuthCheck = pre;
        if (pre.expired) {
          toasts.warn('Session may have expired', pre.reason);
        }
      }
      // A live tab's visible text rides along (the agent can't fetch a logged-in page).
      const page_text = await livePageText(targetTab);
      await browser.ask({ session_id: targetSessionId, url: targetUrl, text: q, annotation_ids: ids, page_text });
      if (text.trim() === q) {
        text = '';
        if (inputEl) inputEl.style.height = 'auto';
      }
      justMarked = false;
      // The answer streams into the agent's terminal; when that isn't on
      // screen (collapsed dock, or the embedded bar) say where it went.
      if (!terminalVisible) toasts.success('Sent to the agent', targetSessionTitle);
    } catch (e) {
      toastError('Couldn’t ask the question', e);
    } finally {
      sending = false;
    }
  }

  function onkeydown(e: KeyboardEvent): void {
    // Enter while an IME composes confirms the candidate, never sends (keyCode 229: WebKit).
    if (e.key === 'Enter' && !e.shiftKey && !e.isComposing && e.keyCode !== 229) {
      e.preventDefault();
      void send();
    }
  }

  // Grow with content up to a few lines; the terminal above keeps the rest.
  function autosize(): void {
    if (!inputEl) return;
    inputEl.style.height = 'auto';
    inputEl.style.height = `${Math.min(inputEl.scrollHeight, 120)}px`;
  }
  function onInputChange(): void {
    autosize();
    if (browser.activeTab?.mode === 'live' && !effectiveExcerpt.trim()) {
      void captureLiveSelectionNow();
    }
  }
</script>

<div class="askbar-wrap" class:disabled={!hasTarget} data-testid="browser-askbar" data-mode={draftMode ? 'draft' : 'session'}>
  {#if url && authPreflight.expired && !showPreview}
    <div class="askbar-auth-banner" data-testid="askbar-auth-expiry">
      <Icon name="warning" size={12} />
      <span>{authPreflight.reason} {authPreflight.actionHint}</span>
    </div>
  {/if}
  {#if showPreview && url}
    <LazyMount
      lazy={HandoffPreviewPanel}
      what="handoff preview"
      quiet
      props={{
        preview: handoffPreview,
        authPreflight,
        ontogglefragment: toggleFragment,
        onclose: () => (showPreview = false),
      }}
    />
  {/if}
  {#if draftMode && effectiveDraftTarget && (pinnedTarget || excerptPreview)}
    <div class="askbar-meta" data-testid="browser-ask-draft-meta">
      <span class="askbar-target ellipsis" dir="auto" title={`Attaches to “${effectiveDraftTarget.title}” as a draft (does not send)`}>
        Draft for “{effectiveDraftTarget.title}”
      </span>
      {#if excerptPreview}
        <span class="askbar-excerpt ellipsis" dir="auto" title={excerptPreview}>“{excerptPreview}”</span>
      {/if}
      {#if pinnedTarget && ((draftTarget && pinnedTarget.threadId !== draftTarget.threadId) || !!sessionId)}
        <button type="button" class="askbar-reset" data-testid="browser-ask-retarget" onclick={() => (pinnedTarget = null)}>Switch to focused</button>
      {/if}
      {#if pinnedTarget}
        <button type="button" class="askbar-reset" data-testid="browser-ask-cancel-pin" onclick={cancelPinnedDraft}>Cancel</button>
      {/if}
    </div>
  {/if}
  <div class="askbar">
    <textarea dir="auto"
      bind:this={inputEl}
      bind:value={text}
      rows="1"
      {placeholder}
      disabled={!hasTarget || !url}
      onfocus={() => void captureLiveSelectionNow()}
      onkeydown={onkeydown}
      oninput={onInputChange}
      aria-label={draftMode ? 'Attach browser context to thread draft' : 'Ask the agent about this page'}
    ></textarea>
    {#if url}
    <button
      type="button"
      class="preview-btn"
      class:on={showPreview}
      aria-pressed={showPreview}
      onclick={() => { if (!showPreview) void captureLiveSelectionNow(); showPreview = !showPreview; }}
      title="Preview exact fragments and prompt separation before sending"
      data-testid="browser-ask-preview-btn"
    >
      <Icon name="eye" size={12} />
      <span>Preview</span>
    </button>
    <label class="marks-chip" class:off={!includeMarks || marks.length === 0} title={marks.length === 0 ? 'No marks on this page yet — use Mark passage to add one' : "Include this page's marks so the agent knows which elements you mean"}>
      <input type="checkbox" bind:checked={includeMarks} disabled={marks.length === 0} />
      <Icon name="target" size={12} />
      <span>{plural(marks.length, 'mark')}</span>
    </label>
    {/if}
    <button
      type="button"
      class="send"
      onclick={send}
      disabled={!canSend}
      title={draftMode ? 'Add to draft (⏎) — does not send' : 'Send to the agent (⏎)'}
      aria-label={draftMode ? 'Add to draft' : 'Send'}
      data-testid={draftMode ? 'browser-ask-attach-draft' : 'browser-ask-send'}
    >
      <Icon name={draftMode ? 'plus' : 'send'} size={13} />
    </button>
  </div>
</div>

<style>
  .askbar-wrap {
    display: flex;
    flex-direction: column;
    border-block-start: 1px solid var(--border);
    background: var(--surface);
  }
  .askbar-auth-banner {
    display: flex;
    align-items: center;
    gap: 6px;
    padding-block: 4px;
    padding-inline: 12px;
    background: var(--warning-soft);
    color: var(--warning);
    font-size: var(--fs-xs);
  }
  .preview-btn {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    block-size: 30px;
    padding-block: 0;
    padding-inline: 8px;
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    background: var(--bg);
    color: var(--text-dim);
    font: inherit;
    font-size: var(--fs-xs);
    cursor: pointer;
    white-space: nowrap;
  }
  .preview-btn:hover,
  .preview-btn.on {
    border-color: var(--accent-text);
    background: var(--accent-soft);
    color: var(--accent-text);
  }
  .askbar-meta {
    display: flex;
    align-items: center;
    gap: 8px;
    padding-block: 4px 0;
    padding-inline: 12px;
    font-size: var(--fs-xs);
    color: var(--text-dim);
    min-inline-size: 0;
  }
  .askbar-target {
    flex: none;
    max-inline-size: 45%;
    color: var(--accent-text);
    font-weight: 500;
  }
  .askbar-excerpt {
    flex: 1;
    min-inline-size: 0;
    color: var(--text-dim);
  }
  .askbar-reset {
    flex: none;
    border: 0;
    padding: 0;
    background: transparent;
    color: var(--accent-text);
    font: inherit;
    font-size: var(--fs-xs);
    cursor: pointer;
    text-decoration: underline;
  }
  .askbar {
    display: flex;
    align-items: flex-end;
    gap: 6px;
    padding-block: 6px;
    padding-inline: 12px;
  }
  textarea {
    flex: 1;
    min-block-size: 30px;
    max-block-size: 120px;
    resize: none;
    background: var(--bg);
    color: var(--text);
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    padding-block: 4px;
    padding-inline: 10px;
    font: inherit;
    font-size: var(--fs-m);
    line-height: 1.35;
  }
  textarea:focus {
    outline: none;
    border-color: var(--accent-text); box-shadow: 0 0 0 3px var(--accent-soft-strong)
  }
  textarea:disabled {
    opacity: var(--disabled-opacity);
  }
  .marks-chip {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    block-size: 30px;
    padding-block: 0;
    padding-inline: 8px;
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    font-size: var(--fs-xs);
    color: var(--accent-text);
    background: var(--accent-soft);
    cursor: pointer;
    white-space: nowrap;
    user-select: none;
  }
  .marks-chip.off {
    color: var(--text-dim);
    background: transparent;
  }
  /* The checkbox is visually hidden, so the chip carries its focus ring. */
  .marks-chip:focus-within {
    outline: 2px solid var(--accent-text);
    outline-offset: 1px;
  }
  .marks-chip input {
    position: absolute;
    opacity: 0;
    inline-size: 0;
    block-size: 0;
  }
  .send {
    display: flex;
    align-items: center;
    justify-content: center;
    inline-size: 30px;
    block-size: 30px;
    border-radius: var(--radius-s);
    border: 1px solid var(--accent-solid);
    background: var(--accent-solid);
    color: var(--accent-contrast);
    cursor: pointer;
  }
  .send:disabled {
    opacity: var(--disabled-opacity);
    cursor: not-allowed;
  }
  .send:focus-visible { outline: 2px solid var(--accent-text); outline-offset: 2px; }
  @media (pointer: coarse), (max-width: 640px) {
    .send { min-inline-size: 36px; min-block-size: 36px; }
  }
</style>
