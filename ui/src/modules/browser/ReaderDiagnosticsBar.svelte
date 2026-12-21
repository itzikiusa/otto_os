<script lang="ts">
  import { formatDateTime } from '../../lib/intlCache';
  import { plural } from '../../lib/plural';
  import { copyWithToast } from '../../lib/clipboard';
  import { api } from '../../lib/api/client';
  import { toastError } from '../../lib/toastError';
  import { ws } from '../../lib/stores/workspace.svelte';
  import { browser } from '../../lib/stores/browser.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import Notice from '../../lib/components/Notice.svelte';
  import {
    createOneOffRefreshPreview,
    resolvePageDiagnostics,
    type ExtendedBrowserPage,
    type OneOffRefreshPreview,
  } from './readerDiagnostics';
  import { checkLoginExpiryPreflight } from './handoffPreview';
  import { READER_SCALE_MAX, READER_SCALE_MIN, READER_SCALE_STEP } from './readerScale';
  import type { BrowserPage } from '../../lib/api/types';

  let {
    page,
    requestedUrl = '',
    fromLocalCache = false,
    readerScale = 100,
    onscalechange,
  }: {
    page: BrowserPage;
    requestedUrl?: string;
    fromLocalCache?: boolean;
    readerScale: number;
    onscalechange: (nextScale: number) => void;
  } = $props();

  type PanelKey = 'omitted' | 'js' | 'embeds' | 'failed' | 'refresh';
  let openPanel = $state<PanelKey | null>(null);
  let peeking = $state(false);
  let oneOffPreview = $state.raw<OneOffRefreshPreview | null>(null);
  let lastPageUrl = '';

  // Strictly reset per-page diagnostic drawers and one-off preview on URL switch.
  $effect(() => {
    const url = page.url;
    if (lastPageUrl && lastPageUrl !== url) {
      openPanel = null;
      oneOffPreview = null;
    }
    lastPageUrl = url;
  });

  const diag = $derived(
    resolvePageDiagnostics(page, {
      requestedUrl: requestedUrl || page.url,
      fromLocalCache,
    }),
  );

  const authStatus = $derived.by(() => {
    const ext = page as ExtendedBrowserPage;
    if (ext.auth_status && ext.auth_status.source_url === page.url) {
      return {
        expired: ext.auth_status.expired,
        severity: ext.auth_status.severity,
        reason: ext.auth_status.reason,
        actionHint: ext.auth_status.action_hint,
      };
    }
    const res = checkLoginExpiryPreflight({
      requestedUrl: requestedUrl || page.url,
      finalUrl: page.url,
      pageTitle: page.title,
      pageText: page.markdown,
      hasPasswordInput: /type\s*=\s*["']password["']/i.test(page.html || ''),
    });
    return {
      expired: res.expired,
      severity: res.severity,
      reason: res.reason,
      actionHint: res.actionHint,
    };
  });

  function togglePanel(key: PanelKey): void {
    openPanel = openPanel === key ? null : key;
  }

  function formatStamp(iso: string): string {
    const d = new Date(iso);
    if (Number.isNaN(d.getTime())) return iso.slice(0, 16);
    return formatDateTime(iso);
  }

  async function peekLiveRefresh(): Promise<void> {
    if (peeking || !ws.currentId || !page.url) return;
    const savedPage = page;
    const savedUrl = savedPage.url;
    peeking = true;
    try {
      const freshPage = await api.get<BrowserPage>(
        `/workspaces/${encodeURIComponent(ws.currentId)}/browser/page?url=${encodeURIComponent(savedUrl)}&include_html=0&fresh=1&preserve_cache=1`,
      );
      if (page.url !== savedUrl) return;
      const preview = createOneOffRefreshPreview({
        savedPage,
        savedAnnotations: browser.annotations,
        freshPage,
      });
      if (preview) {
        oneOffPreview = preview;
        openPanel = 'refresh';
      }
    } catch (e) {
      toastError('Couldn’t peek at live refresh', e);
    } finally {
      peeking = false;
    }
  }
</script>

<div class="rd-wrap" data-testid="reader-diagnostics" data-source-url={page.url}>
  {#if authStatus.severity !== 'ok'}
    <Notice
      tone={authStatus.expired ? 'warn' : 'info'}
      title={authStatus.expired ? 'Login may have expired' : 'Session expiring soon'}
    >
      {authStatus.reason} {authStatus.actionHint}
    </Notice>
  {/if}

  {#if diag.redirect.redirected}
    <div class="rd-redirect" data-testid="reader-redirect-banner">
      <Icon name="external" size={12} />
      <span>
        {#if diag.redirect.crossDomain}
          Cross-domain redirect: <strong>{diag.redirect.requestedHost}</strong> → <strong>{diag.redirect.finalHost}</strong>
        {:else}
          Redirected to final destination
        {/if}
        <code class="rd-url" dir="ltr">{diag.redirect.finalUrl}</code>
      </span>
    </div>
  {/if}

  <div class="rd-bar">
    <div class="rd-meta">
      <span
        class="rd-cache"
        class:cached={diag.cacheStatus.fromCache}
        title={diag.cacheStatus.label}
        data-testid="reader-cache-status"
      >
        <Icon name="clock" size={12} />
        <span>
          {diag.cacheStatus.fromCache ? 'Cached' : 'Retrieved'} {formatStamp(diag.cacheStatus.lastSuccessfulAt)}
        </span>
      </span>

      <button
        type="button"
        class="rd-btn"
        disabled={peeking}
        onclick={() => void peekLiveRefresh()}
        title="Fetch a one-off live refresh without replacing saved research evidence"
        data-testid="reader-one-off-refresh"
      >
        <Icon name="refresh" size={12} />
        <span>{peeking ? 'Checking…' : 'Peek live'}</span>
      </button>

      {#if diag.omittedSections.length > 0}
        <button
          type="button"
          class="rd-btn"
          class:active={openPanel === 'omitted'}
          aria-expanded={openPanel === 'omitted'}
          onclick={() => togglePanel('omitted')}
          data-testid="reader-omitted-toggle"
        >
          <span>{plural(diag.omittedSections.length, 'omitted section')}</span>
        </button>
      {/if}

      {#if diag.jsRenderDiff.changed || !diag.jsRenderDiff.jsExecuted || diag.jsRenderDiff.baselineAvailable === false}
        <button
          type="button"
          class="rd-btn"
          class:warn={!diag.jsRenderDiff.jsExecuted || diag.jsRenderDiff.baselineAvailable === false}
          class:active={openPanel === 'js'}
          aria-expanded={openPanel === 'js'}
          onclick={() => togglePanel('js')}
          data-testid="reader-js-diff-toggle"
        >
          <span>
            {diag.jsRenderDiff.changed
              ? `JS +${diag.jsRenderDiff.addedLines}/-${diag.jsRenderDiff.removedLines}`
              : !diag.jsRenderDiff.jsExecuted
                ? 'No JS'
                : 'JS diff unavailable'}
          </span>
        </button>
      {/if}

      {#if diag.embeddedDocuments.length > 0}
        <button
          type="button"
          class="rd-btn warn"
          class:active={openPanel === 'embeds'}
          aria-expanded={openPanel === 'embeds'}
          onclick={() => togglePanel('embeds')}
          data-testid="reader-embeds-toggle"
        >
          <span>{plural(diag.embeddedDocuments.length, 'embedded doc')}</span>
        </button>
      {/if}

      {#if diag.partialLoad.partial}
        <button
          type="button"
          class="rd-btn danger"
          class:active={openPanel === 'failed'}
          aria-expanded={openPanel === 'failed'}
          onclick={() => togglePanel('failed')}
          data-testid="reader-partial-load-toggle"
        >
          <span>{plural(diag.partialLoad.failedCount, 'failed resource')}</span>
        </button>
      {/if}
    </div>

    <div class="rd-scale" role="group" aria-label="Reader text scale">
      <button
        type="button"
        class="icon-btn"
        aria-label="Decrease text size"
        title="Decrease text size"
        disabled={readerScale <= READER_SCALE_MIN}
        onclick={() => onscalechange(readerScale - READER_SCALE_STEP)}
      >
        <Icon name="minus" size={12} />
      </button>
      <span class="rd-scale-val" data-testid="reader-scale-value">{readerScale}%</span>
      <button
        type="button"
        class="icon-btn"
        aria-label="Increase text size"
        title="Increase text size"
        disabled={readerScale >= READER_SCALE_MAX}
        onclick={() => onscalechange(readerScale + READER_SCALE_STEP)}
      >
        <Icon name="plus" size={12} />
      </button>
    </div>
  </div>

  {#if openPanel === 'omitted'}
    <div class="rd-drawer" data-testid="reader-omitted-panel">
      <div class="rd-drawer-head">
        <strong>Sections omitted by Reader</strong>
        <span class="rd-dim">{page.url}</span>
      </div>
      <ul class="rd-list">
        {#each diag.omittedSections as sec (sec.tag)}
          <li>
            <span class="rd-item-title">{sec.label} ({sec.count} · {sec.charCount} chars)</span>
            <span class="rd-dim">{sec.reason}</span>
            {#if sec.sampleHeadings.length > 0}
              <span class="rd-dim">Samples: {sec.sampleHeadings.join(', ')}</span>
            {/if}
          </li>
        {/each}
      </ul>
    </div>
  {:else if openPanel === 'js'}
    <div class="rd-drawer" data-testid="reader-js-diff-panel">
      <div class="rd-drawer-head">
        <strong>JavaScript extraction check</strong>
        <span class="rd-dim">{diag.jsRenderDiff.jsExecuted ? 'JS ran' : 'Static fetch'}</span>
      </div>
      <p class="rd-copy">{diag.jsRenderDiff.summary}</p>
      {#if diag.jsRenderDiff.sampleAdditions.length > 0}
        <div class="rd-sub">Added after JS rendered:</div>
        <ul class="rd-list">
          {#each diag.jsRenderDiff.sampleAdditions as line, i (i)}
            <li class="rd-added">+ {line}</li>
          {/each}
        </ul>
      {/if}
      {#if diag.jsRenderDiff.dynamicSignals.length > 0}
        <div class="rd-sub">Detected signals:</div>
        <ul class="rd-list">
          {#each diag.jsRenderDiff.dynamicSignals as sig, i (i)}
            <li class="rd-dim">{sig}</li>
          {/each}
        </ul>
      {/if}
    </div>
  {:else if openPanel === 'embeds'}
    <div class="rd-drawer" data-testid="reader-embeds-panel">
      <div class="rd-drawer-head">
        <strong>Plain-text fallbacks for embedded documents</strong>
      </div>
      <ul class="rd-list">
        {#each diag.embeddedDocuments as doc, i (i)}
          <li class="rd-embed">
            <div class="rd-embed-head">
              <span class="rd-item-title">{doc.title} ({doc.mediaType || doc.tag})</span>
              <button
                type="button"
                class="rd-btn"
                onclick={() => void copyWithToast(doc.fallbackText, 'Plain-text fallback')}
              >
                Copy fallback
              </button>
            </div>
            <span class="rd-dim">{doc.reason}</span>
            <p class="rd-fallback" dir="auto">{doc.fallbackText}</p>
          </li>
        {/each}
      </ul>
    </div>
  {:else if openPanel === 'failed'}
    <div class="rd-drawer" data-testid="reader-partial-load-panel">
      <div class="rd-drawer-head">
        <strong>Resources that failed during partial load</strong>
      </div>
      <ul class="rd-list">
        {#each diag.partialLoad.resources as res, i (i)}
          <li>
            <code class="rd-url" dir="ltr">{res.url}</code>
            <span class="rd-dim">
              {res.resourceType}{res.status ? ` · HTTP ${res.status}` : ''} · {res.reason}
            </span>
          </li>
        {/each}
      </ul>
    </div>
  {:else if openPanel === 'refresh' && oneOffPreview && oneOffPreview.sourceUrl === page.url}
    <div class="rd-drawer" data-testid="reader-one-off-panel">
      <div class="rd-drawer-head">
        <strong>One-off live refresh (saved evidence untouched)</strong>
        <button
          type="button"
          class="icon-btn"
          aria-label="Close live refresh preview"
          title="Close live refresh preview"
          onclick={() => (openPanel = null)}
        >
          <Icon name="x" size={12} />
        </button>
      </div>
      <p class="rd-copy">{oneOffPreview.summary}</p>
      <div class="rd-dim">
        Saved snapshot: {formatStamp(oneOffPreview.savedFetchedAt)} · Live check: {formatStamp(oneOffPreview.freshFetchedAt)}
      </div>
      {#if oneOffPreview.changedFromSaved}
        <pre class="rd-preview-text" dir="auto">{oneOffPreview.freshMarkdown.slice(0, 1200)}</pre>
      {/if}
    </div>
  {/if}
</div>

<style>
  .rd-wrap {
    max-inline-size: var(--read-col);
    margin-block: 0 12px;
    margin-inline: auto;
    display: flex;
    flex-direction: column;
    gap: 8px;
  }
  .rd-redirect {
    display: flex;
    align-items: center;
    gap: 6px;
    padding-block: 6px;
    padding-inline: 10px;
    border-radius: var(--radius-s);
    background: var(--info-soft);
    color: var(--info);
    font-size: var(--fs-xs);
    flex-wrap: wrap;
  }
  .rd-url {
    font-family: var(--font-mono);
    font-size: var(--fs-xs);
    overflow-wrap: anywhere;
  }
  .rd-bar {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
    flex-wrap: wrap;
    padding-block: 4px;
    padding-inline: 0;
    border-block-end: 1px solid var(--separator);
  }
  .rd-meta {
    display: flex;
    align-items: center;
    gap: 6px;
    flex-wrap: wrap;
    min-inline-size: 0;
  }
  .rd-cache {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .rd-cache.cached {
    color: var(--accent-text);
  }
  .rd-btn {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    padding-block: 2px;
    padding-inline: 8px;
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    background: var(--surface);
    color: var(--text);
    font: inherit;
    font-size: var(--fs-xs);
    cursor: pointer;
  }
  .rd-btn:hover:not(:disabled) {
    border-color: var(--accent-text);
    color: var(--accent-text);
  }
  .rd-btn:disabled {
    opacity: var(--disabled-opacity);
    cursor: not-allowed;
  }
  .rd-btn.active {
    background: var(--accent-soft);
    border-color: var(--accent-text);
    color: var(--accent-text);
  }
  .rd-btn.warn {
    background: var(--warning-soft);
    color: var(--warning);
  }
  .rd-btn.danger {
    background: var(--danger-soft);
    color: var(--danger);
  }
  .rd-scale {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    flex-shrink: 0;
  }
  .rd-scale-val {
    min-inline-size: 36px;
    text-align: center;
    font-size: var(--fs-xs);
    color: var(--text-dim);
    font-variant-numeric: tabular-nums;
  }
  .rd-drawer {
    padding-block: 8px;
    padding-inline: 10px;
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    background: var(--surface);
    display: flex;
    flex-direction: column;
    gap: 6px;
    font-size: var(--fs-s);
  }
  .rd-drawer-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
    flex-wrap: wrap;
  }
  .rd-drawer-head strong {
    font-weight: 600;
    color: var(--text);
  }
  .rd-copy {
    margin: 0;
    color: var(--text);
  }
  .rd-sub {
    font-size: var(--fs-xs);
    font-weight: 500;
    color: var(--text-dim);
  }
  .rd-dim {
    font-size: var(--fs-xs);
    color: var(--text-dim);
    overflow-wrap: anywhere;
  }
  .rd-list {
    margin: 0;
    padding-inline-start: 16px;
    display: flex;
    flex-direction: column;
    gap: 6px;
  }
  .rd-list li {
    display: flex;
    flex-direction: column;
    gap: 2px;
  }
  .rd-item-title {
    font-weight: 500;
    color: var(--text);
  }
  .rd-added {
    font-family: var(--font-mono);
    font-size: var(--fs-xs);
    color: var(--success);
  }
  .rd-embed-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
  }
  .rd-fallback {
    margin: 2px 0 0;
    padding-block: 6px;
    padding-inline: 8px;
    border-radius: var(--radius-s);
    background: var(--bg);
    border: 1px solid var(--separator);
    font-size: var(--fs-xs);
    color: var(--text);
    white-space: pre-wrap;
  }
  .rd-preview-text {
    margin: 4px 0 0;
    padding-block: 8px;
    padding-inline: 10px;
    border-radius: var(--radius-s);
    background: var(--bg);
    border: 1px solid var(--separator);
    font-size: var(--fs-xs);
    max-block-size: 180px;
    overflow: auto;
    white-space: pre-wrap;
  }
</style>
