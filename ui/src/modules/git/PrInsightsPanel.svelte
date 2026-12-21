<script lang="ts">
  // Pass 5 PR Signals & Intelligence card wired into PrSideColumn.
  // Surfaces revision-pinned review wait-time breakdown (OT-14.25),
  // unanswered questions navigation (OT-14.14), post-push replies (OT-14.15),
  // replacement reviewer handoff summary (OT-14.23), split suggestions (OT-14.04),
  // inherited feature-branch commits (OT-14.05), generated/source pairs (OT-14.13),
  // title-task consistency (OT-14.11), revert acceptance evidence (OT-14.22),
  // and large PR drafting-provider summary with omitted files (OT-14.27).
  import { onDestroy } from 'svelte';
  import { api } from '../../lib/api/client';
  import type {
    DiffResp,
    DraftPrResp,
    PrChecksResp,
    PrCommit,
    PrDetail,
  } from '../../lib/api/types';
  import Badge from '../../lib/components/Badge.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import Modal from '../../lib/components/Modal.svelte';
  import { copyWithToast } from '../../lib/clipboard';
  import { confirmer } from '../../lib/confirm.svelte';
  import { loadErrorText } from '../../lib/loadError';
  import { plural } from '../../lib/plural';
  import { prFilesBridge, prFilesKey } from './prFilesBridge.svelte';
  import { verifyInheritedCommitActionRevision, verifySplitPlanRevision } from './prDiffIntelligence';
  import {
    checkTitleTaskConsistency,
    DRAFTING_PROVIDERS,
    loadSelectedDraftingProvider,
    saveSelectedDraftingProvider,
    summarizeLargePrForProvider,
    verifyLargePrSummaryRevision,
    type DraftingProviderId,
    type LargePrDraftSummary,
  } from './prDraftHygiene';
  import {
    assessWaitPushTiming,
    buildReviewerHandoffSummary,
    buildWaitEventsFromPr,
    computePrWaitTimes,
    findPostPushReplies,
    findUnansweredQuestions,
    formatWaitDuration,
    verifyHandoffRevision,
    type ObservedPushEvent,
    type UnansweredQuestionNavTarget,
  } from './prReviewSignals';
  import { createPrRepositoryInsights } from './prRepositoryInsights.svelte';
  import { manifestFromDiffResp } from './prLargeDiffLoader';
  import { sameHead } from './pr-merge-gate';

  interface Props {
    repoId?: string;
    pr: PrDetail;
    commits: PrCommit[] | null;
    checks: PrChecksResp | null;
    diff?: DiffResp | null;
    /** Loaded diff head SHA (may trail `pr.head_sha` while H2 diff is loading/delayed, OT-14.04). */
    diffHead?: string | null;
    /** Observed/authoritative push timestamp (OT-14.15). */
    explicitLastPushAt?: string | null;
    /** Observed timestamped push events (OT-14.25). */
    observedPushEvents?: readonly ObservedPushEvent[];
    onjumpfile?: (path: string, line?: number | null, side?: 'old' | 'new' | null) => void;
    /** Unified thread-ID jump shared with Conversation (handles removed paths at H2, OT-14.14). */
    onjumpthread?: (target: UnansweredQuestionNavTarget) => void;
    ontimeline?: () => void;
  }
  let {
    repoId,
    pr,
    commits,
    checks,
    diff = null,
    diffHead = null,
    explicitLastPushAt = null,
    observedPushEvents = [],
    onjumpfile,
    onjumpthread,
    ontimeline,
  }: Props = $props();

  let disposed = false;
  onDestroy(() => { disposed = true; });

  const headSha = $derived(pr.head_sha ?? '');
  const loadedDiffHead = $derived((diffHead ?? '').trim() || '');
  const diffIsStale = $derived(
    Boolean(diff && loadedDiffHead && headSha && !sameHead(loadedDiffHead, headSha)),
  );
  const files = $derived(diff?.files ?? []);
  const feed = $derived(repoId && prFilesBridge.feed?.key === prFilesKey(repoId, pr.number) ? prFilesBridge.feed : null);
  const viewedSet = $derived(feed?.viewed ?? new Set<string>());

  const waitBreakdown = $derived(
    computePrWaitTimes(
      buildWaitEventsFromPr(pr, commits, { pushEvents: observedPushEvents }),
      new Date().toISOString(),
      headSha,
    ),
  );
  const waitTiming = $derived(assessWaitPushTiming(commits, observedPushEvents));
  const pushTimingUnavailable = $derived(waitTiming.missingPushTiming);
  const reviewPct = $derived(
    waitBreakdown.totalActiveMs > 0
      ? Math.round((waitBreakdown.waitingForReviewMs / waitBreakdown.totalActiveMs) * 100)
      : 0,
  );
  const authorPct = $derived(
    waitBreakdown.totalActiveMs > 0
      ? Math.round((waitBreakdown.waitingForAuthorMs / waitBreakdown.totalActiveMs) * 100)
      : 0,
  );

  const postPush = $derived(
    findPostPushReplies(pr.comments ?? [], commits, {
      headSha,
      prAuthor: pr.author,
      explicitLastPushAt,
      observedPushEvents,
    }),
  );
  const unanswered = $derived(
    findUnansweredQuestions(pr.comments ?? [], pr.author, { headSha, lastPushAt: postPush.lastAuthorPushAt }),
  );
  const titleCheck = $derived(
    checkTitleTaskConsistency({
      title: pr.title,
      sourceBranch: pr.source_branch,
      description: pr.description_md,
      headSha,
    }),
  );

  let showAllGenPairs = $state(false);
  let showIntel = $state(false);
  const analysis = createPrRepositoryInsights({
    get repoId() { return repoId; },
    get pr() { return pr; },
    get diff() { return diff; },
    get commits() { return commits; },
    get loadedDiffHead() { return loadedDiffHead; },
    get diffIsStale() { return diffIsStale; },
    get showIntel() { return showIntel; },
  });
  const inherited = $derived(analysis.inherited);
  const splitPlan = $derived(analysis.splitPlan);
  const genReport = $derived(analysis.genReport);
  const revertLink = $derived(analysis.revertLink);
  const localVsProviderReport = $derived(analysis.localVsProviderReport);
  const duplicatePatchReport = $derived(analysis.duplicatePatchReport);

  // OT-14.23: Snapshot handoff data AND revision together so H2 never silently mixes with an H1 label.
  interface HandoffSnapshot {
    headSha: string;
    pr: PrDetail;
    changedFiles: string[];
    viewedFiles: Set<string>;
    diffLoaded: boolean;
    checks: PrChecksResp | null;
  }
  let handoffOpen = $state(false);
  let replacementReviewer = $state('');
  let handoffNote = $state('');
  let handoffSnapshot = $state.raw<HandoffSnapshot | null>(null);

  function captureHandoffSnapshot(): HandoffSnapshot {
    return {
      headSha: loadedDiffHead || headSha,
      pr,
      changedFiles: files.map((f) => f.path),
      viewedFiles: new Set(viewedSet),
      diffLoaded: diff !== null,
      checks,
    };
  }

  const handoffSummary = $derived(
    handoffOpen && handoffSnapshot
      ? buildReviewerHandoffSummary({
          pr: handoffSnapshot.pr,
          headSha: handoffSnapshot.headSha,
          changedFiles: handoffSnapshot.changedFiles,
          viewedFiles: handoffSnapshot.viewedFiles,
          diffLoaded: handoffSnapshot.diffLoaded,
          checks: handoffSnapshot.checks,
          replacementReviewer: replacementReviewer.trim() || null,
          handoffNotes: handoffNote.trim() || null,
        })
      : null,
  );
  const handoffStale = $derived(
    Boolean(handoffSnapshot && headSha && handoffSnapshot.headSha && !sameHead(handoffSnapshot.headSha, headSha)),
  );

  // OT-14.27: Real provider invocation for large-PR summary + complete omitted list.
  let summaryProvider = $state<DraftingProviderId>(loadSelectedDraftingProvider());
  let summaryBusy = $state(false);
  let summaryError = $state<string | null>(null);
  let builtLargeSummary = $state.raw<LargePrDraftSummary | null>(null);

  const largeSummaryStale = $derived(
    Boolean(
      builtLargeSummary &&
        headSha &&
        builtLargeSummary.revisionPin.expectedHeadSha &&
        !sameHead(builtLargeSummary.revisionPin.expectedHeadSha, headSha),
    ),
  );

  async function buildProviderSummary(): Promise<void> {
    if (!diff || summaryBusy) return;
    const pinnedSha = loadedDiffHead || headSha;
    const manifest = manifestFromDiffResp(diff, pinnedSha);
    const scopePreview = summarizeLargePrForProvider({
      providerId: summaryProvider,
      manifest,
      prTitle: pr.title,
      sourceBranch: pr.source_branch,
      targetBranch: pr.target_branch,
    });

    if (summaryProvider === 'local-heuristic') {
      summaryError = null;
      builtLargeSummary = scopePreview;
      return;
    }

    if (summaryProvider !== 'claude' && summaryProvider !== 'codex') {
      summaryError = `${scopePreview.provider.label} drafting is not configured in the local daemon. Choose Claude, Codex, or Local summary.`;
      builtLargeSummary = null;
      return;
    }

    if (!repoId) {
      summaryError = 'Repository context is required to run the selected drafting provider.';
      return;
    }

    summaryBusy = true;
    summaryError = null;
    try {
      const resp = await api.post<DraftPrResp>(`/repos/${encodeURIComponent(repoId)}/pr/draft`, {
        base: pr.target_branch,
        head: pr.source_branch,
        provider: summaryProvider,
        expected_head_sha: pinnedSha || undefined,
        included_paths: scopePreview.includedFiles,
        omitted_paths: scopePreview.omittedFiles.map((o) => o.path),
      });
      if (disposed) return;
      const narrative = resp.description?.trim() || resp.title?.trim() || '';
      if (!narrative) {
        summaryError = `${scopePreview.provider.label} returned an empty summary.`;
        return;
      }
      builtLargeSummary = summarizeLargePrForProvider({
        providerId: summaryProvider,
        manifest,
        prTitle: pr.title,
        sourceBranch: pr.source_branch,
        targetBranch: pr.target_branch,
        providerNarrative: narrative,
      });
    } catch (e) {
      if (!disposed) {
        summaryError = loadErrorText(e);
        builtLargeSummary = null;
      }
    } finally {
      if (!disposed) summaryBusy = false;
    }
  }

  function openHandoff(): void {
    handoffSnapshot = captureHandoffSnapshot();
    handoffOpen = true;
  }

  function refreshHandoffSnapshot(): void {
    handoffSnapshot = captureHandoffSnapshot();
  }

  async function copyHandoff(): Promise<void> {
    if (!handoffSummary || !handoffSnapshot) return;
    const verdict = verifyHandoffRevision(handoffSummary, pr.head_sha);
    if (verdict.needsReconfirmation) {
      const ok = await confirmer.ask(
        `${verdict.detail} Rebuilding refreshes files, checks, and revision pin to ${(pr.head_sha ?? '').slice(0, 7)} before copying.`,
        {
          title: verdict.headline,
          confirmLabel: 'Rebuild & preview for new head',
          cancelLabel: 'Cancel',
        },
      );
      if (ok) {
        // Rebuild and re-preview complete H2 summary with updated pin BEFORE copying (OT-14.23).
        handoffSnapshot = captureHandoffSnapshot();
      }
      return;
    }
    await copyWithToast(handoffSummary.markdown, 'Reviewer handoff summary');
  }

  async function copyRebaseRemediation(): Promise<void> {
    if (!inherited?.remediationCommand) return;
    const verdict = verifyInheritedCommitActionRevision(inherited, pr.head_sha);
    if (verdict.needsReconfirmation) {
      const ok = await confirmer.ask(verdict.detail, {
        title: verdict.headline,
        confirmLabel: verdict.confirmLabel,
      });
      if (!ok) return;
    }
    await copyWithToast(inherited.remediationCommand, 'Rebase remediation command');
  }

  async function copySplitBranches(): Promise<void> {
    if (!splitPlan?.shouldSplit) return;
    const verdict = verifySplitPlanRevision(splitPlan, pr.head_sha);
    if (verdict.needsReconfirmation) {
      const ok = await confirmer.ask(verdict.detail, {
        title: verdict.headline,
        confirmLabel: verdict.confirmLabel,
      });
      if (!ok) return;
    }
    const text = splitPlan.groups
      .map((g) => `${g.suggestedBranch}: ${g.files.join(', ')}`)
      .join('\n');
    await copyWithToast(text, 'Split plan');
  }

  async function copyLargeSummary(): Promise<void> {
    if (!builtLargeSummary) return;
    const verdict = verifyLargePrSummaryRevision(builtLargeSummary, pr.head_sha);
    if (verdict.needsReconfirmation) {
      const ok = await confirmer.ask(
        `${verdict.detail} Rebuild the summary for ${(pr.head_sha ?? '').slice(0, 7)} before copying.`,
        {
          title: verdict.headline,
          confirmLabel: 'Rebuild for new head',
          cancelLabel: 'Cancel',
        },
      );
      if (ok) void buildProviderSummary();
      return;
    }
    await copyWithToast(builtLargeSummary.markdown, `${builtLargeSummary.provider.label} PR summary`);
  }

  function changeSummaryProvider(id: DraftingProviderId): void {
    summaryProvider = id;
    summaryError = null;
    builtLargeSummary = null;
    saveSelectedDraftingProvider(id);
  }

  const alertCount = $derived(
    (unanswered.totalUnanswered > 0 ? 1 : 0) +
      (!titleCheck.consistent ? 1 : 0) +
      (inherited?.hasInheritedCommits ? 1 : 0) +
      (splitPlan?.shouldSplit ? 1 : 0) +
      (localVsProviderReport?.hasDifferences ? 1 : 0) +
      (duplicatePatchReport && duplicatePatchReport.status !== 'distinct' ? 1 : 0) +
      ((genReport?.pairs.length ?? 0) > 0 ? 1 : 0) +
      (revertLink.isRevertPr ? 1 : 0),
  );
