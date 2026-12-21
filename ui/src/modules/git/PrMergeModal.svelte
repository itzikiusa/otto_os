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
  import type { CommitInfo, MergeStrategy, PrChecksResp, PrCommit, PrDetail, PrReadiness } from '../../lib/api/types';
  import { router } from '../../lib/router.svelte';
  import { toasts } from '../../lib/toast.svelte';
  import { loadErrorText } from '../../lib/loadError';
  import PrMergeCiChecks from './PrMergeCiChecks.svelte';
  import Modal from '../../lib/components/Modal.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import { pinnedHead } from './pr-cache';
  import {
    assessMergeRevisionChange,
    extractPrRevisionMeta,
    findTargetBranchSha,
    mergeAncestryCommits,
    unseenDetailText,
    type AncestryCommit,
    type RevisionChangeAssessment,
    type UnseenHead,
  } from './pr-merge-gate';
  import { lastStrategy, mergeStrategies, rememberStrategy } from './pr-merge-strategy';
  import { mergeCheckReasons } from './pr-merge-checks';
  import PrMergeUnseen from './PrMergeUnseen.svelte';
  import PrMergeDepsNotice from './PrMergeDepsNotice.svelte';
  import PrMergeStrategyPreview from './PrMergeStrategyPreview.svelte';
  import {
    evaluateLandingPlan,
    loadDependencyGraph,
    repointSupersededPrerequisite,
    saveDependencyGraph,
    subscribeDependencyGraph,
    type PrDependencyGraph,
    type PrRef,
  } from './prDependencyGraph';
  import {
    acceptPinnedPrCommits,
    clearPinnedPrCommitsForHead,
    resolvePinnedPrCommitCount,
    type PinnedPrCommitsState,
  } from './prForgeGovernance';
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
    /** The target/base branch SHA when the user reviewed this PR (OT-13.27). */
    reviewedBase?: string | null;
    /** Close the dialog and reload the PR + its diff ("Reload the diff"). */
    onreload?: () => void;
    /** The repo's forge (`github` | `bitbucket` | `gitlab`): strategy labels
     *  say what that forge actually does. */
    provider?: string | null;
  }
  let { repoId, number, pr, onclose, onmerged, onstale, initialStrategy, reviewedHead = null, reviewedBase = null, onreload, provider = null }: Props = $props();

  let disposed = false;
  onDestroy(() => { disposed = true; });

  let strategy: MergeStrategy = $state(untrack(() => initialStrategy ?? lastStrategy(repoId)) ?? 'merge');
  let deleteSource = $state(false);
  let mergeAnyway = $state(false);
  let merging = $state(false);
  let error = $state<string | null>(null);
  let lastErrorStatus = $state<number | null>(null);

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
    if (typeof pinnedPrCommits !== 'undefined') pinnedPrCommits = { headSha: null, commits: null };
    if (typeof prCommitsLoadedFor !== 'undefined') prCommitsLoadedFor = '';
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

  // Snapshot review-time base/merge-commit/mergeable state before live probes
  // so OT-13.27 can distinguish a base-branch update from a PR head push.
  const reviewed = untrack(() => reviewedHead);
  const initialMeta = untrack(() => extractPrRevisionMeta(pr as unknown as Record<string, unknown>));
  const reviewedBaseSha = untrack(() => reviewedBase ?? initialMeta.baseSha);
  let pinnedPrCommits = $state.raw<PinnedPrCommitsState>({ headSha: null, commits: null });
  let unseenCommits = $state.raw<AncestryCommit[] | null>(null);
  let liveTargetBranchSha = $state<string | null>(null);
  let liveRemoteTargetSha = $state<string | null>(null);
  let liveBaseLoading = $state(false);
  let liveBaseCheckedTick = -1;
  let ackUnseen = $state(false);
  const checksMeta = $derived(
    (checks ?? null) as (PrChecksResp & {
      head_sha?: string | null;
      base_sha?: string | null;
      tested_sha?: string | null;
      ci_ref?: string | null;
      merge_commit_sha?: string | null;
    }) | null,
  );
  const liveMeta = $derived(
    extractPrRevisionMeta(
      detail as unknown as Record<string, unknown>,
      readiness as unknown as Record<string, unknown> | null,
      checks as unknown as Record<string, unknown> | null,
    ),
  );
  const effectiveTestedSha = $derived(checksMeta?.tested_sha ?? liveMeta.ci.testedSha ?? null);
  const effectiveCiRef = $derived(checksMeta?.ci_ref ?? null);
  const effectiveLiveMergeSha = $derived(checksMeta?.merge_commit_sha ?? liveMeta.mergeCommitSha ?? null);
  const effectiveTestedMergeSha = $derived(
    effectiveCiRef && /\/merge\b/i.test(effectiveCiRef)
      ? (effectiveTestedSha ?? liveMeta.ci.testedMergeCommitSha ?? null)
      : (liveMeta.ci.testedMergeCommitSha ?? null),
  );
  const effectiveBaseSha = $derived(checksMeta?.base_sha ?? liveMeta.baseSha ?? liveRemoteTargetSha ?? liveTargetBranchSha);
  const revisionAssessment: RevisionChangeAssessment = $derived(
    headLoading
      ? assessMergeRevisionChange({ reviewedHead: reviewed, liveHead: null, targetBranch: detail.target_branch })
      : assessMergeRevisionChange({
          reviewedHead: reviewed,
          liveHead: pinSha,
          reviewedBase: reviewedBaseSha,
          reviewedBaseSource: initialMeta.baseSha ? 'forge' : reviewedBaseSha ? 'local_fallback' : 'unavailable',
          liveBase: liveMeta.baseSha ?? liveRemoteTargetSha ?? liveTargetBranchSha,
          liveBaseSource: (liveMeta.baseSha || liveRemoteTargetSha) ? 'forge' : liveTargetBranchSha ? 'local_fallback' : 'unavailable',
          targetBranch: detail.target_branch,
          reviewedMergeCommitSha: initialMeta.mergeCommitSha,
          liveMergeCommitSha: liveMeta.mergeCommitSha,
          reviewedMergeable: initialMeta.mergeable,
          liveMergeable: liveMeta.mergeable,
          reviewedBehindBy: initialMeta.behindBy,
          liveBehindBy: liveMeta.behindBy,
          reviewedFreshness: initialMeta.freshness,
          liveFreshness: liveMeta.freshness,
          commits: unseenCommits,
          ci: liveMeta.ci,
        }),
  );
  const unseen: UnseenHead = $derived(revisionAssessment.head);
  const showRevisionBanner = $derived(
    !headLoading &&
      (revisionAssessment.kind === 'pr_head_pushed' ||
        revisionAssessment.kind === 'base_branch_advanced' ||
        revisionAssessment.kind === 'both_advanced' ||
        revisionAssessment.baseIdentityStatus === 'unverifiable_local_only'),
  );
  async function refreshTargetRevision(id: string, n: number, tick: number, moved: boolean, targetBranch: string, alive: () => boolean, expectedHead: string | null = typeof pinSha !== 'undefined' ? pinSha : null): Promise<void> {
    liveBaseLoading = true;
    try {
      const [logRes, prRes, remoteRefRes] = await Promise.allSettled([
        api.get<CommitInfo[]>(`/repos/${encodeURIComponent(id)}/log?all=true&limit=250`, undefined, { noDedupe: true }),
        moved ? api.get<PrCommit[]>(`/repos/${encodeURIComponent(id)}/prs/${n}/commits`) : Promise.resolve(null),
        api.get<{ sha: string | null; source: 'forge' | 'unavailable' }>(`/repos/${encodeURIComponent(id)}/remote-ref?branch=${encodeURIComponent(targetBranch)}`, undefined, { noDedupe: true }),
      ]);
      if (!alive() || tick !== probeTick) return;
      const logList = logRes.status === 'fulfilled' ? logRes.value : null;
      const prList = prRes.status === 'fulfilled' ? prRes.value : null;
      liveRemoteTargetSha = remoteRefRes.status === 'fulfilled' ? (remoteRefRes.value?.sha ?? null) : null;
      if (prList && typeof pinnedPrCommits !== 'undefined' && typeof acceptPinnedPrCommits === 'function') {
        const accepted = acceptPinnedPrCommits(expectedHead, prList);
        if (accepted.commits) pinnedPrCommits = accepted;
      }
      liveTargetBranchSha = findTargetBranchSha(logList, targetBranch);
      if (moved) unseenCommits = mergeAncestryCommits(prList, logList);
    } finally {
      if (alive() && tick === probeTick) liveBaseLoading = false;
    }
  }
  // OT-14.20: Always load PR-only commits at the pinned head, clearing any
  // previous head's commit count immediately on head change and accepting only
  // responses that match the current `pinSha`.
  let prCommitsLoadedFor = '';
  $effect(() => {
    const currentHead = pinSha;
    pinnedPrCommits = clearPinnedPrCommitsForHead(pinnedPrCommits, currentHead);
    if (headLoading) return;
    const key = `${repoId}#${number}@${currentHead || probeTick}`;
    if (prCommitsLoadedFor === key) return;
    prCommitsLoadedFor = key;
    const rid = repoId, num = number;
    void api.bg.get<PrCommit[]>(`/repos/${encodeURIComponent(rid)}/prs/${num}/commits`).then((list) => {
      if (!disposed && prCommitsLoadedFor === key && Array.isArray(list)) {
        const accepted = acceptPinnedPrCommits(currentHead, list);
        if (accepted.commits) pinnedPrCommits = accepted;
      }
    }, () => {});
  });
  const effectivePrCommitCount = $derived(resolvePinnedPrCommitCount(pinnedPrCommits, pinSha));
  $effect(() => {
    if (headLoading) { liveBaseCheckedTick = -1; liveTargetBranchSha = null; return; }
    const tick = probeTick, moved = unseen.moved, target = detail.target_branch, expectedHead = pinSha;
    if (liveBaseCheckedTick === tick && (!moved || unseenCommits !== null)) return;
    liveBaseCheckedTick = tick;
    let live = true;
    void refreshTargetRevision(repoId, number, tick, moved, target, () => live && !disposed, expectedHead);
    return () => { live = false; };
  });

  // OT-14.03: cross-repo landing prerequisites evaluated live against the persisted graph.
  let depGraph = $state.raw<PrDependencyGraph>(loadDependencyGraph());
  $effect(() => subscribeDependencyGraph(() => { depGraph = loadDependencyGraph(); }));
  const depPlan = $derived(evaluateLandingPlan(depGraph, { repoId, prNumber: number }));
  function repointPrerequisite(oldPrereq: PrRef): void {
    const res = repointSupersededPrerequisite(depGraph, { repoId, prNumber: number }, oldPrereq);
    if (!res.repointedTo) return;
    depGraph = res.graph;
    saveDependencyGraph(res.graph);
  }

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
      // Cross-repo landing prerequisites (OT-14.03).
      ...(typeof depPlan !== 'undefined' ? depPlan.blockingReasons : []),
    ].filter((r): r is string => r !== null);
  }
  const loading = $derived(checksLoading || readinessLoading || headLoading || liveBaseLoading);
  const canMerge = $derived(
    !merging &&
      !loading &&
      (reasons.length === 0 || mergeAnyway) &&
      (!revisionAssessment.requiresAck || ackUnseen),
  );

  const FRESHNESS: Record<string, string> = {
    fresh: 'Up to date with the target branch',
    behind: 'Behind the target branch',
    unknown: 'Unknown (branch not checked out locally)',
  };

  const strategyOptions = $derived(mergeStrategies(provider));
  const selectedStrategyHint = $derived(strategyOptions.find((o) => o.value === strategy)?.hint ?? '');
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
    if (typeof lastErrorStatus !== 'undefined') lastErrorStatus = null;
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
      if (typeof lastErrorStatus !== 'undefined') lastErrorStatus = e instanceof ApiError ? e.status : null;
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
        if (typeof pinnedPrCommits !== 'undefined') pinnedPrCommits = { headSha: null, commits: null };
        if (typeof prCommitsLoadedFor !== 'undefined') prCommitsLoadedFor = '';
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
    {#if showRevisionBanner}
      <PrMergeUnseen {unseen} assessment={revisionAssessment} bind:ack={ackUnseen} disabled={merging} prKey={`${repoId}#${number}`} onreload={() => (onreload ?? onclose)()} />
    {:else if !headLoading && unseen.status === 'unread'}
      <div class="unread" role="group" aria-label="Diff not loaded" data-testid="pr-merge-unread" use:announceShown={{ text: 'Diff not loaded in this view.' }}>
        <div class="unread-head">
          <Icon name="eyeOff" size={14} />
          <span class="unread-title">Diff not loaded in this view</span>
        </div>
        <p class="unread-text">{unseenDetailText(unseen)}</p>
        {#if onreload}
          <div class="unread-actions">
            <button class="btn small" disabled={merging} onclick={onreload}>Open diff</button>
          </div>
        {/if}
      </div>
    {/if}

    <PrMergeDepsNotice plan={depPlan} disabled={merging} onrepoint={repointPrerequisite} />

    <!-- readiness rows -->
    <div class="rows">
      <div class="row-item" data-testid="pr-merge-review-state" data-review-state={headLoading ? 'loading' : unseen.status}>
        <span class="rlabel">Reviewed diff</span>
        <span class="rvalue">
          {#if headLoading}
            <span class="spinner" role="img" aria-label="Checking reviewed revision" title="Checking reviewed revision"></span>
          {:else if unseen.status === 'matched'}
            <span class="rev-state ok"><Icon name="check" size={12} /> Matches head</span>
            {#if unseen.liveHead}<span class="mono dim">{unseen.liveHead.slice(0, 7)}</span>{/if}
          {:else if unseen.status === 'stale'}
            <span class="rev-state bad"><Icon name="warning" size={12} /> Outdated</span>
            {#if unseen.reviewedHead && unseen.liveHead}
              <span class="mono dim">{unseen.reviewedHead.slice(0, 7)} <span class="dir-arrow">→</span> {unseen.liveHead.slice(0, 7)}</span>
            {/if}
            <span class="dim">· {unseen.count !== null ? plural(unseen.count, 'new commit') : 'count unknown'}</span>
          {:else}
            <span class="rev-state warn"><Icon name="eyeOff" size={12} /> Not loaded</span>
            {#if unseen.liveHead}<span class="dim">head <span class="mono">{unseen.liveHead.slice(0, 7)}</span> unread</span>{/if}
            {#if onreload}<button class="linkbtn" disabled={merging} onclick={onreload}>Open diff</button>{/if}
          {/if}
        </span>
      </div>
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
            <PrMergeCiChecks {checks} />
          {/if}
        </span>
      </div>

      {#if !headLoading && (revisionAssessment.baseMoved || revisionAssessment.baseIdentityStatus === 'unavailable')}
        <div class="row-item" data-testid="pr-merge-target-base" data-base-status={revisionAssessment.baseIdentityStatus}>
          <span class="rlabel">Target base</span>
          <span class="rvalue"><span class:warn={revisionAssessment.baseIdentityStatus !== 'verified_unchanged'}>{revisionAssessment.baseIdentityLabel}</span></span>
        </div>
      {/if}
      {#if !headLoading && (revisionAssessment.baseMoved || revisionAssessment.kind === 'both_advanced' || revisionAssessment.ciCoverage !== 'current_combination')}
        <div class="row-item" data-testid="pr-merge-ci-combination" data-ci-coverage={revisionAssessment.ciCoverage}>
          <span class="rlabel">CI combination</span>
          <span class="rvalue" title={revisionAssessment.ciCoverageDetail}>
            <span class:ok={revisionAssessment.ciCoverage === 'current_combination'} class:warn={revisionAssessment.ciCoverage !== 'current_combination'}>{revisionAssessment.ciCoverageLabel}</span>
          </span>
        </div>
      {/if}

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
      <PrMergeStrategyPreview {provider} prNumber={number} sourceBranch={detail.source_branch} targetBranch={detail.target_branch} headSha={pinSha} targetBaseSha={effectiveBaseSha} commitCount={effectivePrCommitCount} selectedStrategy={strategy} allowedStrategies={null} behindTarget={readiness?.branch_freshness === 'behind'} testedSha={effectiveTestedSha} testedMergeCommitSha={effectiveTestedMergeSha} liveMergeCommitSha={effectiveLiveMergeSha} ciRefName={effectiveCiRef} mergeChecks={detail.merge_checks ?? null} {lastErrorStatus} lastErrorMessage={error} />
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
  .rev-state {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    font-weight: 500;
  }
  .unread {
    display: flex;
    flex-direction: column;
    gap: 6px;
    padding: 10px 12px;
    border-radius: var(--radius-m);
    border: 1px solid var(--border);
    background: var(--surface-2);
    font-size: var(--fs-s);
  }
  .unread-head {
    display: flex;
    align-items: center;
    gap: 6px;
    color: var(--warning);
  }
  .unread-title {
    font-weight: 600;
    color: var(--text);
  }
  .unread-text {
    margin: 0;
    color: var(--text-dim);
    font-size: var(--fs-xs);
    line-height: 1.45;
  }
  .unread-actions {
    display: flex;
    flex-wrap: wrap;
    gap: 6px;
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
