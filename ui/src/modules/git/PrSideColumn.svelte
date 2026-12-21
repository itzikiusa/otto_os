<script lang="ts">
  import { formatDateTime } from '../../lib/intlCache';
  // The pull request's ONE details card (lib DetailsCard, patterns.md "Details
  // card"), heading the PR workspace's Detail pane: branch, the timeline and
  // the review agents (the page's other views), reviewers, CI checks, merge
  // checks, labels, facts.
  import type { DiffResp, PrChecksResp, PrCommit, PrDetail } from '../../lib/api/types';
  import Badge from '../../lib/components/Badge.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import DetailsCard from '../../lib/components/DetailsCard.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import { copyWithToast } from '../../lib/clipboard';
  import { openExternal } from '../../lib/external';
  import { rel } from '../../lib/stores/now.svelte';
  import PrAvatar from './PrAvatar.svelte';
  import PrMergeChecks from './PrMergeChecks.svelte';
  import PrReviewersEdit from './PrReviewersEdit.svelte';
  import PrReviewerCoverageCard from './PrReviewerCoverageCard.svelte';
  import PrDependenciesCard from './PrDependenciesCard.svelte';
  import PrInsightsPanel from './PrInsightsPanel.svelte';
  import { currentReviewers } from './pr-reviewers-edit';
  import { classifyPrChecks } from './prChecksState';
  import {
    classifyReviewerVerdicts,
    type ObservedPushEvent,
    type UnansweredQuestionNavTarget,
  } from './prReviewSignals';
  import { getForgeReviewCapabilities } from './prForgeGovernance';
  import type { RevisionChangeAssessment } from './pr-merge-gate';

  interface Props {
    pr: PrDetail;
    checks: PrChecksResp | null;
    checksLoading?: boolean;
    checksError?: string | null;
    checksPolling?: boolean;
    onrefreshchecks?: () => void;
    commits: PrCommit[] | null;
    providerName: string;
    provider?: string | null;
    remoteUrl?: string | null;
    /** Bound GitLab account API base URL for self-hosted remotes (OT-14.24). */
    gitlabApiBaseUrl?: string | null;
    diff?: DiffResp | null;
    /** Actual loaded diff head SHA (distinct from live `pr.head_sha` when H2 diff is delayed, OT-14.04). */
    diffHead?: string | null;
    /** Authoritative target/base SHA for CODEOWNERS lookup (OT-14.02). */
    diffBaseSha?: string | null;
    /** Authoritative observed push timestamp (OT-14.15). */
    explicitLastPushAt?: string | null;
    /** Observed push events for wait-time tracking (OT-14.25). */
    observedPushEvents?: readonly ObservedPushEvent[];
    /** With these, an open PR's reviewers can be edited (PrReviewersEdit). */
    repoId?: string;
    /** Friendly repository name for cross-repo prerequisite display. */
    repoLabel?: string;
    /** Actual changed paths in the PR diff (powers reviewer coverage, OT-14.02). */
    changedPaths?: readonly string[];
    /** Optional base-vs-head revision assessment (OT-13.27). */
    revisionAssessment?: RevisionChangeAssessment | null;
    /** The confirm's "Where" line. */
    where?: string;
    onreviewerschanged?: () => void;
    onjumpfile?: (path: string, line?: number | null, side?: 'old' | 'new' | null) => void;
    onjumpthread?: (target: UnansweredQuestionNavTarget) => void;
    /** Open the Timeline view (commits and events). */
    ontimeline?: () => void;
    /** Open the AI review view ("Send to review agents"). */
    onreview?: () => void;
    /** The branch row's visible "Check out" (fetch, switch, verify). */
    oncheckout?: () => void;
    checkingOut?: boolean;
    /** Preview deployments found in the checks: open one in Otto Browser. */
    onpreview?: (e: MouseEvent) => void;
  }
  let { pr, checks, checksLoading = false, checksError = null, checksPolling = false, onrefreshchecks, commits, providerName, provider = null, remoteUrl = null, gitlabApiBaseUrl = null, diff = null, diffHead = null, diffBaseSha = null, explicitLastPushAt = null, observedPushEvents = [], repoId, repoLabel, changedPaths = [], revisionAssessment = null, where, onreviewerschanged, onjumpfile, onjumpthread, ontimeline, onreview, oncheckout, checkingOut = false, onpreview }: Props = $props();
  let editing = $state(false);
  const forgeCaps = $derived(
    getForgeReviewCapabilities({
      provider: provider ?? providerName.toLowerCase(),
      remoteUrl,
      gitlabApiBaseUrl,
      headSha: pr.head_sha,
    }),
  );
  const canEdit = $derived(!!repoId && !!onreviewerschanged && pr.state === 'open' && forgeCaps.reviewRequestsAvailable);
  const reviewerVerdicts = $derived(classifyReviewerVerdicts(pr));
  const glyph = (s: string) => (s === 'success' ? 'check' : s === 'failure' ? 'x' : s === 'pending' ? 'clock' : 'dot') as 'check' | 'x' | 'clock' | 'dot';

  const classified = $derived(classifyPrChecks(pr, checks));
  const hasChecksContent = $derived(classified.counts.totalReported > 0 || classified.counts.missingRequired > 0);
  function copyHeadSha(e: MouseEvent, sha: string): void {
    const val = e.shiftKey ? sha : sha.slice(0, 8);
    void copyWithToast(val, e.shiftKey ? 'Full head SHA' : 'Head SHA');
  }