</script>

<section class="ins" aria-label="Review signals and PR intelligence" data-testid="pr-insights-panel">
  <h3 class="ins-h">
    <span>Review signals</span>
    <button
      type="button"
      class="ins-link"
      onclick={openHandoff}
      title="Generate a revision-pinned handoff summary for a replacement reviewer"
    >Handoff…</button>
  </h3>

  {#if waitBreakdown.totalActiveMs > 0}
    <div class="ins-wait" data-testid="pr-wait-times">
      <div class="ins-wait-top">
        <span>Waiting on review: <strong>{formatWaitDuration(waitBreakdown.waitingForReviewMs)}</strong></span>
        <span>Author: <strong>{formatWaitDuration(waitBreakdown.waitingForAuthorMs)}</strong></span>
      </div>
      <div class="ins-bar" aria-hidden="true">
        <span class="ins-bar-rev" style="inline-size: {reviewPct}%"></span>
        <span class="ins-bar-auth" style="inline-size: {authorPct}%"></span>
      </div>
      {#if pushTimingUnavailable}
        <p class="ins-text" data-testid="pr-wait-push-unavailable">{waitTiming.reason}</p>
      {/if}
    </div>
  {/if}

  {#if unanswered.totalUnanswered > 0}
    <div class="ins-row" data-testid="pr-unanswered-shortcut">
      <Icon name="help" size={12} />
      <span class="ins-grow">{plural(unanswered.totalUnanswered, 'unanswered question')}</span>
      {#if onjumpthread}
        <button
          type="button"
          class="ins-link"
          onclick={() => onjumpthread(unanswered.items[0])}
        >Jump</button>
      {:else if unanswered.items[0].path && onjumpfile}
        <button
          type="button"
          class="ins-link"
          onclick={() => onjumpfile(unanswered.items[0].path!, unanswered.items[0].line, unanswered.items[0].side)}
        >Jump</button>
      {/if}
    </div>
  {/if}

  {#if postPush.entries.length > 0}
    <div class="ins-row" data-testid="pr-post-push-replies">
      <Icon name="comment" size={12} />
      <span class="ins-grow">{plural(postPush.entries.length, 'reply', 'replies')} after last push</span>
      {#if ontimeline}
        <button type="button" class="ins-link" onclick={ontimeline}>View</button>
      {/if}
    </div>
  {/if}

  {#if revertLink.isRevertPr}
    <div class="ins-card" data-testid="pr-revert-evidence">
      <div class="ins-card-title"><Icon name="undo" size={12} /> {revertLink.headline}</div>
      <p class="ins-text">{revertLink.detail}</p>
    </div>
  {/if}

  <button
    type="button"
    class="ins-toggle"
    aria-expanded={showIntel}
    onclick={() => (showIntel = !showIntel)}
  >
    <Icon name={showIntel ? 'chevronDown' : 'chevronRight'} size={12} />
    <span>PR analysis{#if alertCount > 0} ({alertCount}){/if}</span>
  </button>

  {#if showIntel}
    <div class="ins-details">
      {#if !titleCheck.consistent}
        <div class="ins-card">
          <div class="ins-card-title"><Icon name="warning" size={12} /> {titleCheck.headline}</div>
          <p class="ins-text">{titleCheck.detail}</p>
        </div>
      {/if}

      {#if inherited?.hasInheritedCommits}
        <div class="ins-card" data-testid="pr-inherited-commits">
          <div class="ins-card-title"><Icon name="warning" size={12} /> {inherited.summary}</div>
          {#each inherited.findings.slice(0, 3) as f (f.sha)}
            <p class="ins-text"><span class="mono">{f.shortSha}</span> · {f.detail}</p>
          {/each}
          {#if inherited.remediationCommand}
            <button type="button" class="btn small ghost" onclick={() => void copyRebaseRemediation()}>
              <Icon name="copy" size={12} /> Copy rebase command
            </button>
          {/if}
        </div>
      {/if}

      {#if diffIsStale}
        <div class="ins-card" data-testid="pr-split-stale">
          <div class="ins-card-title"><Icon name="warning" size={12} /> Diff is behind live head</div>
          <p class="ins-text">Loaded diff is at <span class="mono">{loadedDiffHead.slice(0, 7)}</span> while PR head is <span class="mono">{headSha.slice(0, 7)}</span>. Split recommendations are withheld until the diff refreshes.</p>
        </div>
      {:else if splitPlan?.shouldSplit}
        <div class="ins-card" data-testid="pr-split-suggestions">
          <div class="ins-card-title"><Icon name="split" size={12} /> {splitPlan.reason}</div>
          {#each splitPlan.groups as g (g.id)}
            <p class="ins-text"><strong>{g.label}</strong> · {plural(g.files.length, 'file')} ({g.linesChanged} lines)</p>
          {/each}
          <button type="button" class="btn small ghost" onclick={() => void copySplitBranches()}>
            <Icon name="copy" size={12} /> Copy split plan
          </button>
        </div>
      {/if}

      {#if localVsProviderReport?.hasDifferences}
        <div class="ins-card" data-testid="pr-local-vs-provider">
          <div class="ins-card-title"><Icon name="warning" size={12} /> Local vs forge diff</div>
          <p class="ins-text">{localVsProviderReport.summary}</p>
          {#each localVsProviderReport.lineCountMismatches.slice(0, 4) as mm (mm.path)}
            <p class="ins-text mono" dir="ltr">{mm.path}: local +{mm.localAdded}/−{mm.localDeleted} vs forge +{mm.providerAdded}/−{mm.providerDeleted}</p>
          {/each}
        </div>
      {/if}

      {#if duplicatePatchReport && duplicatePatchReport.status !== 'distinct'}
        <div class="ins-card" data-testid="pr-duplicate-merged-patch">
          <div class="ins-card-title">
            <Icon name={duplicatePatchReport.status === 'unknown' ? 'info' : 'warning'} size={12} />
            {duplicatePatchReport.headline}
          </div>
          {#each duplicatePatchReport.matches.slice(0, 2) as m (m.candidate.id)}
            <p class="ins-text">{m.detail}</p>
          {/each}
        </div>
      {/if}

      {#if genReport && genReport.pairs.length > 0}
        {@const visiblePairs = showAllGenPairs ? genReport.pairs : genReport.pairs.slice(0, 4)}
        <div class="ins-card" data-testid="pr-generated-pairs">
          <div class="ins-card-title"><Icon name="layers" size={12} /> {plural(genReport.pairs.length, 'generated file')}</div>
          {#each visiblePairs as pair (pair.generatedPath)}
            {@const sources = pair.matchedSourcesInPr.length > 0 ? pair.matchedSourcesInPr : pair.sourcePaths}
            <div class="ins-pair-col">
              <div class="ins-pair">
                <span class="mono ins-ell" dir="ltr" title={pair.generatedPath}>{pair.generatedPath}</span>
                <Badge tone={pair.status === 'paired' ? 'ok' : 'warn'} label={pair.status === 'paired' ? 'Paired' : 'No source'} />
              </div>
              {#if sources.length > 0}
                <div class="ins-text mono ins-ell" dir="ltr" title={sources.join(', ')}>
                  {pair.matchedSourcesInPr.length > 0 ? 'Source:' : 'Expected:'} {sources.join(', ')}
                </div>
              {/if}
            </div>
          {/each}
          {#if genReport.pairs.length > 4}
            <button
              type="button"
              class="ins-link"
              onclick={() => (showAllGenPairs = !showAllGenPairs)}
            >{showAllGenPairs ? 'Show fewer' : `Show all ${genReport.pairs.length} generated pairs`}</button>
          {/if}
        </div>
      {/if}

      {#if diff}
        <div class="ins-card" data-testid="pr-large-summary-box">
          <div class="ins-card-title"><Icon name="sparkle" size={12} /> Summarize with provider</div>
          <div class="ins-sum-controls">
            <select
              class="input ins-select"
              aria-label="Summary drafting provider"
              value={summaryProvider}
              disabled={summaryBusy}
              onchange={(e) => changeSummaryProvider((e.currentTarget as HTMLSelectElement).value as DraftingProviderId)}
            >
              {#each DRAFTING_PROVIDERS as p (p.id)}
                <option value={p.id}>{p.label}</option>
              {/each}
            </select>
            <button type="button" class="btn small ghost" disabled={summaryBusy} onclick={() => void buildProviderSummary()}>
              {summaryBusy ? 'Running…' : builtLargeSummary ? 'Rebuild' : 'Build'}
            </button>
          </div>
          {#if summaryError}
            <p class="ins-err">{summaryError}</p>
          {/if}
          {#if builtLargeSummary}
            {#if largeSummaryStale}
              <p class="ins-err" data-testid="pr-large-summary-stale">Summary was built for {builtLargeSummary.revisionPin.expectedHeadSha.slice(0, 7)}; PR head is now {headSha.slice(0, 7)}. Rebuild before sharing.</p>
            {/if}
            <p class="ins-text">{builtLargeSummary.headline}</p>
            <pre class="ho-preview mono" dir="auto">{builtLargeSummary.markdown}</pre>
            <button type="button" class="btn small ghost" onclick={() => void copyLargeSummary()}>
              <Icon name="copy" size={12} /> Copy summary + omitted list
            </button>
          {/if}
        </div>
      {/if}
    </div>
  {/if}
</section>

{#if handoffOpen && handoffSummary}
  <Modal title="Reviewer handoff · #{pr.number}" width={540} onclose={() => (handoffOpen = false)}>
    <div class="ho">
      {#if handoffStale}
        <div class="ins-card" data-testid="pr-handoff-stale">
          <div class="ins-card-title"><Icon name="warning" size={12} /> PR head moved since handoff opened</div>
          <p class="ins-text">
            This preview is pinned to <span class="mono">{handoffSnapshot?.headSha.slice(0, 7)}</span>; live head is <span class="mono">{headSha.slice(0, 7)}</span>.
          </p>
          <button type="button" class="btn small ghost" onclick={refreshHandoffSnapshot}>
            Rebuild preview for {headSha.slice(0, 7)}
          </button>
        </div>
      {/if}
      <div class="ho-fields">
        <label class="ho-label" for="ho-reviewer">Replacement reviewer (optional)</label>
        <input id="ho-reviewer" dir="auto" class="input" placeholder="@teammate" bind:value={replacementReviewer} />
        <label class="ho-label" for="ho-note">Context note (optional)</label>
        <textarea id="ho-note" dir="auto" class="input" rows="2" placeholder="What to double-check next…" bind:value={handoffNote}></textarea>
      </div>
      <pre class="ho-preview mono" dir="auto">{handoffSummary.markdown}</pre>
    </div>
    {#snippet footer()}
      <button type="button" class="btn ghost" onclick={() => (handoffOpen = false)}>Close</button>
      <button type="button" class="btn primary" onclick={() => void copyHandoff()}>
        <Icon name="copy" size={12} /> {handoffStale ? 'Rebuild for new head' : 'Copy handoff summary'}
      </button>
    {/snippet}
  </Modal>
{/if}

<style>
  .ins {
    display: flex;
    flex-direction: column;
    gap: 8px;
    min-width: 0;
  }
  .ins-h {
    margin: 0;
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 6px;
    font-size: var(--fs-xs);
    font-weight: 600;
    text-transform: uppercase;
    letter-spacing: .06em;
    color: var(--text-dim);
  }
  .ins-link {
    background: none;
    border: none;
    padding: 0;
    color: var(--accent-text);
    font-size: var(--fs-xs);
    font-weight: 500;
    text-transform: none;
    letter-spacing: 0;
    cursor: pointer;
  }
  .ins-link:hover { text-decoration: underline; }
  .ins-wait {
    display: flex;
    flex-direction: column;
    gap: 4px;
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .ins-wait-top {
    display: flex;
    justify-content: space-between;
    flex-wrap: wrap;
    gap: 6px;
  }
  .ins-wait-top strong {
    font-weight: 600;
    color: var(--text);
  }
  .ins-bar {
    display: flex;
    height: 4px;
    border-radius: 2px;
    overflow: hidden;
    background: var(--surface-3);
  }
  .ins-bar-rev { background: var(--info); }
  .ins-bar-auth { background: var(--warning); }
  .ins-row {
    display: flex;
    align-items: center;
    gap: 6px;
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .ins-grow { flex: 1; min-width: 0; }
  .ins-toggle {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    background: none;
    border: none;
    padding: 0;
    color: var(--text-dim);
    font-size: var(--fs-xs);
    cursor: pointer;
    text-align: start;
  }
  .ins-toggle:hover { color: var(--text); }
  .ins-details {
    display: flex;
    flex-direction: column;
    gap: 6px;
  }
  .ins-card {
    display: flex;
    flex-direction: column;
    gap: 4px;
    padding: 6px 8px;
    border-radius: var(--radius-s);
    border: 1px solid var(--border);
    background: var(--surface-2);
    font-size: var(--fs-xs);
  }
  .ins-card-title {
    display: flex;
    align-items: center;
    gap: 6px;
    font-weight: 600;
    color: var(--text);
  }
  .ins-text {
    margin: 0;
    color: var(--text-dim);
    line-height: 1.4;
  }
  .ins-pair {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 6px;
    min-width: 0;
  }
  .ins-pair-col {
    display: flex;
    flex-direction: column;
    gap: 2px;
    min-width: 0;
  }
  .ins-err {
    margin: 0;
    color: var(--danger);
    line-height: 1.4;
  }
  .ins-ell {
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .ins-sum-controls {
    display: flex;
    align-items: center;
    gap: 6px;
  }
  .ins-select {
    flex: 1;
    min-width: 0;
    font-size: var(--fs-xs);
    height: 26px;
  }
  .ho {
    display: flex;
    flex-direction: column;
    gap: 10px;
  }
  .ho-fields {
    display: flex;
    flex-direction: column;
    gap: 6px;
  }
  .ho-label {
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .ho-preview {
    margin: 0;
    padding: 10px;
    border-radius: var(--radius-m);
    border: 1px solid var(--border);
    background: var(--surface-2);
    font-size: var(--fs-xs);
    line-height: 1.45;
    max-height: 280px;
    overflow: auto;
    white-space: pre-wrap;
  }
  .mono {
    font-family: var(--font-mono);
  }
</style>
