<script lang="ts">
  // Rewrite tab — generate a suggested rewrite of the story, show a two-column
  // before/after diff vs the current source version, and allow publishing
  // back to Jira/Confluence.
  import { product } from '../../lib/stores/product.svelte';
  import { api } from '../../lib/api/client';
  import * as issues from '../../lib/api/issues';
  import { toastError } from '../../lib/toastError';
  import type { Poller } from '../../lib/poll';
  import { liveQuery } from '../../lib/live';
  import { syncPollerWithPageActive, usePageActive } from '../../lib/pageActive.svelte';
  const isPageActive = usePageActive();
  import { onStoryChange } from './storyReset.svelte';
  import { toasts } from '../../lib/toast.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import RewriteDiff from './RewriteDiff.svelte';
  import RewriteMergeReview from './RewriteMergeReview.svelte';
  import AgentByline from '../../lib/components/AgentByline.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import { loadErrorText } from '../../lib/loadError';
  import { publishReview } from './publishReviewStore.svelte';
  import PublishReviewDialog from './PublishReviewDialog.svelte';
  import { STALE_SUGGESTION, suggestionIsStale } from './publishReview';
  import { confirmer } from '../../lib/confirm.svelte';
  import {
    conflictSectionLabels,
    mergeRequiresManualReview,
    publishConflictMessage,
    type ConflictChoice,
    type StoryMergeResult,
  } from './publishConflict';
  import type { IssueFull, ProductStoryDetail, ProductStoryVersion } from './types';
  import { agentProviders, defaultAgentProvider } from '../../lib/providers';
  import StoryQualityPanel from './intelligence/StoryQualityPanel.svelte';
  import IssuePreflightPanel from './intelligence/IssuePreflightPanel.svelte';
  import { issueFieldValues } from './intelligence/issuePreflight';
  import type { LinkedStoryDoc, TransitionDescriptor } from './intelligence/types';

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
  let restoredRewriteMd = $state<string | null>(null);
  let loadingBodies = $state(false);

  // 3-way merge preview & explicit conflict resolution state (OT-32.02)
  let mergePreview = $state<StoryMergeResult | null>(null);
  let conflictChoices = $state<Record<string, ConflictChoice>>({});
  let loadingMergePreview = $state(false);

  // Live Jira preflight & linked sibling story data (OT-32.06, OT-32.07, OT-32.10, OT-32.11, OT-32.15, OT-32.25)
  let remoteIssueFull = $state<IssueFull | null>(null);
  let remoteTransitions = $state.raw<TransitionDescriptor[]>([]);
  let linkedStories = $state.raw<LinkedStoryDoc[]>([]);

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
    restoredRewriteMd = null;
    mergePreview = null;
    conflictChoices = {};
    remoteIssueFull = null;
    remoteTransitions = [];
    linkedStories = [];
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

  async function loadPreflightContext(owned: () => boolean): Promise<void> {
    const s = product.detail?.story ?? null;
    if (!s) return;
    // Load test runs & open questions so Rewrite never shows stale gaps on direct entry (OT-32.16, OT-32.25).
    const tasks: Promise<unknown>[] = [
      product.loadTestcases().catch(() => {}),
      product.loadQuestions().catch(() => {}),
    ];
    // Load same-epic sibling stories' full bodies for shared domain term detection (OT-32.06).
    const siblings = product.stories.filter(
      (other) =>
        other.id !== s.id &&
        ((s.parent_id && other.parent_id === s.parent_id) ||
          other.parent_id === s.id ||
          s.parent_id === other.id),
    );
    if (siblings.length > 0) {
      tasks.push(
        Promise.allSettled(
          siblings.slice(0, 8).map((sib) =>
            api.get<ProductStoryDetail>(`/product/stories/${encodeURIComponent(sib.id)}`),
          ),
        ).then((results) => {
          if (!owned()) return;
          const docs: LinkedStoryDoc[] = [];
          for (const res of results) {
            if (res.status !== 'fulfilled') continue;
            const d = res.value;
            const body = d.source?.body_md ?? '';
            if (body.trim()) {
              docs.push({ key: d.story.source_key, title: d.story.title, body_md: body });
            }
          }
          linkedStories = docs;
        }),
      );
    }
    // For Jira stories, load live status, links, fields, and available transitions (OT-32.07/10/11/15/25).
    if (s.source_kind === 'jira' && s.account_id && s.source_key) {
      tasks.push(
        issues
          .issueFull(s.account_id, s.source_key)
          .then((full) => {
            if (owned()) remoteIssueFull = full;
          })
          .catch(() => {}),
        issues
          .transitions(s.account_id, s.source_key)
          .then((trs) => {
            if (owned()) remoteTransitions = trs;
          })
          .catch(() => {}),
      );
    }
    await Promise.allSettled(tasks);
  }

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
      if (owned()) void loadPreflightContext(owned);
    } catch (e) {
      if (owned()) loadError = loadErrorText(e);
    }
  }

  /** Bumped per body load: only the newest load (for the still-selected
   *  story) may assign — a slow load for A never lands on B's page, and an
   *  older poll can't replace a newer suggestion. */
  let bodySeq = 0;

  async function loadVersionBodies(suggested: ProductStoryVersion): Promise<void> {
    const seq = ++bodySeq;
    const owned = product.captureSelection();
    const current = () => seq === bodySeq && owned();
    const src = source;
    loadingBodies = true;
    try {
      // Load suggested body (full).
      const fullSuggested = await product.getVersion(suggested.id);
      if (!current()) return;
      suggestedVersion = fullSuggested;
      restoredRewriteMd = null;
      mergePreview = null;
      conflictChoices = {};

      // Load source body — use the current source from detail, or fetch by id.
      if (src) {
        const fullSource = await product.getVersion(src.id);
        if (!current()) return;
        sourceVersion = fullSource;
      }
    } catch (e) {
      if (!current()) return;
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

  async function fetchMergePreview(
    versionId: string,
    bodyMdOverride?: string | null,
  ): Promise<StoryMergeResult> {
    const payload =
      typeof bodyMdOverride === 'string' && bodyMdOverride.length > 0
        ? { body_md: bodyMdOverride }
        : {};
    return api.post<StoryMergeResult>(
      `/product/versions/${encodeURIComponent(versionId)}/merge-preview`,
      payload,
    );
  }

  interface PublishVersionPayload {
    body_md?: string;
    reviewed_remote_body_md?: string;
    reviewed_remote_version?: number;
  }

  async function submitPublishVersion(
    versionId: string,
    payload?: PublishVersionPayload,
  ): Promise<void> {
    const hasPayload =
      payload &&
      (payload.body_md !== undefined ||
        payload.reviewed_remote_body_md !== undefined ||
        payload.reviewed_remote_version !== undefined);
    if (hasPayload) {
      await api.post(`/product/versions/${encodeURIComponent(versionId)}/publish`, payload);
      return;
    }
    await product.publishVersion(versionId);
  }

  function applyRestoredTerminology(restoredMd: string): void {
    restoredRewriteMd = restoredMd;
    toasts.info(
      'User terminology restored',
      'Review the updated local rewrite before publishing; original draft stays intact.',
    );
  }

  const activeRewriteMd = $derived(restoredRewriteMd ?? suggestedVersion?.body_md ?? '');
  const remoteFixtureMd = $derived.by(() => {
    const liveDesc = remoteIssueFull?.description_md?.trim() ?? '';
    if (liveDesc && liveDesc !== (sourceVersion?.body_md ?? '').trim()) return liveDesc;
    if (
      sourceVersion?.body_md &&
      suggestedVersion &&
      sourceVersion.version_no > suggestedVersion.version_no
    ) {
      return sourceVersion.body_md;
    }
    return null;
  });
  const currentIssueFields = $derived(issueFieldValues(remoteIssueFull));

  async function publish(resolvedOverrideMd?: string): Promise<void> {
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

    const restoredLocalMd =
      typeof restoredRewriteMd === 'string' && restoredRewriteMd.length > 0
        ? restoredRewriteMd
        : null;

    // OT-32.02: fetch read-only 3-way merge preview before publishing so
    // disjoint remote edits appear in the confirmed text and overlapping
    // conflicts require explicit hunk-by-hunk review.
    let preview: StoryMergeResult | null = null;
    if (
      resolvedOverrideMd === undefined &&
      story?.source_kind !== 'draft' &&
      typeof fetchMergePreview === 'function'
    ) {
      loadingMergePreview = true;
      try {
        preview = await fetchMergePreview(v.id, restoredLocalMd);
      } catch {
        preview = null;
      } finally {
        loadingMergePreview = false;
      }
      if (!owned()) return;
      if (preview && mergeRequiresManualReview(preview)) {
        mergePreview = preview;
        conflictChoices = {};
        toasts.warn(
          'Merge conflict detected',
          `Review conflicting sections (${conflictSectionLabels(preview).join(', ')}) before publishing.`,
        );
        return;
      }
      if (preview && preview.status === 'auto_merged') {
        mergePreview = preview;
      }
    }

    const reviewedPreview = resolvedOverrideMd !== undefined ? mergePreview : preview;
    const baseText =
      resolvedOverrideMd ??
      (preview?.status === 'auto_merged' ? preview.merged.body_md : null) ??
      (restoredLocalMd ?? (typeof activeRewriteMd === 'string' && activeRewriteMd ? activeRewriteMd : v.body_md ?? ''));

    const extraNotes: string[] = [];
    if (suggestionIsStale(v, product.versions, source)) {
      extraNotes.push(
        `${STALE_SUGGESTION}. Publishing suggested v${v.version_no} replaces the current ${targetNoun} of ${targetShort}, including any change made there after this suggestion was written.`,
      );
    }
    if (preview?.status === 'auto_merged') {
      extraNotes.push(
        `Remote disjoint changes were merged (${preview.summary}). Review the full merged text below before publishing.`,
      );
    }
    if (restoredLocalMd) {
      extraNotes.push('Includes restored user terminology from your local review.');
    }

    // WHERE (site + issue/page) and the FULL text sent — not its first lines.
    const ok = await publishReview.ask({
      owner: 'rewrite',
      verb: `Overwrite ${targetShort}`,
      title: `Overwrite ${targetShort}?`,
      where: targetLabel,
      url: story?.url,
      what: baseText,
      who: 'Everyone who can see it; Jira/Confluence notify its watchers.',
      note: extraNotes.length > 0 ? extraNotes.join(' ') : null,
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
      const reviewedRemoteBodyMd = reviewedPreview?.remote_body_md;
      const reviewedRemoteVersion = reviewedPreview?.remote_version;
      const bodyModified =
        resolvedOverrideMd !== undefined ||
        restoredLocalMd !== null ||
        preview?.status === 'auto_merged' ||
        baseText !== (v.body_md ?? '');
      const publishPayload: PublishVersionPayload | undefined =
        bodyModified ||
        reviewedRemoteBodyMd !== undefined ||
        reviewedRemoteVersion !== undefined
          ? {
              body_md: baseText,
              ...(reviewedRemoteBodyMd !== undefined
                ? { reviewed_remote_body_md: reviewedRemoteBodyMd }
                : {}),
              ...(reviewedRemoteVersion !== undefined
                ? { reviewed_remote_version: reviewedRemoteVersion }
                : {}),
            }
          : undefined;
      if (typeof submitPublishVersion === 'function') {
        await submitPublishVersion(v.id, publishPayload);
      } else if (publishPayload) {
        await api.post(`/product/versions/${encodeURIComponent(v.id)}/publish`, publishPayload);
      } else {
        await product.publishVersion(v.id);
      }
      mergePreview = null;
      conflictChoices = {};
      toasts.success('Published', 'Suggested version published back to source.');
    } catch (e) {
      conflict = publishConflictMessage(e);
      if (!conflict) toastError('Couldn’t publish the rewrite', e);
    } finally {
      publishing = false;
    }
    // Edited in Jira/Confluence since the last sync: fetch the 3-way merge
    // preview if available so both sides of conflicting paragraphs are shown,
    // and offer Refresh.
    if (conflict && owned()) {
      if (typeof fetchMergePreview === 'function') {
        try {
          const livePreview = await fetchMergePreview(v.id, restoredLocalMd);
          if (owned() && livePreview) {
            mergePreview = livePreview;
            conflictChoices = {};
          }
        } catch {
          // Fall through to Refresh prompt below.
        }
      }
      if (
        (await confirmer.ask(conflict, { title: 'Changed since the last sync', confirmLabel: 'Refresh', danger: false })) &&
        owned()
      ) {
        try {
          await product.refresh();
          if (owned()) await initialLoad();
        } catch (e) {
          toastError('Couldn’t refresh the story', e);
        }
      }
    }
  }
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
              <option value={p}>{p}</option>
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

        <RewriteDiff {sourceVersion} {suggestedVersion} {activeRewriteMd} bind:diffView />

        <!-- Pass 5 quality, terminology preservation, formatting loss & preflight checks -->
        {#if story}
          <StoryQualityPanel
            storyKey={story.source_key}
            storyTitle={story.title}
            localDraftMd={activeRewriteMd}
            originalDraftMd={sourceVersion?.body_md ?? ''}
            {remoteFixtureMd}
            {linkedStories}
            existingTestTitles={product.testcaseRuns[0]?.cases.map((c) => c.title) ?? []}
            onApplyRestoredRewrite={applyRestoredTerminology}
          />
          <IssuePreflightPanel
            storyId={story.id}
            storyKey={story.source_key}
            localStage={story.stage}
            remoteStatus={remoteIssueFull?.status ?? ''}
            localDraftMd={activeRewriteMd}
            {remoteFixtureMd}
            links={remoteIssueFull?.links ?? []}
            transitions={remoteTransitions}
            currentFields={currentIssueFields}
            openQuestions={product.questions}
          />
        {/if}

        {#if mergePreview}
          <RewriteMergeReview
            {mergePreview}
            bind:conflictChoices
            {targetShort}
            {publishing}
            {publish}
            refresh={() => void product.refresh().then(() => initialLoad())}
          />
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
            <button class="btn danger" onclick={() => void publish()} disabled={publishing || loadingMergePreview} data-testid="rw-publish-btn">
              {loadingMergePreview ? 'Checking remote changes…' : publishing ? 'Publishing…' : `Overwrite ${targetShort}…`}
            </button>
          </section>
        {/if}
      {/if}
    </LoadState>
  </div>
  <PublishReviewDialog owner="rewrite" />
{/if}

<style>
  .muted { padding: 24px 0; font-size: var(--fs-m); color: var(--text-dim); font-style: italic; }
  .rewrite-tab { display: flex; flex-direction: column; gap: 12px; max-width: min(1100px, 92vw); width: 100%; }
  .rw-card { border: 1px solid var(--border); border-radius: var(--radius-m); padding: 12px 14px; background: var(--surface); }
  .gen-row { display: flex; align-items: center; gap: 12px; flex-wrap: wrap; }
  .provider-wrap { display: flex; align-items: center; gap: 6px; }
  .field-label, .cn-label { font-size: var(--fs-xs); font-weight: 600; text-transform: uppercase; letter-spacing: .06em; color: var(--text-dim); }
  .field-label { white-space: nowrap; }
  .rw-sel { width: auto; font-size: var(--fs-s); }
  .poll-error { font-size: var(--fs-xs); color: var(--warning); overflow-wrap: anywhere; }
  .polling-indicator { font-size: var(--fs-xs); color: var(--text-dim); font-style: italic; }
  .vm-row { display: flex; align-items: flex-start; gap: 12px; flex-wrap: wrap; }
  .vm-info { display: flex; flex-direction: column; gap: 2px; min-width: 120px; }
  .vm-label { font-size: var(--fs-m); font-weight: 600; color: var(--text); }
  .change-notes { flex: 1; display: flex; flex-direction: column; gap: 2px; min-width: 200px; }
  .cn-body { font-size: var(--fs-m); color: var(--text); line-height: 1.5; font-style: italic; }
  .vm-stale { font-size: var(--fs-s); color: var(--warning); }
  .rw-publish { display: flex; align-items: center; gap: 12px; flex-wrap: wrap; padding: 12px 14px; }
  .rw-publish-text { flex: 1; min-width: 220px; margin: 0; font-size: var(--fs-s); line-height: 1.5; color: var(--text-dim); }
</style>
