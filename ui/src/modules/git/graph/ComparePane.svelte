<script lang="ts">
  // Compare two refs (G-162, OT-13.06, OT-13.12) in History's Detail pane:
  // uses patch-equivalence comparison (`--cherry-mark`) to exclude cherry-picked
  // commits when toggled on, and keeps pinned bases explicit across checkouts
  // and side swaps.
  import type { DiffResp } from '../../../lib/api/types';
  import { api } from '../../../lib/api/client';
  import { loadErrorText } from '../../../lib/loadError';
  import { repoDiffFileLoader } from '../../../lib/diff/diff-load';
  import { gitBridge } from '../../../lib/diff/gitBridge.svelte';
  import DiffViewer from '../../../lib/diff/DiffViewer.svelte';
  import LoadState from '../../../lib/components/LoadState.svelte';
  import Icon from '../../../lib/components/Icon.svelte';
  import Badge from '../../../lib/components/Badge.svelte';
  import {
    buildCherryComparison,
    type CherryAwareComparison,
  } from '../gitWorktreeBranchInsights';
  import {
    clearPinnedComparisonBase,
    loadPinnedComparisonBase,
    planSwapComparisonSides,
    resolvePinnedComparisonPair,
    savePinnedComparisonBase,
    type PinnedComparisonBase,
  } from '../gitWorktreeGraphWipInsights';

  interface DaemonCherryCommit {
    sha: string;
    short_sha: string;
    author: string;
    timestamp: number;
    subject: string;
    side: 'base' | 'head' | 'cherry_equivalent';
  }
  interface DaemonCherryCompareResp {
    comparison: {
      base: string;
      head: string;
      unique_to_base: DaemonCherryCommit[];
      unique_to_head: DaemonCherryCommit[];
      excluded_cherry_picks: DaemonCherryCommit[];
    };
    diff: DiffResp;
    unique_head_paths: string[];
  }

  let { repoId, base, rev }: { repoId: string; base: string; rev: string } = $props();

  let pinned = $state<PinnedComparisonBase | null>(null);
  let excludeCherryPicks = $state(true);

  $effect(() => {
    pinned = loadPinnedComparisonBase(repoId);
  });

  const pair = $derived(resolvePinnedComparisonPair(pinned, base, rev));
  const effectiveBase = $derived(pair.base);
  let cherryComparison = $state.raw<CherryAwareComparison | null>(null);
  const diffTarget = $derived(
    excludeCherryPicks && (cherryComparison?.excludedCherryPicks.length ?? 0) > 0
      ? `range:${effectiveBase}..${rev}`
      : `range:${effectiveBase}...${rev}`,
  );
  let diff = $state.raw<DiffResp | null>(null);
  let error = $state<string | null>(null);
  let retry = $state(0);

  function togglePinBase(): void {
    if (pinned && pinned.baseRef === effectiveBase) {
      clearPinnedComparisonBase(repoId);
      pinned = null;
    } else {
      pinned = savePinnedComparisonBase(repoId, effectiveBase);
    }
  }

  function swapSides(): void {
    const plan = planSwapComparisonSides(pinned, effectiveBase, rev);
    if (plan.nextPinnedBase) {
      pinned = savePinnedComparisonBase(repoId, plan.nextPinnedBase);
    }
    gitBridge.openFileTool({
      kind: 'compare',
      repoId,
      path: '',
      base: plan.nextBase,
      rev: plan.nextRev,
    });
  }

  function mapCommit(c: DaemonCherryCommit) {
    return {
      sha: c.sha,
      shortSha: c.short_sha,
      author: c.author,
      timestamp: c.timestamp,
      subject: c.subject,
      side: c.side,
    };
  }

  $effect(() => {
    const id = repoId;
    const b = effectiveBase;
    const h = rev;
    const excl = excludeCherryPicks;
    void retry;
    const ctl = new AbortController();
    diff = null;
    cherryComparison = null;
    error = null;
    const url = `/repos/${encodeURIComponent(id)}/compare/cherry-aware?base=${encodeURIComponent(b)}&head=${encodeURIComponent(h)}&exclude_cherry_picks=${excl}`;
    api
      .get<DaemonCherryCompareResp>(url, ctl.signal)
      .then((res) => {
        if (ctl.signal.aborted) return;
        cherryComparison = buildCherryComparison(
          res.comparison.base,
          res.comparison.head,
          res.comparison.unique_to_base.map(mapCommit),
          res.comparison.unique_to_head.map(mapCommit),
          res.comparison.excluded_cherry_picks.map(mapCommit),
        );
        diff = res.diff;
      })
      .catch(() => {
        if (ctl.signal.aborted) return;
        // Fallback for older daemons without `/compare/cherry-aware`
        const fallbackTarget = `range:${b}...${h}`;
        api
          .get<DiffResp>(`/repos/${encodeURIComponent(id)}/diff?target=${encodeURIComponent(fallbackTarget)}&summary=true`, ctl.signal)
          .then(
            (d) => { if (!ctl.signal.aborted) diff = d; },
            (e) => { if (!ctl.signal.aborted) error = loadErrorText(e); },
          );
      });
    return () => ctl.abort();
  });