</script>

<DetailsCard label="Pull request details" testid="pr-details-card">
<div class="sc">
  <section class="dc-group sc-doors">
    <div class="dc-line">
      <div class="dc-row dc-static dc-grow" title="{pr.source_branch} → {pr.target_branch}">
        <Icon name="branch" size={14} />
        <span class="dc-label mono" dir="ltr">{pr.source_branch} → {pr.target_branch}</span>
      </div>
      {#if oncheckout}
        <button type="button" class="dc-end-btn" data-testid="pr-checkout" disabled={checkingOut} onclick={oncheckout} title="Check out {pr.source_branch} locally (fetches first)">
          {checkingOut ? 'Checking out…' : 'Check out'}
        </button>
      {/if}
    </div>
    {#if onpreview}
      <button type="button" class="dc-row" onclick={onpreview} title="Open the preview deployment in Otto Browser">
        <Icon name="globe" size={14} /><span class="dc-label">Preview in Browser</span>
      </button>
    {/if}
    {#if ontimeline}
      <button type="button" class="dc-row" onclick={ontimeline} aria-label="Timeline" data-testid="pr-open-timeline">
        <Icon name="clock" size={14} /><span class="dc-label">Timeline{commits ? ` · ${commits.length} ${commits.length === 1 ? 'commit' : 'commits'}` : ''}</span>
      </button>
    {/if}
    {#if onreview}
      <button type="button" class="dc-row" onclick={onreview} aria-label="AI review" title="Send this pull request to the review agents" data-testid="pr-open-review">
        <Icon name="sparkle" size={14} /><span class="dc-label">Send to review agents</span>
      </button>
    {/if}
  </section>
  <section>
    <h3 class="h h-row">Reviewers
      {#if canEdit}
        <button class="sc-edit" data-testid="pr-reviewers-edit" aria-label="Edit reviewers" title="Add or remove reviewers (asks first)"
          onclick={() => (editing = true)}><Icon name="edit" size={12} /></button>
      {:else if pr.state === 'open' && !forgeCaps.reviewRequestsAvailable}
        <Badge tone="neutral" label="Unavailable" title={forgeCaps.unavailableReason ?? 'Review requests unavailable on this forge'} />
      {/if}
    </h3>
    {#if pr.state === 'open' && !forgeCaps.reviewRequestsAvailable && forgeCaps.unavailableReason}
      <p class="dim none" data-testid="pr-reviewers-unavailable">{forgeCaps.unavailableReason}</p>
    {/if}
    {#each reviewerVerdicts.reviewers as r, i (r.name + ':' + i)}
      <div class="sc-row" data-verdict={r.verdict}>
        <PrAvatar name={r.name} url={r.avatarUrl} />
        <span class="ell">{r.name}</span>
        <span class="grow"></span>
        {#if r.verdict === 'approved'}
          <span class="ok" title="Approved{r.reviewedAt ? ` ${rel(r.reviewedAt)}` : ''}"><Icon name="check" size={12} /> Approved</span>
        {:else if r.verdict === 'dismissed_approval'}
          <span class="dismissed" title={r.dismissalNote ?? 'Approval dismissed'}><Icon name="undo" size={12} /> Approval dismissed</span>
        {:else if r.verdict === 'changes_requested'}
          <span class="warn" title="Changes requested{r.reviewedAt ? ` ${rel(r.reviewedAt)}` : ''}"><Icon name="warning" size={12} /> Changes requested</span>
        {:else}
          <span class="dim">{r.verdict === 'commented' ? 'Commented' : 'Pending'}</span>
        {/if}
      </div>
    {:else}
      <p class="dim none">No reviewers yet.</p>
    {/each}
  </section>
  {#if hasChecksContent || checksError || onrefreshchecks}
    <section>
      <h3 class="h h-row">
        <span class="ck-head">
          Checks
          {#if checks && checks.checks.length > 0}<span class="dim">{checks.ci.passed}/{checks.ci.total}</span>{/if}
          {#if classified.counts.missingRequired > 0}<span class="ck-missing-count">· {classified.counts.missingRequired} missing</span>{/if}
          {#if checksPolling}<span class="ck-live" title="Auto-refreshing pending checks for {pr.head_sha?.slice(0, 7) ?? 'this commit'}"><span class="ck-live-dot" aria-hidden="true"></span>live</span>{/if}
        </span>
        {#if onrefreshchecks}
          <button
            type="button"
            class="sc-edit"
            disabled={checksLoading}
            aria-label="Refresh CI checks"
            title="Refresh CI checks"
            onclick={onrefreshchecks}
          ><Icon name="refresh" size={12} /></button>
        {/if}
      </h3>
      {#if checksError}
        <LoadState variant="compact" what="CI checks" error={checksError} loading={checksLoading} empty onretry={onrefreshchecks} />
      {:else if hasChecksContent}
        {#each classified.failing as c, i ('f:' + i)}
          <div class="sc-row" data-check-kind="failing">
            <span class="ck ck-failure" aria-hidden="true"><Icon name={glyph(c.state)} size={12} /></span>
            {#if c.url}
              <button class="sc-link ell" onclick={() => openExternal(c.url)} title="{c.name}: failed">{c.name}</button>
            {:else}
              <span class="ell" title="{c.name}: failed">{c.name}</span>
            {/if}
            <span class="grow"></span>
            <span class="ck-state ck-failure">Failed</span>
          </div>
        {/each}
        {#each classified.missingRequired as m (m.key)}
          <div class="sc-row sc-row-missing" data-check-kind="missing-required" data-testid="pr-missing-check">
            <span class="ck ck-missing" aria-hidden="true"><Icon name="warning" size={12} /></span>
            <span class="ck-missing-body">
              <span class="ell" title={m.detail ? `${m.label} — ${m.detail}` : m.label}>{m.label}</span>
              {#if m.detail}<span class="ck-missing-detail dim">{m.detail}</span>{/if}
            </span>
            <span class="grow"></span>
            <span class="ck-state ck-missing">Missing</span>
          </div>
        {/each}
        {#each classified.pending as c, i ('p:' + i)}
          <div class="sc-row" data-check-kind="pending">
            <span class="ck ck-pending" aria-hidden="true"><Icon name={glyph(c.state)} size={12} /></span>
            {#if c.url}
              <button class="sc-link ell" onclick={() => openExternal(c.url)} title="{c.name}: running">{c.name}</button>
            {:else}
              <span class="ell" title="{c.name}: running">{c.name}</span>
            {/if}
            <span class="grow"></span>
            <span class="ck-state ck-pending">Running</span>
          </div>
        {/each}
        {#each classified.passing as c, i ('s:' + i)}
          <div class="sc-row" data-check-kind="passing">
            <span class="ck ck-success" aria-hidden="true"><Icon name={glyph(c.state)} size={12} /></span>
            {#if c.url}
              <button class="sc-link ell" onclick={() => openExternal(c.url)} title="{c.name}: passed">{c.name}</button>
            {:else}
              <span class="ell" title="{c.name}: passed">{c.name}</span>
            {/if}
          </div>
        {/each}
        {#each classified.other as c, i ('o:' + i)}
          <div class="sc-row" data-check-kind="other">
            <span class="ck ck-{c.state}" aria-hidden="true"><Icon name={glyph(c.state)} size={12} /></span>
            {#if c.url}
              <button class="sc-link ell" onclick={() => openExternal(c.url)} title="{c.name}: {c.state}">{c.name}</button>
            {:else}
              <span class="ell" title="{c.name}: {c.state}">{c.name}</span>
            {/if}
          </div>
        {/each}
      {:else if checksLoading}
        <p class="dim none">Checking CI…</p>
      {:else}
        <p class="dim none">No checks reported.</p>
      {/if}
    </section>
  {/if}
  <PrMergeChecks {pr} {revisionAssessment} />
  <PrInsightsPanel
    {repoId}
    {pr}
    {commits}
    {checks}
    {diff}
    {diffHead}
    {explicitLastPushAt}
    {observedPushEvents}
    {onjumpfile}
    {onjumpthread}
    {ontimeline}
  />
  <PrReviewerCoverageCard {repoId} {pr} {diff} {changedPaths} baseSha={diffBaseSha} />
  {#if repoId}
    <PrDependenciesCard {repoId} {repoLabel} {pr} />
  {/if}
  {#if (pr.labels ?? []).length > 0}
    <section>
      <h3 class="h">Labels</h3>
      <div class="labels">{#each pr.labels ?? [] as l (l)}<span class="chip">{l}</span>{/each}</div>
    </section>
  {/if}
  <section>
    <h3 class="h">Details</h3>
    <dl class="dl">
      <dt>Provider</dt><dd>{providerName}</dd>
      {#if commits}<dt>Commits</dt><dd>{commits.length}</dd>{/if}
      {#if pr.head_sha}
        <dt>Head</dt>
        <dd>
          <button
            type="button"
            class="sc-link mono"
            title="Copy {pr.head_sha.slice(0, 8)} (Shift-click to copy full SHA {pr.head_sha})"
            aria-label="Copy head SHA {pr.head_sha.slice(0, 8)}"
            onclick={(e) => copyHeadSha(e, pr.head_sha!)}
          >{pr.head_sha.slice(0, 8)}</button>
        </dd>
      {/if}
      {#if pr.created_at}<dt>Opened</dt><dd title={formatDateTime(pr.created_at)}>{rel(pr.created_at)}</dd>{/if}
    </dl>
  </section>
</div>
</DetailsCard>

{#if editing && repoId}
  <PrReviewersEdit {repoId} number={pr.number} current={currentReviewers(pr)} where={where ?? `PR #${pr.number}`} {providerName} provider={provider} remoteUrl={remoteUrl} {gitlabApiBaseUrl} prAuthor={pr.author} headSha={pr.head_sha ?? null}
    onclose={() => (editing = false)} onsaved={() => { editing = false; onreviewerschanged?.(); }} />
{/if}

<style>
  .sc { display: flex; flex-direction: column; gap: 18px; font-size: var(--fs-s); min-width: 0; padding-block-end: 14px; }
  .sc > section:not(.sc-doors) { padding-inline: 14px; }
  .sc-doors { border-block-end: 1px solid var(--border); }
  .h {
    margin: 0 0 8px;
    font-size: var(--fs-xs);
    font-weight: 600;
    text-transform: uppercase;
    letter-spacing: .06em;
    color: var(--text-dim);
  }
  .h-row { display: flex; align-items: center; justify-content: space-between; gap: 6px; }
  .sc-edit { background: none; border: none; padding: 4px; margin: -4px; color: var(--text-dim); cursor: pointer; display: inline-flex; border-radius: var(--radius-s); }
  .sc-edit:hover, .sc-edit:focus-visible { color: var(--text); }
  @media (pointer: coarse) { .sc-edit { padding: 8px; margin: -8px; } }
  .sc-row { display: flex; align-items: center; gap: 8px; padding-block: 4px; min-width: 0; }
  .ell { min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; text-align: start; }
  .ok { display: inline-flex; align-items: center; gap: 4px; color: var(--success); font-size: var(--fs-xs); white-space: nowrap; }
  .dismissed { display: inline-flex; align-items: center; gap: 4px; color: var(--info); font-size: var(--fs-xs); white-space: nowrap; }
  .warn { display: inline-flex; align-items: center; gap: 4px; color: var(--warning); font-size: var(--fs-xs); white-space: nowrap; }
  .none { font-size: var(--fs-s); margin: 0; }
  .ck { display: inline-flex; flex: none; }
  .ck-head { display: inline-flex; align-items: center; gap: 6px; flex-wrap: wrap; }
  .ck-missing-count { color: var(--warning); text-transform: none; letter-spacing: 0; font-weight: 500; }
  .ck-live { display: inline-flex; align-items: center; gap: 4px; color: var(--accent-text); text-transform: none; letter-spacing: 0; font-weight: 500; }
  .ck-live-dot { width: 6px; height: 6px; border-radius: 999px; background: var(--accent); display: inline-block; flex: none; }
  .ck-state { font-size: var(--fs-xs); white-space: nowrap; flex: none; }
  .sc-row-missing { align-items: flex-start; }
  .ck-missing-body { display: flex; flex-direction: column; min-width: 0; }
  .ck-missing-detail { font-size: var(--fs-xs); overflow-wrap: anywhere; }
  .ck-success { color: var(--success); }
  .ck-failure { color: var(--danger); }
  .ck-pending { color: var(--info); }
  .ck-missing { color: var(--warning); }
  .ck-skipped, .ck-neutral { color: var(--text-dim); }
  .labels { display: flex; flex-wrap: wrap; gap: 4px; }
  .dl { display: grid; grid-template-columns: auto 1fr; gap: 4px 12px; margin: 0; }
  .dl dt { color: var(--text-dim); }
  .dl dd { margin: 0; min-width: 0; overflow: hidden; text-overflow: ellipsis; }
  .sc-link { background: none; border: none; padding: 0; color: var(--accent-text); cursor: pointer; font: inherit; }
  .sc-link:hover { text-decoration: underline; }
</style>
