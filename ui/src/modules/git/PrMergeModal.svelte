<script lang="ts">
  import { announceShown } from '../../lib/announce.svelte';
  import { plural } from '../../lib/plural';
  // Merge confirmation for a hosted PR. Nothing merges until the user clicks
  // Merge here — and the modal first shows everything that argues against it:
  // per-check CI, approvals, mergeability, open blocker findings, and the two
  // facts only the local checkout knows (unpushed commits, branch freshness).
  // Blocking reasons disable Merge until "Merge anyway" is ticked.
  import { onDestroy, untrack } from 'svelte';
  import { api, ApiError } from '../../lib/api/client';
  import type { MergeStrategy, PrChecksResp, PrCommit, PrDetail, PrReadiness } from '../../lib/api/types';
  import { router } from '../../lib/router.svelte';
  import { toasts } from '../../lib/toast.svelte';
  import { loadErrorText } from '../../lib/loadError';
  import { openExternal } from '../../lib/external';
  import Modal from '../../lib/components/Modal.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import Icon, { type IconName } from '../../lib/components/Icon.svelte';
  import { pinnedHead } from './pr-cache';
  import { unseenHead, type UnseenHead } from './pr-merge-gate';
  import { lastStrategy, mergeStrategies, rememberStrategy } from './pr-merge-strategy';
  import { mergeCheckReasons } from './pr-merge-checks';
  import PrMergeUnseen from './PrMergeUnseen.svelte';
  import { invalidateFocusPrs } from './focusPrHelpers';

  interface Props {
    repoId: string;
    number: number;
    pr: PrDetail;
    onclose: () => void;
    onmerged: () => void;
    /** The PR moved under the modal (a pinned merge 409'd): the parent should
     *  re-read its own (now stale) copy of the PR. */
    onstale?: () => void;
    /** Pre-selected strategy (the PR header's ⋯ "Squash and merge" etc.). */
    initialStrategy?: MergeStrategy;
    /** The head the PR's diff view was loaded at — what the user actually read
     *  ('' / omitted = no diff loaded, nothing to compare). */
    reviewedHead?: string | null;
    /** Close the dialog and reload the PR + its diff ("Reload the diff"). */
    onreload?: () => void;
    /** The repo's forge (`github` | `bitbucket` | `gitlab`): strategy labels
     *  say what that forge actually does. */
    provider?: string | null;
  }
  let { repoId, number, pr, onclose, onmerged, onstale, initialStrategy, reviewedHead = null, onreload, provider = null }: Props = $props();

  let disposed = false;
  onDestroy(() => { disposed = true; });

  let strategy: MergeStrategy = $state(untrack(() => initialStrategy ?? lastStrategy(repoId)) ?? 'merge');
  let deleteSource = $state(false);
  let mergeAnyway = $state(false);
  let merging = $state(false);
  let error = $state<string | null>(null);

  // Both probes are best-effort, but a failed probe is NOT "all clear": the
  // row reads "Unavailable" with a Retry, and Merge needs "Merge anyway" until
  // CI / readiness could actually be verified.
  let checks = $state.raw<PrChecksResp | null>(null);
  let checksLoading = $state(true);
  let checksError = $state(false);
  let readiness = $state.raw<PrReadiness | null>(null);
  let readinessLoading = $state(true);
  let readinessError = $state(false);
  // Bumped by Retry to re-run the probes.
  let probeTick = $state(0);

  // The head the merge is PINNED to, read by the modal itself (S15-305): `pr`
  // is the parent's copy, possibly minutes old. Read it BEFORE and AFTER the
  // checks/readiness probes (G-342): only a head that did not move meanwhile is
  // the one those rows describe; a move re-runs the probes. The fresh read's
  // state also tells a PR merged or closed meanwhile (G-357).
  let liveHead = $state<string | null>(null);
  let liveDetail = $state.raw<PrDetail | null>(null);
  const detail = $derived(liveDetail ?? pr);
  let liveState = $state<string | null>(null);
  let headLoading = $state(true);
  let headMoves = 0;
  $effect(() => {
    void probeTick;
    let live = true;
    void probe(repoId, number, () => live && !disposed);
    return () => { live = false; };
  });
  async function probe(id: string, n: number, alive: () => boolean): Promise<void> {
    headLoading = checksLoading = readinessLoading = true;
    checksError = readinessError = false;
    // Retry can change the destination, blockers and unseen commit set.
    mergeAnyway = ackUnseen = false;
    unseenCommits = null;
    // Unreadable: fall back to the parent's head — the daemon still refuses a
    // merge whose head moved, so this can only fail closed.
    const head = () => api.get<PrDetail>(`/repos/${encodeURIComponent(id)}/prs/${n}?fresh=true`, undefined, { noDedupe: true }).then((r) => r, () => null);
    const before = await head();
    if (!alive()) return;
    const [c, r] = await Promise.allSettled([
      api.get<PrChecksResp>(`/repos/${encodeURIComponent(id)}/prs/${n}/checks`, undefined, { noDedupe: true }),
      api.get<PrReadiness>(`/repos/${encodeURIComponent(id)}/prs/${n}/readiness`, undefined, { noDedupe: true }),
    ]);
    if (!alive()) return;
    const after = await head();
    if (!alive()) return;
    checks = c.status === 'fulfilled' ? c.value : null;
    checksError = c.status === 'rejected';
    readiness = r.status === 'fulfilled' ? r.value : null;
    readinessError = r.status === 'rejected';
    checksLoading = readinessLoading = false;
    liveState = after?.state ?? null;
    const moved = (before?.head_sha ?? null) !== (after?.head_sha ?? null)
      || before?.target_branch !== after?.target_branch || before?.source_branch !== after?.source_branch;
    if (moved && headMoves++ < 2) {
      probeTick++;
      return;
    }
    // Still moving (an agent pushing): the rows describe no known head, so CI
    // reads "Unavailable" with Retry and Merge needs "Merge anyway".
    if (moved) {
      checks = null;
      checksError = true;
    } else headMoves = 0;
    liveDetail = after;
    liveHead = after?.head_sha ?? null;
    headLoading = false;
  }
  const pinSha = $derived(pinnedHead(liveHead, pr.head_sha ?? null));
  const gone = $derived(liveState && liveState !== 'open' ? (liveState === 'merged' ? 'merged' : 'closed') : null);

  // A push after the diff was read (not just during this dialog): Merge waits
  // for "including changes I have not reviewed". The commit list is read only
  // then, to say how many commits you haven't seen. `reviewed` is fixed at
  // open: a 409 makes the parent reload its diff in the background, which
  // must not count as having read it.
  const reviewed = untrack(() => reviewedHead);
  let unseenCommits = $state.raw<PrCommit[] | null>(null);
  let ackUnseen = $state(false);
  const unseen: UnseenHead = $derived(headLoading ? { moved: false, count: null } : unseenHead(pinSha, reviewed, unseenCommits));
  $effect(() => {
    if (!unseen.moved || unseenCommits) return;
    const id = repoId;
    const n = number;
    let live = true;
    void api.get<PrCommit[]>(`/repos/${encodeURIComponent(id)}/prs/${n}/commits`).then((c) => { if (live && !disposed) unseenCommits = c; }).catch(() => {});
    return () => { live = false; };
  });

  const blockers = $derived(readiness?.review?.unresolved_blocker_count ?? 0);
  const mergeable = $derived(readiness?.mergeable ?? detail.mergeable ?? null);

  // What argues against merging. Empty ⇒ Merge is enabled outright.
  const reasons = $derived(mergeReasons());
  function mergeReasons(): string[] {
    const running = checks?.checks.filter((c) => c.state === 'pending').length ?? 0;
    const unpushed = readiness?.unpushed ?? 0;
    return [
      checks?.ci.state === 'failure' ? 'CI failing' : null,
      // Merging while checks still run is how main goes red (G-354).
      running > 0 ? `${plural(running, 'check')} still running` : checks?.ci.state === 'pending' ? 'Checks still running' : null,
      // The PR would merge without the commits only this checkout has (G-356).
      unpushed > 0 ? plural(unpushed, 'unpushed local commit') : null,
      mergeable === false ? 'Not mergeable' : null,
      blockers > 0 ? plural(blockers, 'blocker finding') : null,
      checksError || readinessError || checks?.ci.state === 'unknown' ? 'Unable to verify CI / readiness' : null,
      // The forge's own merge checks + open tasks (CI ones are the row above).
      ...mergeCheckReasons(detail),
    ].filter((r): r is string => r !== null);
  }
  const loading = $derived(checksLoading || readinessLoading || headLoading);
  const canMerge = $derived(!merging && !loading && (reasons.length === 0 || mergeAnyway) && (!unseen.moved || ackUnseen));

  const FRESHNESS: Record<string, string> = {
    fresh: 'Up to date with the target branch',
    behind: 'Behind the target branch',
    unknown: 'Unknown (branch not checked out locally)',
  };

  const strategyOptions = $derived(mergeStrategies(provider));
  const selectedStrategyHint = $derived(strategyOptions.find((o) => o.value === strategy)?.hint ?? '');
  function checkRank(state: string): number {
    if (state === 'failure') return 0;
    if (state === 'pending') return 1;
    if (state === 'success') return 2;
    return 3;
  }
  const sortedChecks = $derived.by(() =>
    checks ? [...checks.checks].sort((a, b) => checkRank(a.state) - checkRank(b.state)) : [],
  );

  function checkIcon(state: string): { icon: IconName; cls: string } {
    if (state === 'success') return { icon: 'check', cls: 'ok' };
    if (state === 'failure') return { icon: 'x', cls: 'bad' };
    if (state === 'skipped' || state === 'neutral') return { icon: 'dot', cls: 'dim' };
    // Anything else is still pending / in progress — waiting on CI.
    return { icon: 'clock', cls: 'warn' };
  }

  /** Persist the Review tab and route to the PR — PrDetail honours the stored
   *  tab when this modal closes, so the blockers link lands on the findings. */
  function openReview(): void {
    try {
      localStorage.setItem(`otto_pr_tab_${repoId}_${number}`, 'review');
    } catch {
      /* private mode — the route still moves */
    }
    router.go(`git/${repoId}/pr/${number}`);
    onclose();
  }

  async function doMerge(): Promise<void> {
    if (!canMerge) return;
    const mergedNumber = number;
    merging = true;
    error = null;
    try {
      // Pin the merge to the head these checks/readiness rows describe: a push
      // while the modal is open must 409, not merge unreviewed commits.
      await api.post(`/repos/${encodeURIComponent(repoId)}/prs/${number}/merge`, {
        strategy,
        delete_source_branch: deleteSource,
        ...(pinSha ? { expected_head_sha: pinSha } : {}),
      });
      rememberStrategy(repoId, strategy);
      toasts.success('PR merged', `#${mergedNumber}`);
      invalidateFocusPrs();
      if (!disposed) onmerged();
    } catch (e) {
      // Keep the provider's own words — "Required status check failing" and
      // friends are the actionable text.
      const moved = e instanceof ApiError && e.status === 409 && /head|changed|sha/i.test(e.message);
      const detail = moved
        ? 'The pull request changed since these checks ran (new commits were pushed). The checks below were re-read for the new head — review them, then merge again.'
        : loadErrorText(e);
      if (disposed) toasts.error(`Couldn’t merge PR #${mergedNumber}`, detail);
      else error = detail;
      // Recover instead of dead-ending: re-read the head + probes here, and let
      // the parent refresh its stale copy. Merge stays a fresh, explicit click.
      if (moved && !disposed) {
        mergeAnyway = false;
        ackUnseen = false;
        unseenCommits = null;
        probeTick++;
        onstale?.();
      }
    } finally {
      merging = false;
    }
  }
