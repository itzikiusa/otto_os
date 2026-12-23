<script lang="ts">
  // Rewrite tab — generate a suggested rewrite of the story, show a two-column
  // before/after diff vs the current source version, and allow publishing
  // back to Jira/Confluence.
  import { product } from '../../lib/stores/product.svelte';
  import { toastError } from '../../lib/toastError';
  import type { Poller } from '../../lib/poll';
  import { liveQuery } from '../../lib/live';
  import { syncPollerWithPageActive, usePageActive } from '../../lib/pageActive.svelte';
  const isPageActive = usePageActive();
  import { onStoryChange } from './storyReset.svelte';
  import { toasts } from '../../lib/toast.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import { renderMarkdown } from '../../lib/md';
  import DiffView from '../../lib/components/DiffView.svelte';
  import AgentByline from '../../lib/components/AgentByline.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import { loadErrorText } from '../../lib/loadError';
  import { publishReview } from './publishReviewStore.svelte';
  import PublishReviewDialog from './PublishReviewDialog.svelte';
  import { STALE_SUGGESTION, suggestionIsStale } from './publishReview';
  import { confirmer } from '../../lib/confirm.svelte';
  import { publishConflictMessage } from './publishConflict';
  import type { ProductStoryVersion } from './types';
  import { agentProviders, defaultAgentProvider, harnessLabel } from '../../lib/providers';

  // The rewrite/tests/inject run spawns an agent CLI session via the live
  // registry, so the provider must be a real registered agent (built-in or
  // custom like grok) — openai/gemini were never valid here.
  const PROVIDERS = $derived(agentProviders());

  // ── Local UI state ──────────────────────────────────────────────────────────
  let provider = $state<string>(defaultAgentProvider());
  let generating = $state(false);
  let publishing = $state(false);

  // Loaded version bodies
  let sourceVersion = $state<ProductStoryVersion | null>(null);
  let suggestedVersion = $state<ProductStoryVersion | null>(null);
  let loadingBodies = $state(false);

  // Diff view toggle
  let diffView = $state<'split' | 'source' | 'suggested'>('split');

  // ── Polling ──────────────────────────────────────────────────────────────────
  // Shared poll helper (lib/poll.ts): paused while hidden, never stacked,
  // aborted on stop. `pollTimer !== null` still means "polling" to the UI.
  let pollTimer = $state.raw<Poller | null>(null);
  let stopPauseSync: (() => void) | null = null;
  const POLL_INTERVAL_MS = 3000;
  const POLL_MAX_MS = 120_000;
  let pollStartedAt = 0;
  // Highest suggested version_no when we triggered a rewrite — to detect a NEW one appearing.
  let startVersionNo = 0;
  // Consecutive failed reads while waiting (same as PlanTab): after
  // POLL_FAIL_SHOWN the waiting state says why (with Check again), and a
  // timeout after failed reads blames the read — not the agent, which may
  // well have written the rewrite.
  const POLL_FAIL_SHOWN = 2;
  let pollFailures = $state(0);
  let lastPollError = $state<string | null>(null);

  function clearPoll(): void {
    stopPauseSync?.();
    stopPauseSync = null;
    if (pollTimer !== null) {
      pollTimer.stop();
      pollTimer = null;
    }
  }

  /** One poll read. Resolves `false` on a failed read so the poller backs
   *  off (lib/poll.ts) instead of hammering a daemon that is down. */
  async function pollVersions(): Promise<boolean> {
    // A `product_changed` nudge also lands here with no poll running: no
    // timeout and no failure count then.
    const polling = pollTimer !== null;
    if (polling && Date.now() - pollStartedAt > POLL_MAX_MS) {
      const cause = pollFailures > 0 ? lastPollError : null;
      clearPoll();
      if (cause) toasts.warn('Couldn’t check for the rewrite', cause);
      else toasts.warn('Rewrite timed out', 'No suggested version appeared within 2 minutes.');
      return true;
    }
    try {
      await product.loadVersions();
      pollFailures = 0;
      lastPollError = null;
      const suggested = latestSuggested();
      if (polling) {
        if (suggested && suggested.version_no > startVersionNo) {
          clearPoll();
          await loadVersionBodies(suggested);
        }
      } else if (suggested && (!suggestedVersion || suggested.version_no > suggestedVersion.version_no)) {
        await loadVersionBodies(suggested);
      }
      return true;
    } catch (e) {
      if (!polling) return true;
      pollFailures++;
      lastPollError = loadErrorText(e);
      return false;
    }
  }

  /** Stop waiting for the rewrite (neutral: the agent already started keeps
   *  running, and its suggested version still lands here when it's written). */
  function stopWaiting(): void {
    clearPoll();
    toasts.info('Stopped waiting for the rewrite', 'The agent already started keeps running — its suggested version appears here when it’s ready.');
  }

  function startPolling(): void {
    clearPoll();
    startVersionNo = latestSuggested()?.version_no ?? 0;
    pollStartedAt = Date.now();
    pollFailures = 0;
    lastPollError = null;
    // Immediate first poll, then interval.
    // Immediate first poll, then every POLL_INTERVAL_MS after each settles.
    // `product_changed` (onSectionChange, below) settles it; this chain is
    // a 15 s safety net while events flow, POLL_INTERVAL_MS while they cannot.
    pollTimer = liveQuery({ run: () => pollVersions(), on: [], fallbackMs: POLL_INTERVAL_MS, safetyMs: 15_000, jitter: 0 });
    stopPauseSync = syncPollerWithPageActive(pollTimer, isPageActive);
  }

  // Clear on unmount or story change — depends on the story id only
  // (storyReset.svelte.ts).
  onStoryChange(() => product.selectedId, (sid) => {
    // Reset local state when story changes.
    sourceVersion = null;
    suggestedVersion = null;
    clearPoll();
    // Kick off initial load if we have a story.
    if (sid) {
      void initialLoad();
    }
  }, clearPoll);

  // Subscribe to `product_changed { section: 'rewrite' }` WS events.
  $effect(() => {
    const off = product.onSectionChange('rewrite', (_status: string) => {
      void pollVersions(); // final refresh — clears poll if version appeared
    });
    return off;
  });

  // ── Derived ─────────────────────────────────────────────────────────────────
  const story = $derived(product.detail?.story ?? null);
  const source = $derived(product.detail?.source ?? null);

  function latestSuggested(): ProductStoryVersion | null {
    const all = product.versions;
    // Find the most recent 'suggested' kind (highest version_no).
    let best: ProductStoryVersion | null = null;
    for (const v of all) {
      if (v.kind === 'suggested') {
        if (!best || v.version_no > best.version_no) best = v;
      }
    }
    return best;
  }

  /** A failed first load — inline with Retry, never as "no suggestion yet". */
  let loadError = $state<string | null>(null);

  async function initialLoad(): Promise<void> {
    const owned = product.captureSelection();
    try {
      await product.loadVersions();
      if (!owned()) return;
      loadError = null;
      const suggested = latestSuggested();
      if (suggested) {
        await loadVersionBodies(suggested);
      }
    } catch (e) {
      if (owned()) loadError = loadErrorText(e);
    }
  }

  /** Something changed elsewhere: a newer suggestion, or the source it is
   *  compared with. While waiting for a rewrite the poll reads anyway. */
  async function syncVersions(): Promise<void> {
    if (pollTimer !== null) { await pollVersions(); return; }
    await product.loadVersions();
    const suggested = latestSuggested();
    if (suggested && (suggested.id !== suggestedVersion?.id || (source && source.id !== sourceVersion?.id))) {
      await loadVersionBodies(suggested, true);
    }
  }
  $effect(() => product.onSync(syncVersions));

  /** Bumped per body load: only the newest load (for the still-selected
   *  story) may assign — a slow load for A never lands on B's page, and an
   *  older poll can't replace a newer suggestion. */
  let bodySeq = 0;

  async function loadVersionBodies(suggested: ProductStoryVersion, quiet = false): Promise<void> {
    const seq = ++bodySeq;
    const owned = product.captureSelection();
    const current = () => seq === bodySeq && owned();
    const src = source;
    if (!quiet) loadingBodies = true;
    try {
      // Load suggested body (full).
      const fullSuggested = await product.getVersion(suggested.id);
      if (!current()) return;
      suggestedVersion = fullSuggested;

      // Load source body — use the current source from detail, or fetch by id.
      if (src) {
        const fullSource = await product.getVersion(src.id);
        if (!current()) return;
        sourceVersion = fullSource;
      }
    } catch (e) {
      if (!current() || quiet) return;
      if (suggestedVersion) toastError('Couldn’t load version bodies', e);
      else loadError = loadErrorText(e);
    } finally {
      if (seq === bodySeq) loadingBodies = false;
    }
  }

  // ── Actions ──────────────────────────────────────────────────────────────────

  async function generate(): Promise<void> {
    if (generating) return;
    generating = true;
    try {
      await product.rewrite({ provider: provider || null });
      toasts.info('Rewrite triggered', 'Waiting for suggested version to appear…');
      startPolling();
    } catch (e) {
      toastError('Couldn’t start the rewrite', e);
    } finally {
      generating = false;
    }
  }

  // The live target of a publish, named everywhere it's offered or confirmed.
  const isJira = $derived(story?.source_kind === 'jira');
  const targetShort = $derived(isJira ? (story?.source_key ?? 'the issue') : 'the Confluence page');
  const targetLabel = $derived(
    isJira ? `Jira ${story?.source_key ?? ''} “${story?.title ?? ''}”` : `Confluence page “${story?.title ?? ''}”`,
  );
  const targetNoun = $derived(isJira ? 'description' : 'page body');
  // Written before the newest source version (e.g. the Jira edit a conflict
  // Refresh just pulled in): publishing it would replace that edit.
  const stale = $derived.by(() => suggestionIsStale(suggestedVersion, product.versions, source));

  async function publish(): Promise<void> {
    if (!suggestedVersion || publishing) return;
    // Publish exactly the version the user confirmed: a `product_changed`
    // poll can swap `suggestedVersion` to n+1 while the dialog is open, and
    // the daemon publishes to the VERSION's own story — so pin both here.
    const v = suggestedVersion;
    const owned = product.captureSelection();
    if (v.story_id !== product.selectedId) {
      toasts.warn('Not published', 'This suggestion belongs to another story — reopen Rewrite and try again.');
      return;
    }
    // WHERE (site + issue/page) and the FULL text sent — not its first lines.
    const ok = await publishReview.ask({
      owner: 'rewrite',
      verb: `Overwrite ${targetShort}`,
      title: `Overwrite ${targetShort}?`,
      where: targetLabel,
      url: story?.url,
      what: v.body_md ?? '',
      who: 'Everyone who can see it; Jira/Confluence notify its watchers.',
      note: suggestionIsStale(v, product.versions, source)
        ? `${STALE_SUGGESTION}. Publishing suggested v${v.version_no} replaces the current ${targetNoun} of ${targetShort}, including any change made there after this suggestion was written.`
        : null,
      danger: true,
    });
    if (!ok) return;
    if (!owned() || v.story_id !== product.selectedId) {
      toasts.warn('Not published', 'The story changed while the confirmation was open.');
      return;
    }
    publishing = true;
    let conflict: string | null = null;
    try {
      await product.publishVersion(v.id);
      toasts.success('Published', 'Suggested version published back to source.');
    } catch (e) {
      conflict = publishConflictMessage(e);
      if (!conflict) toastError('Couldn’t publish the rewrite', e);
    } finally {
      publishing = false;
    }
    // Edited in Jira/Confluence since the last sync: offer the refresh that
    // makes the new text the base, instead of a raw error.
    if (conflict && (await confirmer.ask(conflict, { title: 'Changed since the last sync', confirmLabel: 'Refresh', danger: false })) && owned()) {
      try {
        await product.refresh();
        if (owned()) await initialLoad();
      } catch (e) {
        toastError('Couldn’t refresh the story', e);
      }
    }
  }

  // Rendered markdown for the two panes.
  const renderedSource = $derived(
    sourceVersion?.body_md ? renderMarkdown(sourceVersion.body_md) : ''
  );
  const renderedSuggested = $derived(
    suggestedVersion?.body_md ? renderMarkdown(suggestedVersion.body_md) : ''
  );
