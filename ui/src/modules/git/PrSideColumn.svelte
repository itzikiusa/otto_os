<script lang="ts">
  import { formatDateTime } from '../../lib/intlCache';
  // The pull request's ONE details card (lib DetailsCard, patterns.md "Details
  // card"), heading the PR workspace's Detail pane: branch, the timeline and
  // the review agents (the page's other views), reviewers, CI checks, merge
  // checks, labels, facts.
  import type { PrChecksResp, PrCommit, PrDetail } from '../../lib/api/types';
  import Icon from '../../lib/components/Icon.svelte';
  import DetailsCard from '../../lib/components/DetailsCard.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import { copyWithToast } from '../../lib/clipboard';
  import { openExternal } from '../../lib/external';
  import { rel } from '../../lib/stores/now.svelte';
  import PrAvatar from './PrAvatar.svelte';
  import PrMergeChecks from './PrMergeChecks.svelte';
  import PrReviewersEdit from './PrReviewersEdit.svelte';
  import { currentReviewers } from './pr-reviewers-edit';

  interface Props {
    pr: PrDetail;
    checks: PrChecksResp | null;
    checksLoading?: boolean;
    checksError?: string | null;
    onrefreshchecks?: () => void;
    commits: PrCommit[] | null;
    providerName: string;
    /** With these, an open PR's reviewers can be edited (PrReviewersEdit). */
    repoId?: string;
    /** The confirm's "Where" line. */
    where?: string;
    onreviewerschanged?: () => void;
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
  let { pr, checks, checksLoading = false, checksError = null, onrefreshchecks, commits, providerName, repoId, where, onreviewerschanged, ontimeline, onreview, oncheckout, checkingOut = false, onpreview }: Props = $props();
  let editing = $state(false);
  const canEdit = $derived(!!repoId && !!onreviewerschanged && pr.state === 'open');
  const glyph = (s: string) => (s === 'success' ? 'check' : s === 'failure' ? 'x' : s === 'pending' ? 'clock' : 'dot') as 'check' | 'x' | 'clock' | 'dot';

  /** Order CI checks failing → pending → passed → neutral/skipped so problems surface first. */
  function checkRank(state: string): number {
    if (state === 'failure') return 0;
    if (state === 'pending') return 1;
    if (state === 'success') return 2;
    return 3;
  }
  const sortedChecks = $derived.by(() =>
    checks ? [...checks.checks].sort((a, b) => checkRank(a.state) - checkRank(b.state)) : [],
  );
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
      {/if}
    </h3>
    {#each pr.reviewers as r, i (i)}
      <div class="sc-row">
        <PrAvatar name={r.name} url={r.avatar_url} />
        <span class="ell">{r.name}</span>
        <span class="grow"></span>
        {#if r.approved}
          <span class="ok" title="Approved{r.reviewed_at ? ` ${rel(r.reviewed_at)}` : ''}"><Icon name="check" size={12} /> Approved</span>
        {:else if r.changes_requested}
          <span class="warn" title="Changes requested{r.reviewed_at ? ` ${rel(r.reviewed_at)}` : ''}"><Icon name="warning" size={12} /> Changes requested</span>
        {:else}
          <span class="dim">Pending</span>
        {/if}
      </div>
    {:else}
      {#each pr.approved_by as name, i (i)}
        <div class="sc-row"><PrAvatar {name} /><span class="ell">{name}</span><span class="grow"></span><span class="ok"><Icon name="check" size={12} /> Approved</span></div>
      {:else}
        <p class="dim none">No reviewers yet.</p>
      {/each}
    {/each}
  </section>
  {#if (checks && checks.checks.length > 0) || checksError || onrefreshchecks}
    <section>
      <h3 class="h h-row">
        <span>Checks {#if checks && checks.checks.length > 0}<span class="dim">{checks.ci.passed}/{checks.ci.total}</span>{/if}</span>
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
      {:else if sortedChecks.length > 0}
        {#each sortedChecks as c, i (i)}
          <div class="sc-row">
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
  <PrMergeChecks {pr} />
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
  <PrReviewersEdit {repoId} number={pr.number} current={currentReviewers(pr)} where={where ?? `PR #${pr.number}`} {providerName}
    onclose={() => (editing = false)} onsaved={() => { editing = false; onreviewerschanged?.(); }} />
{/if}

<style>
  .sc { display: flex; flex-direction: column; gap: 18px; font-size: var(--fs-s); min-width: 0; padding-block-end: 14px; }
  .sc > :global(section:not(.sc-doors)) { padding-inline: 14px; }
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
  .warn { display: inline-flex; align-items: center; gap: 4px; color: var(--warning); font-size: var(--fs-xs); white-space: nowrap; }
  .none { font-size: var(--fs-s); margin: 0; }
  .ck { display: inline-flex; flex: none; }
  .ck-success { color: var(--success); }
  .ck-failure { color: var(--danger); }
  .ck-pending { color: var(--warning); }
  .ck-skipped, .ck-neutral { color: var(--text-dim); }
  .labels { display: flex; flex-wrap: wrap; gap: 4px; }
  .dl { display: grid; grid-template-columns: auto 1fr; gap: 4px 12px; margin: 0; }
  .dl dt { color: var(--text-dim); }
  .dl dd { margin: 0; min-width: 0; overflow: hidden; text-overflow: ellipsis; }
  .sc-link { background: none; border: none; padding: 0; color: var(--accent-text); cursor: pointer; font: inherit; }
  .sc-link:hover { text-decoration: underline; }
</style>