</script>

<Modal title="Merge pull request" width={520} dismissable={!merging} {onclose}>
  <div class="body">
    <div class="prline">
      <span class="dim">#{number}</span>
      <span class="ptitle">{detail.title}</span>
    </div>
    <div class="flow mono dim">
      {detail.source_branch} <span class="dir-arrow">→</span> {detail.target_branch}
      {#if pinSha}<span title="The merge is pinned to this head commit">· at {pinSha.slice(0, 7)}</span>{/if}
    </div>

    {#if gone}
      <p use:announceShown={{ text: `This pull request was ${gone} meanwhile.` }}>This pull request was {gone} meanwhile — there is nothing to merge.</p>
    {:else}
    {#if unseen.moved}
      <PrMergeUnseen {unseen} bind:ack={ackUnseen} disabled={merging} onreload={() => (onreload ?? onclose)()} />
    {/if}

    <!-- readiness rows -->
    <div class="rows">
      <div class="row-item">
        <span class="rlabel">CI</span>
        <span class="rvalue">
          {#if checksLoading}
            <span class="spinner" role="img" aria-label="Loading checks" title="Loading checks"></span>
          {:else if checksError || checks === null}
            <LoadState variant="compact" what="CI checks" errorTitle="Unavailable" error="Couldn’t load CI checks." empty onretry={() => probeTick++} />
          {:else if checks.checks.length === 0}
            <span class="dim">No checks reported</span>
          {:else}
            <span class="checks">
              {#each sortedChecks as c, i (i)}
                {@const ic = checkIcon(c.state)}
                {#if c.url}
                  <button
                    class="check link {ic.cls}"
                    title="{c.name} — {c.state}"
                    onclick={() => void openExternal(c.url)}
                  >
                    <span class="glyph"><Icon name={ic.icon} size={12} /></span>{c.name}
                  </button>
                {:else}
                  <span class="check {ic.cls}" title="{c.name} — {c.state}">
                    <span class="glyph"><Icon name={ic.icon} size={12} /></span>{c.name}
                  </span>
                {/if}
              {/each}
            </span>
          {/if}
        </span>
      </div>

      <div class="row-item">
        <span class="rlabel">Approvals</span>
        <span class="rvalue">
          {#if readinessLoading}<span class="spinner" role="img" aria-label="Loading approvals" title="Loading approvals"></span>
          {:else if readinessError || readiness === null}
            <LoadState variant="compact" what="approvals" errorTitle="Unavailable" error="Couldn’t load approvals." empty onretry={() => probeTick++} />
          {:else}{readiness.approvals}{/if}
        </span>
      </div>

      <div class="row-item">
        <span class="rlabel">Mergeable</span>
        <span class="rvalue">
          {#if mergeable === true}<span class="ok">Yes</span>
          {:else if mergeable === false}<span class="bad">No — resolve the conflicts first</span>
          {:else}<span class="dim">Unknown</span>{/if}
        </span>
      </div>

      <div class="row-item">
        <span class="rlabel">Open blockers</span>
        <span class="rvalue">
          {#if readinessLoading}<span class="spinner" role="img" aria-label="Loading blockers" title="Loading blockers"></span>
          {:else if readiness?.review}
            <span class:bad={blockers > 0}>{blockers}</span>
            <span class="dim">of {readiness.review.unresolved_total} unresolved</span>
            <button class="linkbtn" onclick={openReview}>Open review</button>
          {:else if readinessError}
            <span class="warn">Unavailable</span>
          {:else}
            <span class="dim">No review run</span>
          {/if}
        </span>
      </div>

      {#if readiness && readiness.unpushed !== null}
        <div class="row-item">
          <span class="rlabel">Unpushed local commits</span>
          <span class="rvalue" class:bad={readiness.unpushed > 0}>{readiness.unpushed}</span>
        </div>
      {/if}

      {#if readiness}
        <div class="row-item">
          <span class="rlabel">Freshness</span>
          <span class="rvalue" class:bad={readiness.branch_freshness === 'behind'}>
            {FRESHNESS[readiness.branch_freshness] ?? readiness.branch_freshness}
          </span>
        </div>
      {/if}
    </div>

    <!-- merge options -->
    <div class="opts">
      <div class="opt-group">
        <label class="opt">
          <span class="rlabel">Strategy</span>
          <select class="input" bind:value={strategy} style="width: 140px">
            {#each strategyOptions as o (o.value)}<option value={o.value} title={o.hint}>{o.label}</option>{/each}
          </select>
        </label>
        {#if selectedStrategyHint}
          <p class="dim strategy-hint">{selectedStrategyHint}</p>
        {/if}
      </div>
      <label class="check-opt">
        <input type="checkbox" bind:checked={deleteSource} />
        <span>Delete source branch after merge</span>
      </label>
      {#if reasons.length > 0}
        <label class="check-opt anyway">
          <input type="checkbox" bind:checked={mergeAnyway} disabled={loading || merging} />
          <span>Merge anyway</span>
        </label>
      {/if}
    </div>

    {#if error}
      <div class="err" use:announceShown={{ text: `Couldn’t merge. ${error}`, assertive: true }}><Icon name="warning" size={14} /><span>Couldn’t merge. {error}</span></div>
    {/if}
    <p class="who dim">
      Merges <span class="mono">{detail.source_branch}</span> into <span class="mono">{detail.target_branch}</span> on the provider.
      Everyone with access to the repository sees it, and it can’t be undone from Otto.
    </p>
    {/if}
  </div>

  {#snippet footer()}
    <div class="foot">
      {#if reasons.length > 0 && !gone}
        <span class="reasons" class:muted={mergeAnyway}>{reasons.join(' · ')}</span>
      {/if}
      <span class="grow"></span>
      {#if gone}
        <button class="btn primary" onclick={() => { onstale?.(); onclose(); }}>Close</button>
      {:else}
      <button class="btn ghost" onclick={onclose} disabled={merging}>Cancel</button>
      <button class="btn primary" onclick={doMerge} disabled={!canMerge}>
        <Icon name="merge" size={12} />
        {merging ? 'Merging…' : 'Merge pull request'}
      </button>
      {/if}
    </div>
  {/snippet}
</Modal>

<style>
  .who {
    margin: 10px 0 0;
    font-size: var(--fs-xs);
  }
  .body {
    display: flex;
    flex-direction: column;
    gap: 12px;
  }
  .prline {
    display: flex;
    align-items: baseline;
    gap: 6px;
    font-size: var(--fs-m);
  }
  .ptitle {
    font-weight: 600;
    overflow-wrap: anywhere;
  }
  .flow {
    font-size: var(--fs-xs);
  }
  /* source→target separator mirrors in place under RTL. */
  .dir-arrow {
    display: inline-block;
  }
  :global([dir='rtl']) .dir-arrow {
    transform: scaleX(-1);
  }
  .rows {
    display: flex;
    flex-direction: column;
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    overflow: hidden;
  }
  .row-item {
    display: flex;
    align-items: baseline;
    gap: 10px;
    padding: 6px 10px;
    font-size: var(--fs-s);
  }
  .row-item + .row-item {
    border-top: 1px solid var(--border);
  }
  .rlabel {
    flex: 0 0 168px;
    color: var(--text-dim);
    font-size: var(--fs-xs);
  }
  .rvalue {
    display: flex;
    align-items: baseline;
    flex-wrap: wrap;
    gap: 6px;
    min-width: 0;
  }
  .checks {
    display: flex;
    flex-wrap: wrap;
    gap: 4px 10px;
  }
  .check {
    display: inline-flex;
    align-items: baseline;
    gap: 4px;
    font-size: var(--fs-xs);
    overflow-wrap: anywhere;
  }
  .check.link {
    background: none;
    border: none;
    padding: 0;
    color: inherit;
    cursor: pointer;
    text-decoration: underline;
    text-underline-offset: 2px;
  }
  .glyph {
    display: inline-flex;
    margin-inline-end: 2px;
  }
  .ok {
    color: var(--success);
  }
  .bad {
    color: var(--danger);
  }
  .warn {
    color: var(--warning);
  }
  .dim {
    color: var(--text-dim);
  }
  .linkbtn {
    background: none;
    border: none;
    padding: 0;
    color: var(--accent-text);
    cursor: pointer;
    font-size: var(--fs-xs);
    text-decoration: underline;
    text-underline-offset: 2px;
  }
  .opts {
    display: flex;
    flex-direction: column;
    gap: 8px;
  }
  .opt {
    display: flex;
    align-items: center;
    gap: 10px;
  }
  .opt-group {
    display: flex;
    flex-direction: column;
    gap: 4px;
  }
  .strategy-hint {
    margin: 0;
    padding-inline-start: 180px;
    font-size: var(--fs-xs);
    line-height: 1.4;
  }
  .check-opt {
    display: flex;
    align-items: center;
    gap: 8px;
    font-size: var(--fs-s);
    cursor: pointer;
  }
  .check-opt input {
    accent-color: var(--accent);
  }
  .anyway {
    color: var(--danger);
  }
  .err {
    display: flex;
    align-items: center;
    gap: 8px;
    padding: 8px 10px;
    border-radius: var(--radius-m);
    background: var(--danger-soft);
    color: var(--danger);
    font-size: var(--fs-xs);
    line-height: 1.45;
  }
  .foot {
    display: flex;
    align-items: center;
    gap: 8px;
    width: 100%;
    min-width: 0;
  }
  .grow {
    flex: 1;
  }
  .reasons {
    font-size: var(--fs-xs);
    color: var(--danger);
    overflow-wrap: anywhere;
  }
  .reasons.muted {
    color: var(--text-dim);
  }
  .mono {
    font-family: var(--font-mono);
  }

  /* ── Mobile + tablet (≤1024px): the label column stops eating the value and
     the footer stacks so the reason text never squeezes the buttons out. */
  @media (max-width: 1024px) {
    .row-item {
      flex-direction: column;
      gap: 2px;
    }
    .rlabel {
      flex: none;
    }
    .strategy-hint {
      padding-inline-start: 0;
    }
    .check-opt input {
      width: 18px;
      height: 18px;
    }
    .foot {
      flex-wrap: wrap;
    }
    .reasons {
      flex: 1 0 100%;
    }
  }
</style>