</script>

<!-- One ALWAYS-mounted live region for progress-check failures: a region
     inserted together with its text is silent in VoiceOver/WebKit
     (accessibility-responsive-4-09). The visible note below is not a region. -->
<span class="sr-only" role="status">{pollTimer !== null && pollFailures >= POLL_FAIL_SHOWN && lastPollError ? `Couldn’t check progress: ${lastPollError}` : ''}</span>

{#if !story}
  <div class="muted">No story selected.</div>
{:else}
  <div class="rewrite-tab">

    <!-- ── Generate panel ───────────────────────────────────────────────────── -->
    <section class="rw-card gen-panel">
      <div class="gen-row">
        <div class="provider-wrap">
          <label class="field-label" for="rw-provider-sel">Provider</label>
          <select
            id="rw-provider-sel"
            class="input rw-sel"
            bind:value={provider}
            disabled={generating}
          >
            {#each PROVIDERS as p (p)}
              <option value={p}>{harnessLabel(p)}</option>
            {/each}
          </select>
        </div>

        <button
          class="btn primary"
          onclick={generate}
          disabled={generating || pollTimer !== null}
        >
          {#if generating}
            Triggering…
          {:else if pollTimer !== null}
            Polling for result…
          {:else}
            Generate suggested rewrite
          {/if}
        </button>

        {#if pollTimer !== null}
          <button class="btn" onclick={stopWaiting} title="Stop waiting for the rewrite (the agent already started keeps running)">
            <Icon name="x" size={12} /> Stop waiting
          </button>
          <span class="polling-indicator">checking every 3s…</span>
          {#if pollFailures >= POLL_FAIL_SHOWN && lastPollError}
            <span class="poll-error">Couldn’t check progress: {lastPollError}</span>
            <button class="btn small" onclick={() => pollTimer?.now()}>Check again</button>
          {/if}
        {/if}
      </div>
    </section>

    <!-- ── Suggested version display ────────────────────────────────────────── -->
    <!-- A failed refresh keeps the shown rewrite with a stale bar (LoadState). -->
    <LoadState what="the suggested rewrite" loading={loadingBodies} error={loadError} empty={!suggestedVersion} onretry={() => void initialLoad()}>
      {#snippet emptyView()}
        <div class="muted">No suggested version yet. Click "Generate suggested rewrite" above.</div>
      {/snippet}
      {#if suggestedVersion}
        <!-- Version metadata -->
        <section class="rw-card version-meta">
          <div class="vm-row">
            <div class="vm-info">
              <span class="vm-label">Suggested v{suggestedVersion.version_no}</span>
              <!-- Agent-written draft: attributed, and only reaches the source
                   when a person overwrites it below. -->
              <AgentByline at={suggestedVersion.created_at} testid="rewrite-byline" />
              {#if stale}<span class="vm-stale" data-testid="rewrite-stale">{STALE_SUGGESTION}</span>{/if}
            </div>
            {#if suggestedVersion.change_notes}
              <div class="change-notes">
                <span class="cn-label">Change notes:</span>
                <span class="cn-body">{suggestedVersion.change_notes}</span>
              </div>
            {/if}
          </div>
        </section>

        <!-- Diff view toggle -->
        <div class="view-toggle-row">
          <span class="field-label">View</span>
          <div class="segmented" role="group" aria-label="Diff view">
            <button class:active={diffView === 'split'} aria-pressed={diffView === 'split'} onclick={() => (diffView = 'split')}>Word diff</button>
            <button class:active={diffView === 'source'} aria-pressed={diffView === 'source'} onclick={() => (diffView = 'source')}>Source only</button>
            <button class:active={diffView === 'suggested'} aria-pressed={diffView === 'suggested'} onclick={() => (diffView = 'suggested')}>Suggested only</button>
          </div>
        </div>

        <!-- Word-level diff using the shared DiffView component (T3) -->
        {#if diffView === 'split'}
          <div class="diff-wrap rw-card">
            <div class="pane-header diff-pane-header">
              <span class="pane-label source-label">Source{sourceVersion ? ` v${sourceVersion.version_no}` : ''}</span>
              <span class="pane-label suggested-label">Suggested v{suggestedVersion.version_no}</span>
            </div>
            <DiffView
              before={sourceVersion?.body_md ?? ''}
              after={suggestedVersion?.body_md ?? ''}
              mode="split"
              contextLines={4}
            />
          </div>
        {:else if diffView === 'source'}
          <div class="single-pane rw-card">
            <div class="pane-header">
              <span class="pane-label source-label">Source</span>
              {#if sourceVersion}
                <span class="pane-meta">v{sourceVersion.version_no}</span>
              {/if}
            </div>
            <div class="md-body">
              {#if renderedSource}
                {@html renderedSource}
              {:else}
                <span class="muted">No source content.</span>
              {/if}
            </div>
          </div>
        {:else}
          <div class="single-pane rw-card">
            <div class="pane-header">
              <span class="pane-label suggested-label">Suggested</span>
              <span class="pane-meta">v{suggestedVersion.version_no}</span>
            </div>
            <div class="md-body">
              {#if renderedSuggested}
                {@html renderedSuggested}
              {:else}
                <span class="muted">No suggested content.</span>
              {/if}
            </div>
          </div>
        {/if}

        <!-- Publish sits AFTER the diff: review what changes first, then
             overwrite. The button names the live target; publish() confirms. -->
        {#if story && story.source_kind !== 'draft'}
          <section class="rw-card rw-publish" data-testid="rw-publish">
            <p class="rw-publish-text">
              Publishing replaces the live {targetNoun} of <strong>{targetLabel}</strong> with suggested
              v{suggestedVersion.version_no}, for everyone who can see it.
              {#if sourceVersion}Otto keeps the current text as source v{sourceVersion.version_no}.{/if}
            </p>
            <button class="btn danger" onclick={publish} disabled={publishing} data-testid="rw-publish-btn">
              {publishing ? 'Publishing…' : `Overwrite ${targetShort}…`}
            </button>
          </section>
        {/if}
      {/if}
    </LoadState>
  </div>
  <PublishReviewDialog owner="rewrite" />
{/if}

<style>
  .muted {
    padding: 24px 0;
    font-size: var(--fs-m);
    color: var(--text-dim);
    font-style: italic;
  }
  .rewrite-tab {
    display: flex;
    flex-direction: column;
    gap: 12px;
    max-width: min(1100px, 92vw);
    width: 100%;
  }

  /* ── Card ────────────────────────────────────────────────────── */
  .rw-card {
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    padding: 12px 14px;
    background: var(--surface);
  }

  /* ── Generate panel ──────────────────────────────────────────── */
  .gen-row {
    display: flex;
    align-items: center;
    gap: 12px;
    flex-wrap: wrap;
  }
  .provider-wrap {
    display: flex;
    align-items: center;
    gap: 6px;
  }
  .field-label {
    font-size: var(--fs-xs);
    font-weight: 600;
    text-transform: uppercase;
    letter-spacing: .06em;
    color: var(--text-dim);
    white-space: nowrap;
  }
  .rw-sel {
    width: auto;
    font-size: var(--fs-s);
  }
  .poll-error { font-size: var(--fs-xs); color: var(--warning); overflow-wrap: anywhere; }
  .polling-indicator {
    font-size: var(--fs-xs);
    color: var(--text-dim);
    font-style: italic;
  }

  /* ── Version metadata card ───────────────────────────────────── */
  .vm-row {
    display: flex;
    align-items: flex-start;
    gap: 12px;
    flex-wrap: wrap;
  }
  .vm-info {
    display: flex;
    flex-direction: column;
    gap: 2px;
    min-width: 120px;
  }
  .vm-label {
    font-size: var(--fs-m);
    font-weight: 600;
    color: var(--text);
  }
  .change-notes {
    flex: 1;
    display: flex;
    flex-direction: column;
    gap: 2px;
    min-width: 200px;
  }
  .cn-label {
    font-size: var(--fs-xs);
    font-weight: 600;
    text-transform: uppercase;
    letter-spacing: .06em;
    color: var(--text-dim);
  }
  .cn-body {
    font-size: var(--fs-m);
    color: var(--text);
    line-height: 1.5;
    font-style: italic;
  }

  /* ── Publish (below the diff) ────────────────────────────────── */
  .vm-stale {
    font-size: var(--fs-s);
    color: var(--warning);
  }
  .rw-publish {
    display: flex;
    align-items: center;
    gap: 12px;
    flex-wrap: wrap;
    padding: 12px 14px;
  }
  .rw-publish-text {
    flex: 1;
    min-width: 220px;
    margin: 0;
    font-size: var(--fs-s);
    line-height: 1.5;
    color: var(--text-dim);
  }

  /* ── View toggle row ─────────────────────────────────────────── */
  .view-toggle-row {
    display: flex;
    align-items: center;
    gap: 10px;
  }
  /* ── DiffView wrapper (split word-diff view, T3) ────────────── */
  .diff-wrap {
    padding: 0;
    overflow: hidden;
    min-height: 300px;
  }
  .diff-pane-header {
    display: flex;
    align-items: center;
    justify-content: space-between;
    padding: 8px 14px 6px;
    border-bottom: 1px solid var(--border);
    background: var(--surface);
  }
  .pane-header {
    display: flex;
    align-items: center;
    gap: 8px;
    padding: 8px 12px 6px;
    border-bottom: 1px solid var(--border);
    background: var(--surface);
    flex-shrink: 0;
  }
  .pane-label {
    font-size: var(--fs-xs);
    font-weight: 600;
    text-transform: uppercase;
    letter-spacing: .06em;
    padding: 2px 8px;
    border-radius: 999px;
  }
  .source-label {
    background: color-mix(in srgb, var(--text-dim) 15%, transparent);
    color: var(--text-dim);
  }
  /* Suggested is agent-written, not "selected": neutral, marked by its label. */
  .suggested-label {
    background: var(--surface-2);
    color: var(--text);
    border: 1px solid var(--border);
  }
  .pane-meta {
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }

  /* ── Single pane ─────────────────────────────────────────────── */
  .single-pane {
    display: flex;
    flex-direction: column;
    gap: 0;
    padding: 0;
    overflow: hidden;
  }
  .single-pane .pane-header {
    border-bottom: 1px solid var(--border);
    padding: 8px 14px 6px;
  }
  .single-pane .md-body {
    padding: 14px 16px;
  }
</style>