</script>

<div class="cmp">
  <div class="cmp-head">
    <span class="mono cmp-refs" title={pair.note}>{effectiveBase} … {rev}</span>
    {#if pair.isPinned}
      <Badge tone="accent" label="Pinned base" title={pair.note} />
    {/if}
    <button
      type="button"
      class="btn small ghost"
      aria-pressed={pair.isPinned}
      title={pair.isPinned ? `Unpin base ${effectiveBase}` : `Pin ${effectiveBase} as comparison base across checkouts`}
      onclick={togglePinBase}
    >{pair.isPinned ? 'Unpin base' : 'Pin base'}</button>
    <button
      type="button"
      class="btn small ghost"
      aria-pressed={excludeCherryPicks}
      data-testid="compare-cherry-toggle"
      title="Exclude patch-equivalent cherry-picks when comparing branches"
      onclick={() => (excludeCherryPicks = !excludeCherryPicks)}
    >{excludeCherryPicks ? 'Cherry-picks excluded' : 'Include cherry-picks'}</button>
    <button
      class="icon-btn"
      title={pair.isPinned ? `Swap sides (re-pins base to ${rev})` : 'Swap sides'}
      aria-label="Swap sides"
      onclick={swapSides}
    ><Icon name="swap" size={12} /></button>
  </div>
  {#if cherryComparison}
    <div class="cmp-cherry-summary" data-testid="compare-cherry-summary">
      <span>{cherryComparison.summary}</span>
      {#if excludeCherryPicks && cherryComparison.excludedCherryPicks.length > 0}
        <Badge tone="info" variant="outline" label={`${cherryComparison.excludedCherryPicks.length} cherry-pick omitted`} />
      {/if}
    </div>
  {/if}
  {#if !diff || diff.files.length === 0}
    <LoadState what="the comparison" variant="panel" loading={!diff && !error} {error} empty={!!diff} onretry={() => retry++} />
  {:else}
    <DiffViewer {diff} {repoId} loadFile={repoDiffFileLoader(repoId, diffTarget)} stateKey="compare:{repoId}:{diffTarget}:{excludeCherryPicks ? 'nocherry' : 'all'}" />
  {/if}
</div>

<style>
  .cmp { display: flex; flex-direction: column; min-height: 0; flex: 1; }
  .cmp-head { display: flex; flex-wrap: wrap; align-items: center; gap: 6px; padding: 6px 10px; border-block-end: 1px solid var(--border); }
  .cmp-refs { min-inline-size: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; font-size: var(--fs-s); margin-inline-end: auto; }
  .cmp-cherry-summary { display: flex; flex-wrap: wrap; align-items: center; justify-content: space-between; gap: 6px; padding: 4px 10px; font-size: var(--fs-xs); color: var(--text-dim); background: var(--surface); border-block-end: 1px solid var(--border); }
</style>
