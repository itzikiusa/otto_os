<script lang="ts">
  import { untrack } from 'svelte';
  import { formatDateTime } from '../../lib/intlCache';
  // Drafted AI page summary panel: renders markdown safely via `renderNote`
  // (same sanitizer ReaderView uses) with Copy, Stop, Detach from navigation
  // (OT-23.25), and Close controls.
  import { announceShown, focusAppContent } from '../../lib/announce.svelte';
  import { isAbortError } from '../../lib/api/client';
  import { copyWithToast } from '../../lib/clipboard';
  import { newId } from '../../lib/id';
  import LoadState from '../../lib/components/LoadState.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import { renderNote } from '../../lib/render/markdown';
  import { browser } from '../../lib/stores/browser.svelte';
  import { rel } from '../../lib/stores/now.svelte';
  import { loadErrorText } from '../../lib/loadError';
  import {
    applyNavigationToSummary,
    createDetachedSummary,
    setSummaryDetached,
    settleDetachedSummary,
    type DetachedSummaryRecord,
  } from './detachedSummary';

  let {
    scopeKey = '',
    onnavigate,
  }: {
    /** Active `(workspaceId, userId)` scope key so switching users or
     *  workspaces clears any retained detached summary (OT-23.02 / OT-23.25). */
    scopeKey?: string;
    onnavigate?: (url: string) => void;
  } = $props();

  let detachedRecord = $state.raw<DetachedSummaryRecord | null>(null);
  let detachedCtl: AbortController | null = null;
  let lastScopeKey: string | undefined;

  function abortDetachedJob(): void {
    detachedCtl?.abort();
    detachedCtl = null;
  }

  // Drop and abort detached summaries on workspace OR user identity switch (OT-23.02).
  $effect(() => {
    const nextScope = scopeKey;
    if (lastScopeKey !== undefined && nextScope !== lastScopeKey) {
      untrack(() => {
        abortDetachedJob();
        detachedRecord = null;
      });
    }
    lastScopeKey = nextScope;
  });

  // Clean up any in-flight detached request on unmount.
  $effect(() => () => abortDetachedJob());

  // Track navigation relative to the detached record WITHOUT writing back when
  // `viewingDifferentPage` is unchanged (prevents Svelte effect loop — OT-23.25).
  $effect(() => {
    const activeUrl = browser.activeTab?.url ?? '';
    untrack(() => {
      const rec = detachedRecord;
      if (!rec) return;
      const next = applyNavigationToSummary(rec, activeUrl);
      if (next !== rec) detachedRecord = next;
    });
  });

  function attachDetachedRequest(
    record: DetachedSummaryRecord,
    ctl: AbortController,
    promise: Promise<{ summary: string; engine: string; degraded: boolean }>,
  ): void {
    abortDetachedJob();
    detachedCtl = ctl;
    const jobId = record.id;
    const jobUrl = record.sourceUrl;
    const jobScope = record.scopeKey ?? scopeKey;
    void promise
      .then((resp) => {
        if (detachedCtl !== ctl || ctl.signal.aborted) return;
        detachedCtl = null;
        if (scopeKey !== jobScope) return;
        detachedRecord = settleDetachedSummary(detachedRecord, jobId, {
          ok: true,
          summary: resp.summary,
          engine: resp.engine || 'the browser',
          degraded: resp.degraded,
          finishedAt: new Date().toISOString(),
          sourceUrl: jobUrl,
          scopeKey: jobScope,
        });
      })
      .catch((err) => {
        if (detachedCtl === ctl) detachedCtl = null;
        if (ctl.signal.aborted || isAbortError(err)) return;
        if (scopeKey !== jobScope) return;
        detachedRecord = settleDetachedSummary(detachedRecord, jobId, {
          ok: false,
          error: loadErrorText(err),
          finishedAt: new Date().toISOString(),
          sourceUrl: jobUrl,
          scopeKey: jobScope,
        });
      });
  }

  function startIndependentDetachedRequest(record: DetachedSummaryRecord): void {
    const ctl = new AbortController();
    attachDetachedRequest(record, ctl, browser.summarize(record.sourceUrl, ctl.signal));
  }

  const activeText = $derived(detachedRecord ? detachedRecord.summary : browser.summary);
  const detachedError = $derived(detachedRecord?.status === 'error' ? detachedRecord.error : '');
  const isRunning = $derived(
    detachedRecord ? detachedRecord.status === 'running' : browser.summarizing && !browser.summary,
  );
  const summaryHtml = $derived(
    activeText ? renderNote(activeText, { resolve: () => null, assetUrl: () => null }) : '',
  );
  const isDetached = $derived(!!detachedRecord?.detached);

  function toggleDetach(): void {
    const activeUrl = browser.page?.url || browser.activeTab?.url || '';
    const activeTitle = browser.page?.title || browser.activeTab?.title || activeUrl;
    if (detachedRecord) {
      const next = setSummaryDetached(detachedRecord, !detachedRecord.detached, activeUrl);
      if (!next?.detached) {
        abortDetachedJob();
        detachedRecord = null;
      } else {
        detachedRecord = next;
      }
      return;
    }
    if (!activeUrl) return;
    const wasRunning = browser.summarizing && !browser.summary;
    // OT-23.25: Transfer ownership of the ALREADY running summarize request
    // WITHOUT aborting it or starting a duplicate request.
    const transferred =
      wasRunning && typeof browser.detachActiveSummarize === 'function'
        ? browser.detachActiveSummarize()
        : null;
    const sourceUrl = transferred?.url || activeUrl;
    const record = createDetachedSummary({
      id: newId(),
      scopeKey: transferred?.scopeKey || scopeKey,
      sourceUrl,
      sourceTitle: sourceUrl === activeUrl ? activeTitle : sourceUrl,
      startedAt: browser.summaryAt || new Date().toISOString(),
      status: wasRunning ? 'running' : 'done',
      summary: browser.summary,
      engine: browser.summaryEngine || 'the browser',
      degraded: browser.summaryDegraded,
      detached: true,
    });
    detachedRecord = record;
    if (wasRunning) {
      if (transferred) {
        attachDetachedRequest(record, transferred.ctl, transferred.promise);
      } else {
        browser.stopSummarize();
        startIndependentDetachedRequest(record);
      }
    }
  }

  function retryDetachedSummary(): void {
    const failed = detachedRecord;
    if (failed?.status !== 'error' || (failed.scopeKey ?? '') !== scopeKey) return;
    const retry = createDetachedSummary({
      id: newId(),
      scopeKey,
      sourceUrl: failed.sourceUrl,
      sourceTitle: failed.sourceTitle,
      status: 'running',
      detached: true,
    });
    detachedRecord = retry;
    startIndependentDetachedRequest(retry);
  }

  function stop(): void {
    abortDetachedJob();
    if (detachedRecord) {
      detachedRecord = null;
    } else {
      browser.stopSummarize();
    }
  }

  function close(): void {
    abortDetachedJob();
    detachedRecord = null;
    browser.summary = '';
    void focusAppContent();
  }
</script>

{#if isRunning}
  <div class="summary" use:announceShown={'Summarizing this page…'} data-testid="browser-summary">
    <div class="summary-head">
      <span>Summary · drafted by Otto{isDetached ? ' · Detached' : ''}</span>
      <div class="head-actions">
        <button
          type="button"
          class="btn small"
          aria-pressed={isDetached}
          onclick={toggleDetach}
          title="Keep this summary open even if you navigate to another page"
          data-testid="summary-detach-btn"
        >
          <Icon name="pin" size={12} /> {isDetached ? 'Detached' : 'Detach'}
        </button>
      </div>
    </div>
    {#if detachedRecord}
      <p class="dim-line" data-testid="summary-detached-source">
        Source: <code dir="ltr">{detachedRecord.sourceUrl}</code>
        {#if detachedRecord.viewingDifferentPage} · You are browsing another page.{/if}
      </p>
    {/if}
    <p class="dim-line">Summarizing this page…</p>
    <div>
      <button type="button" class="btn small" onclick={stop}>
        <Icon name="stop" size={12} /> Stop
      </button>
    </div>
  </div>
{:else if detachedError}
  <div class="summary" data-testid="browser-summary">
    <div class="summary-head">
      <span>Summary · Detached · Failed</span>
      <div class="head-actions">
        <button
          type="button"
          class="icon-btn"
          onclick={close}
          aria-label="Close summary"
          title="Close summary"
        >
          <Icon name="x" size={12} />
        </button>
      </div>
    </div>
    {#if detachedRecord}
      <p class="dim-line" data-testid="summary-detached-source">
        Bound source: <strong>{detachedRecord.sourceTitle}</strong> (<code dir="ltr">{detachedRecord.sourceUrl}</code>)
      </p>
    {/if}
    <LoadState what="the summary" variant="compact" empty error={detachedError} onretry={retryDetachedSummary} />
  </div>
{:else if activeText}
  <div class="summary" data-testid="browser-summary">
    <div class="summary-head">
      <span>Summary · drafted by Otto{isDetached ? ' · Detached' : ''}</span>
      <div class="head-actions">
        <button
          type="button"
          class="btn small"
          aria-pressed={isDetached}
          onclick={toggleDetach}
          title="Keep this summary pinned when navigating to another page"
          data-testid="summary-detach-btn"
        >
          <Icon name="pin" size={12} /> {isDetached ? 'Detached' : 'Detach'}
        </button>
        {#if detachedRecord?.viewingDifferentPage && onnavigate}
          <button
            type="button"
            class="btn small"
            onclick={() => detachedRecord && onnavigate(detachedRecord.sourceUrl)}
          >
            Return to source
          </button>
        {/if}
        <button
          type="button"
          class="icon-btn"
          onclick={() => void copyWithToast(activeText, 'Summary')}
          aria-label="Copy summary"
          title="Copy summary"
        >
          <Icon name="copy" size={12} />
        </button>
        <button
          type="button"
          class="icon-btn"
          onclick={close}
          aria-label="Close summary"
          title="Close summary"
        >
          <Icon name="x" size={12} />
        </button>
      </div>
    </div>
    {#if detachedRecord}
      <p class="dim-line" data-testid="summary-detached-source">
        Bound source: <strong>{detachedRecord.sourceTitle}</strong> (<code dir="ltr">{detachedRecord.sourceUrl}</code>)
        {#if detachedRecord.viewingDifferentPage} · Detached from active navigation.{/if}
      </p>
    {/if}
    <p class="dim-line">
      {#if detachedRecord?.finishedAt || browser.summaryAt}
        {@const stamp = (detachedRecord?.finishedAt || browser.summaryAt) as string}
        <time datetime={stamp} title={formatDateTime(stamp)}>{rel(stamp)}</time> ·
      {/if}
      Fetched with {detachedRecord?.engine || browser.summaryEngine || 'the browser'}
      {#if detachedRecord ? detachedRecord.degraded : browser.summaryDegraded} · No JavaScript ran; dynamic content may be missing.{/if}
    </p>
    <!-- eslint-disable-next-line svelte/no-at-html-tags -->
    <div class="summary-body md-body">{@html summaryHtml}</div>
  </div>
{/if}

<style>
  .summary {
    margin: 10px 12px 0;
    padding: 10px 12px;
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    background: var(--surface);
    font-size: var(--fs-m);
  }
  .summary-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    color: var(--text-dim);
    font-size: var(--fs-xs);
    font-weight: 600;
    margin-bottom: 6px;
  }
  .head-actions {
    display: flex;
    align-items: center;
    gap: 4px;
  }
  .dim-line {
    margin: 0 0 6px;
    color: var(--text-dim);
    font-size: var(--fs-xs);
  }
  .summary-body {
    max-height: 30vh;
    overflow-y: auto;
    color: var(--text);
    line-height: 1.5;
  }
  .summary-body :global(> :first-child) {
    margin-top: 0;
  }
  .summary-body :global(> :last-child) {
    margin-bottom: 0;
  }
</style>
