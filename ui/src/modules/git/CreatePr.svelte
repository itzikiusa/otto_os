<script lang="ts">
  import { isImeComposing } from '../../lib/safeNum';
  // Create-PR sheet: source/target branch, title, markdown description.
  // The message can be drafted by an agent from the branch diff, and the branch
  // is pushed automatically (with --set-upstream) right before the PR is opened.
  import { untrack } from 'svelte';
  import Modal from '../../lib/components/Modal.svelte';
  import { toastError } from '../../lib/toastError';
  import { api } from '../../lib/api/client';
  import type { BranchInfo, RefBranch, RefsResp, Collaborator, DraftPrResp, GitAccount, PrSummary, RepoFileAtRevResp } from '../../lib/api/types';
  import { createDraftIssueLookup } from './prDraftIssues.svelte';
  import { toasts } from '../../lib/toast.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import AgentByline from '../../lib/components/AgentByline.svelte';
  import { confirmer } from '../../lib/confirm.svelte';
  import { git } from '../../lib/stores/git.svelte';
  import { canOpenPrs } from '../../lib/api/git';
  import { defaultPrTarget, prTargetNames } from './refTracking';
  import { loadErrorText } from '../../lib/loadError';
  import LoadState from '../../lib/components/LoadState.svelte';
  import { router } from '../../lib/router.svelte';
  import { lsGet, lsRemove, lsSet } from '../../lib/storage';
  import { onDestroy } from 'svelte';
  import { invalidateFocusPrs } from './focusPrHelpers';
  import { isComposerSubmitKey } from './gitUiHelpers';
  import { runPushPreflight } from './pushPreflight';
  import { loadPrTemplate } from './pr-template';
  import PrDraftHygieneBar from './PrDraftHygieneBar.svelte';
  import PrReviewerRecipientsPreview from './PrReviewerRecipientsPreview.svelte';
  import {
    loadSelectedDraftingProvider,
    refreshAgentDraftPreservingManualEdits,
    saveSelectedDraftingProvider,
    type DraftingProviderId,
    type PreserveManualRefreshResult,
  } from './prDraftHygiene';
  import { getForgeReviewCapabilities } from './prForgeGovernance';
  import { peekPendingPrScopeSelection, validatePrScopeTransition } from '../../lib/prScopeSelection';

  interface Props {
    repoId: string;
    initialSource?: string;
    initialTarget?: string;
    pinnedHead?: string;
    initialDraft?: { title: string; description: string };
    onclose: () => void;
    oncreated: (pr: PrSummary) => void;
  }
  let { repoId, initialSource, initialTarget, pinnedHead, initialDraft, onclose, oncreated }: Props = $props();
  // A retry supersedes only this sheet’s previous creation error. Two
  // composers for the same repository can have independent outcomes.
  const createErrorScope = $props.id();

  /** False once the sheet unmounts: an in-flight draft or lookup must not
   *  touch global UI (a ghost confirm supersedes whatever dialog is open). */
  let alive = true;
  let draftTick: ReturnType<typeof setInterval> | null = null;
  function clearDraftTick(): void {
    if (draftTick !== null) {
      clearInterval(draftTick);
      draftTick = null;
    }
  }
  onDestroy(() => {
    alive = false;
    clearTimeout(revTimer);
    clearDraftTick();
    // Closing mid-draft must not let the agent finish a turn nobody reads (S20-305).
    draftCtl?.abort();
  });

  let branches: BranchInfo[] = $state.raw([]);
  /** Why the branch list failed to load — shown inline (the selects would
   *  otherwise sit empty with Create silently disabled). */
  let branchesError = $state<string | null>(null);
  let branchesRev = $state(0);
  const PROVIDER_LABEL: Record<string, string> = { github: 'GitHub', bitbucket: 'Bitbucket', gitlab: 'GitLab' };
  const prRepo = $derived(git.allRepos.find((r) => r.id === repoId) ?? git.repos.find((r) => r.id === repoId) ?? null);
  const providerName = $derived(prRepo?.provider ? (PROVIDER_LABEL[prRepo.provider] ?? prRepo.provider) : 'the provider');
  let source = $state('');
  let target = $state('');
  /** Target choices: local branches plus remote-only ones (`prTargetNames`). */
  let targetNames: string[] = $state.raw([]);
  let title = $state(untrack(() => initialDraft?.title ?? ''));
  let description = $state(untrack(() => initialDraft?.description ?? ''));
  /** The repo's PR template the description was prefilled with (G-348). */
  let template = $state('');
  let busy = $state(false);
  let drafting = $state(false);
  /** Aborts the running draft (the headless agent dies with the request). */
  let draftCtl: AbortController | null = null;
  let draftedAt = $state<number | null>(null);
  let draftElapsed = $state(0);
  let draftingProvider = $state<DraftingProviderId>(loadSelectedDraftingProvider());
  let lastAgentDraftDesc = $state<string | null>(null);
  let lastAgentDraftHeadSha = $state<string>('');
  let lastRefreshMerge = $state<PreserveManualRefreshResult | null>(null);
  let linkedTaskKey = $state('');
  let gitAccounts = $state.raw<GitAccount[]>([]);

  // Load bound git account metadata (for self-hosted GitLab api_base_url, OT-14.24).
  $effect(() => {
    void api.bg.get<GitAccount[]>('/git/accounts').then((list) => {
      if (alive && Array.isArray(list)) gitAccounts = list;
    }, () => {});
  });

  // Resolve the actual commit SHA for the currently selected source branch (OT-14.07/08/11).
  let localRefs = $state.raw<RefBranch[]>([]);
  const sourceHeadSha = $derived(localRefs.find((ref) => ref.name === source)?.sha ?? '');

  const boundGitAccount = $derived(
    prRepo?.git_account_id ? gitAccounts.find((a) => a.id === prRepo.git_account_id) ?? null : null,
  );
  const gitlabApiBaseUrl = $derived(boundGitAccount?.api_base_url ?? null);
  const forgeCaps = $derived(
    getForgeReviewCapabilities({
      provider: prRepo?.provider ?? null,
      forge: prRepo?.forge ?? null,
      remoteUrl: prRepo?.remote_url ?? null,
      gitlabApiBaseUrl,
      headSha: sourceHeadSha || null,
    }),
  );

  const issues = createDraftIssueLookup(() => repoId, () => description);

  function selectDraftingProvider(id: DraftingProviderId): void {
    draftingProvider = id;
    saveSelectedDraftingProvider(id);
  }
  // What the Create button is doing, for the label.
  let phase: '' | 'pushing' | 'creating' = $state('');

  // "Open as draft" — persisted per repo (teams that always draft shouldn't
  // have to re-tick it on every PR).
  const draftKey = $derived(`otto_pr_draft:${repoId}`);
  let openAsDraft = $state(false);
  $effect(() => {
    openAsDraft = lsGet(draftKey) === '1';
  });
  function toggleDraft(): void {
    openAsDraft = !openAsDraft;
    if (openAsDraft) lsSet(draftKey, '1');
    else lsRemove(draftKey);
  }

  // Reviewers (optional): chips + provider-backed typeahead. When the
  // collaborator lookup fails (no account, unsupported plan, network), the
  // input degrades to free text — names are passed through verbatim.
  let reviewers: string[] = $state.raw([]);
  let revQuery = $state('');
  let revSuggestions: Collaborator[] = $state.raw([]);
  let revLookupFailed = $state(false);
  /** Keyboard-highlighted suggestion (combobox active option). */
  let revActive = $state(0);
  let revTimer: ReturnType<typeof setTimeout> | undefined;
  /** Lookup sequence: only the NEWEST query's reply may set the suggestions —
   *  a slow earlier reply used to overwrite them for the newer text. */
  let revSeq = 0;
  function queryCollaborators(q: string): void {
    clearTimeout(revTimer);
    const seq = ++revSeq;
    // Clear stale suggestions from earlier text immediately so Enter never picks an outdated match.
    revSuggestions = [];
    revActive = 0;
    if (revLookupFailed || q.trim() === '') return;
    revTimer = setTimeout(() => {
      void api
        .get<Collaborator[]>(`/repos/${repoId}/collaborators?q=${encodeURIComponent(q)}`)
        .then((list) => {
          if (!alive || seq !== revSeq) return;
          const reviewerSet = new Set(reviewers);
          revSuggestions = list.filter((c) => !reviewerSet.has(c.name)).slice(0, 8);
          revActive = 0;
        })
        .catch(() => {
          if (!alive || seq !== revSeq) return;
          revLookupFailed = true;
          revSuggestions = [];
        });
    }, 200);
  }
  function addReviewer(name: string): void {
    const n = name.trim();
    if (n !== '' && !reviewers.includes(n)) reviewers = [...reviewers, n];
    revQuery = '';
    revSuggestions = [];
    revActive = 0;
    revSeq++; // drop any lookup still in flight for the old text
  }
  function removeReviewer(name: string): void {
    reviewers = reviewers.filter((r) => r !== name);
  }
  const revOpen = $derived(revSuggestions.length > 0 && revQuery.trim() !== '');
  function onReviewerKey(e: KeyboardEvent): void {
    if (revOpen && (e.key === 'ArrowDown' || e.key === 'ArrowUp')) {
      e.preventDefault();
      const n = revSuggestions.length;
      revActive = (revActive + (e.key === 'ArrowDown' ? 1 : n - 1)) % n;
    } else if (revOpen && e.key === 'Escape') {
      // Close the list, not the sheet.
      e.preventDefault();
      e.stopPropagation();
      revSuggestions = [];
    } else if (e.key === 'Enter' && !isImeComposing(e) && revQuery.trim() !== '') {
      e.preventDefault();
      addReviewer((revOpen ? revSuggestions[revActive]?.name : undefined) ?? revQuery);
    } else if (e.key === 'Backspace' && revQuery === '' && reviewers.length > 0) {
      reviewers = reviewers.slice(0, -1);
    }
  }

  $effect(() => {
    void branchesRev;
    let stale = false;
    branchesError = null;
    void Promise.all([api.get<BranchInfo[]>(`/repos/${repoId}/branches`), git.refs(repoId)])
      .then(([b, r]) => {
        if (stale || !alive) return;
        branches = b;
        localRefs = r.refs?.local ?? [];
        targetNames = prTargetNames(
          b.map((x) => x.name),
          (r.refs?.remote ?? []).map((x) => x.name),
        );
        if (source === '')
          source =
            (initialSource && b.some((x) => x.name === initialSource) ? initialSource : '') ||
            b.find((x) => x.is_current)?.name ||
            b[0]?.name ||
            '';
        if (target === '') {
          const carriedTarget = initialTarget ?? peekPendingPrScopeSelection(repoId)?.baseBranch ?? null;
          target = carriedTarget && targetNames.includes(carriedTarget)
            ? carriedTarget
            : defaultPrTarget(targetNames, source);
        }
      })
      .catch((e) => {
        if (stale || !alive) return;
        branches = [];
        localRefs = [];
        targetNames = [];
        branchesError = loadErrorText(e);
      });
    return () => { stale = true; };
  });

  // Prefill the description from the repo's PR template, once a source is known.
  let templateTried = false;
  $effect(() => {
    if (source === '' || templateTried) return;
    templateTried = true;
    void loadPrTemplate((u) => api.get<RepoFileAtRevResp>(u), repoId, source, prRepo?.provider).then((t) => {
      if (alive && t && description.trim() === '') description = template = t;
    });
  });

  // Ask an agent to draft the title + description from the branch's diff vs the
  // target. Fills the form; the user reviews/edits before creating.
  async function draftWithAgent(): Promise<void> {
    if (!target) {
      toasts.warn('Pick a target branch first');
      return;
    }
    // The draft describes THIS (source, target) pair; snapshot both before the
    // request so changing either branch mid-draft never applies text written for
    // the wrong diff.
    const head = source;
    const base = target;
    const backendProvider = draftingProvider;
    if (backendProvider !== 'codex' && backendProvider !== 'claude') {
      toasts.warn('Choose Claude or Codex to draft a pull request');
      return;
    }
    drafting = true;
    draftElapsed = 0;
    draftCtl?.abort();
    const ctl = (draftCtl = new AbortController());
    const draftStartedAt = Date.now();
    const tick = setInterval(() => {
      if (typeof document === 'undefined' || !document.hidden) {
        draftElapsed = Math.floor((Date.now() - draftStartedAt) / 1000);
      }
    }, 1000);
    if (draftTick !== null) clearInterval(draftTick);
    draftTick = tick;
    try {
      // Refresh local branch tip SHA right before drafting so we capture real
      // commit SHAs (not branch names) across H1 -> H2 (OT-14.08 / OT-14.27).
      const refs = await api.bg.get<RefsResp>(`/repos/${repoId}/refs`, ctl.signal, { noDedupe: true });
      if (!alive || ctl.signal.aborted) return;
      localRefs = refs.local;
      const selected = localRefs.find((ref) => ref.name === head);
      if (!selected) {
        toasts.warn('Source branch unavailable', 'Choose a local branch and draft again.');
        return;
      }
      const liveSourceSha = selected.sha ?? '';
      const d = await api.post<DraftPrResp>(
        `/repos/${repoId}/pr/draft`,
        {
          base,
          head: head || undefined,
          provider: backendProvider,
          expected_head_sha: liveSourceSha || undefined,
        },
        ctl.signal,
      );
      if (!alive) return;
      // If the user switched Source or Target while drafting, refuse to apply
      // text generated against the superseded branch pair.
      if (head !== source || base !== target) {
        toasts.warn(
          'Draft discarded — branches changed',
          `The agent described ${head} → ${base}, but this PR is now ${source} → ${target}. Draft again for the new branch pair.`,
        );
        return;
      }
      // A daemon that drafted another branch (without the user changing Source):
      // say so instead of silently swapping the PR's head.
      const draftedBranch = d.source_branch || head;
      if (draftedBranch !== source) {
        toasts.warn(
          'Draft is for a different branch',
          `The agent described ${draftedBranch}, but Source is ${source}. Check the text before opening the PR.`,
        );
      }
      // Preserve manual PR edits when refreshing previously agent-drafted sections (OT-14.08).
      if (lastAgentDraftDesc !== null && description.trim() !== '' && description !== template) {
        const merged = refreshAgentDraftPreservingManualEdits({
          previousAgentDraft: lastAgentDraftDesc,
          currentUserDraft: description,
          incomingAgentDraft: d.description,
          previousHeadSha: lastAgentDraftHeadSha,
          incomingHeadSha: liveSourceSha,
        });
        // Honor the revision-drift guard before applying merged text when the
        // same branch advanced from H1 to H2 between drafts (OT-14.08).
        if (merged.verdict.needsReconfirmation) {
          const ok = await confirmer.ask(merged.verdict.detail, {
            title: merged.verdict.headline,
            confirmLabel: merged.verdict.confirmLabel,
            cancelLabel: 'Keep current draft',
          });
          if (!alive || !ok || head !== source || base !== target) return;
        }
        lastRefreshMerge = merged;
        if (!title.trim()) title = d.title;
        description = merged.mergedDescription;
        lastAgentDraftDesc = d.description;
        lastAgentDraftHeadSha = liveSourceSha || '';
        draftedAt = Date.now();
        toasts.info('Draft refreshed', 'Manual edits were preserved.');
        return;
      }
      // Never overwrite what the person already typed without asking.
      if (title.trim() || (description.trim() && description !== template)) {
        const ok = await confirmer.ask(
          'The agent’s draft will replace the title and description you have typed.',
          { title: 'Replace your title and description?', confirmLabel: 'Replace', cancelLabel: 'Keep mine', danger: false },
        );
        if (!alive || head !== source || base !== target) return;
        if (!ok) {
          draftedAt = null;
          return;
        }
      }
      title = d.title;
      description = d.description;
      lastAgentDraftDesc = d.description;
      lastAgentDraftHeadSha = liveSourceSha || '';
      lastRefreshMerge = null;
      draftedAt = Date.now();
      toasts.info('Draft ready', 'Review and edit before creating.');
    } catch (e) {
      if (alive) toastError('Couldn’t draft the description', e);
    } finally {
      clearInterval(tick);
      if (draftTick === tick) draftTick = null;
      if (draftCtl === ctl) drafting = false;
    }
  }

  const canSwapBranches = $derived(
    source !== '' && target !== '' && source !== target && branches.some((b) => b.name === target) && targetNames.includes(source),
  );
  function swapBranches(): void {
    if (!canSwapBranches) return;
    const prevSource = source;
    source = target;
    target = prevSource;
  }
  const canCreate = $derived(
    !busy && !drafting && title.trim() !== '' && source !== '' && target !== '' && source !== target,
  );
  function onSubmitKey(e: KeyboardEvent): void {
    if (isComposerSubmitKey(e)) {
      e.preventDefault();
      if (canCreate) void create();
    }
  }

  async function create(): Promise<void> {
    // Refuse BEFORE the push: a remote Otto can't open PRs on would get the
    // branch pushed and then fail.
    if (!canOpenPrs(prRepo)) {
      toasts.warn('Pull requests aren’t available', 'This repository’s remote isn’t GitHub, Bitbucket Cloud or GitLab.');
      return;
    }
    // Commit any uncommitted reviewer text typed without pressing Enter so it isn't silently dropped.
    if (forgeCaps.reviewRequestsAvailable && revQuery.trim() !== '') addReviewer(revQuery);
    // Snapshot the submitted PR fields before pushing so changing Source/Target
    // during a slow push never opens a PR for a different branch than was pushed.
    const pushedSource = source;
    const targetBranch = target;
    const prTitle = title.trim();
    const prDescription = description;
    const prDraft = openAsDraft;
    // Never submit reviewer requests when the selected forge marks them unavailable (OT-14.24).
    const prReviewers = forgeCaps.reviewRequestsAvailable ? [...reviewers] : [];
    if (!forgeCaps.reviewRequestsAvailable && reviewers.length > 0) {
      toasts.warn(
        'Reviewer requests omitted',
        forgeCaps.unavailableReason ?? 'Review requests are unavailable on the selected forge.',
      );
    }
    const reviewedScope = peekPendingPrScopeSelection(repoId) ?? (pinnedHead ? { repoId, sourceBranch: initialSource ?? pushedSource, baseBranch: initialTarget ?? targetBranch, pinnedHead, comparisonState: 'ready' as const, verifiedAt: 0 } : null);
    const liveHead = localRefs.find((r) => r.name === pushedSource)?.sha ?? null;
    const scopeDrift = validatePrScopeTransition(reviewedScope, { sourceBranch: pushedSource, targetBase: targetBranch, liveHeadSha: liveHead });
    if (!scopeDrift.valid) {
      toasts.warn('PR scope changed since preview', scopeDrift.reason ?? 'Review the updated comparison before creating the PR.');
      return;
    }
    busy = true;
    try {
      phase = 'pushing';
      try {
        if (!(await runPushPreflight(repoId, { branch: pushedSource })).ok) return;
        await git.push(repoId, { branch: pushedSource, preflight_ack: true });
      } catch (e) {
        toastError('Couldn’t push the branch', e);
        return;
      }
      phase = 'creating';
      const pr = await api.post<PrSummary>(`/repos/${repoId}/prs`, {
        title: prTitle,
        description: prDescription,
        source_branch: pushedSource,
        target_branch: targetBranch,
        ...(prDraft ? { draft: true } : {}),
        ...(prReviewers.length > 0 ? { reviewers: prReviewers } : {}),
      });
      toasts.resolveErrors(createErrorScope);
      invalidateFocusPrs();
      // Every entry point gets a way into Otto's PR detail (review / post).
      toasts.push('success', 'Pull request created', `#${pr.number} ${pr.title}`, 8000, {
        action: { label: 'Open PR', run: () => router.go(`git/${repoId}/pr/${pr.number}`) },
      });
      if (pr.reviewer_warnings?.length) {
        toasts.warn('PR opened with warnings', pr.reviewer_warnings.join('; '));
      }
      oncreated(pr);
    } catch (e) {
      toasts.resolveErrors(createErrorScope);
      toastError('Couldn’t open the pull request', e, createErrorScope);
    } finally {
      busy = false;
      phase = '';
    }
  }

  /** Esc / backdrop / ✕: a stray key must not throw away a typed (or agent-
   *  drafted) title, description or reviewer list — ask first. */
  async function requestClose(): Promise<void> {
    // Mid-push/create: closing would hide the outcome of an outward action.
    if (busy) return;
    if (drafting) {
      const ok = await confirmer.ask('The agent is still drafting. Closing discards its draft and anything you entered.', {
        title: 'Stop drafting and discard?',
        confirmLabel: 'Discard',
        cancelLabel: 'Keep editing',
        danger: true,
      });
      if (!ok) return;
      onclose(); // unmounting aborts the draft
      return;
    }
    const edited = title.trim() !== '' || (description.trim() !== '' && description !== template) || reviewers.length > 0 || revQuery.trim() !== '';
    if (edited) {
      const ok = await confirmer.ask('The title, description and reviewers you entered will be lost.', {
        title: 'Discard this pull request?',
        confirmLabel: 'Discard',
        cancelLabel: 'Keep editing',
        danger: true,
      });
      if (!ok) return;
    }
    onclose();
  }
</script>

<Modal title="New pull request" width={520} onclose={requestClose} dismissable={!busy && !drafting}>
  <div class="createpr-form">
  {#if branchesError}
    <LoadState variant="compact" what="the branches" error={branchesError} empty onretry={() => branchesRev++} />
  {/if}
  <div class="row branch-row" style="gap: 12px; margin-bottom: 12px">
    <div class="field grow" style="margin: 0">
      <label for="pr-src">Source</label>
      <select id="pr-src" class="input createpr-input" bind:value={source} disabled={busy}>
        {#each branches as b (b.name)}<option value={b.name}>{b.name}</option>{/each}
      </select>
    </div>
    <button
      type="button"
      class="icon-btn branch-swap"
      style="margin-top: 16px"
      disabled={!canSwapBranches || busy || drafting}
      aria-label="Swap source and target branches"
      title={canSwapBranches ? 'Swap source and target branches' : 'Target branch must exist locally to swap'}
      onclick={swapBranches}
    ><Icon name="swap" size={14} /></button>
    <div class="field grow" style="margin: 0">
      <label for="pr-tgt">Target</label>
      <select id="pr-tgt" class="input createpr-input" bind:value={target} disabled={busy}>
        {#each targetNames as n (n)}<option value={n}>{n}</option>{/each}
      </select>
    </div>
  </div>

  <div class="field">
    <label for="pr-reviewers">Reviewers <span class="dim">(optional)</span></label>
    <div class="chips-input input" data-testid="pr-reviewers">
      {#each reviewers as r (r)}
        <span class="rev-chip chip">
          {r}
          <button class="rev-chip-x" disabled={busy} title="Remove {r}" aria-label="Remove reviewer {r}" onclick={() => removeReviewer(r)}><Icon name="x" size={12} /></button>
        </span>
      {/each}
      <input dir="auto"
        id="pr-reviewers"
        class="chips-text"
        disabled={busy}
        placeholder={reviewers.length === 0 ? (revLookupFailed ? 'username, Enter to add' : 'Type to search…') : ''}
        bind:value={revQuery}
        role="combobox"
        aria-autocomplete="list"
        aria-expanded={revOpen}
        aria-controls="pr-reviewers-list"
        aria-activedescendant={revOpen ? `pr-rev-opt-${revActive}` : undefined}
        oninput={() => queryCollaborators(revQuery)}
        onkeydown={onReviewerKey}
        onblur={() => { if (!busy && !revOpen && revQuery.trim() !== '') addReviewer(revQuery); }}
        autocomplete="off"
        spellcheck="false"
      />
    </div>
    {#if revOpen}
      <div class="rev-suggest card" id="pr-reviewers-list" role="listbox" aria-label="Reviewer suggestions">
        {#each revSuggestions as c, i (c.name)}
          <button
            class="rev-suggest-item"
            class:active={i === revActive}
            id="pr-rev-opt-{i}"
            role="option"
            aria-selected={i === revActive}
            tabindex="-1"
            onmousedown={(e) => e.preventDefault()}
            onclick={() => { if (!busy) addReviewer(c.name); }}
          >
            <span class="mono">{c.name}</span>
            {#if c.display_name && c.display_name !== c.name}<span class="dim">{c.display_name}</span>{/if}
          </button>
        {/each}
      </div>
    {/if}
    <div style="margin-block-start: 6px">
      <PrReviewerRecipientsPreview
        requestedReviewers={reviewers}
        provider={prRepo?.provider ?? null}
        forge={prRepo?.forge ?? null}
        remoteUrl={prRepo?.remote_url ?? null}
        {gitlabApiBaseUrl}
        headSha={sourceHeadSha || null}
      />
    </div>
  </div>

  <div class="draft-row">
    <button class="btn small ghost" disabled={drafting || busy || !target || !source} onclick={draftWithAgent}>
      {#if drafting}
        <span class="spinner" style="--spinner-size: 10px" aria-hidden="true"></span> Drafting…
      {:else}
        <Icon name="zap" size={12} /> Draft message with agent
      {/if}
    </button>
    {#if drafting}
      <span class="dim draft-hint">
        {draftElapsed}s · drafting from your branch diff…
      </span>
    {:else if draftedAt}
      <AgentByline label="Draft" at={draftedAt} />
      <span class="dim draft-hint">Review and edit before creating.</span>
    {:else}
      <span class="dim draft-hint">Generates the title + description from your branch diff vs {target || 'target'}.</span>
    {/if}
  </div>

  <PrDraftHygieneBar
    {title}
    {description}
    sourceBranch={source}
    headSha={lastAgentDraftHeadSha || sourceHeadSha || null}
    liveHeadSha={sourceHeadSha || null}
    selectedProvider={draftingProvider}
    onproviderchange={selectDraftingProvider}
    ontitlechange={(next) => (title = next)}
    ondescriptionchange={(next) => (description = next)}
    knownIssues={issues.knownIssues}
    unavailableIssueKeys={issues.unavailableIssueKeys}
    {linkedTaskKey}
    onlinkedtaskchange={(next) => (linkedTaskKey = next)}
    {lastRefreshMerge}
    onmergeupdate={(next) => (lastRefreshMerge = next)}
    disabled={busy || drafting}
  />

  <div class="field">
    <label for="pr-title">Title</label>
    <input dir="auto" id="pr-title" class="input createpr-input" bind:value={title} disabled={busy} onkeydown={onSubmitKey} />
  </div>

  <div class="field">
    <label for="pr-desc">Description <span class="dim">(markdown)</span></label>
    <textarea dir="auto" id="pr-desc" class="input createpr-input" rows="6" bind:value={description} disabled={busy} onkeydown={onSubmitKey}></textarea>
  </div>
  <!-- Outward: say where it goes and who sees it before the button does it. -->
  <p class="cp-where dim">
    {#if source !== '' && source === target}
      <span class="cp-warn"><Icon name="warning" size={12} /> Pick a target branch different from the source.</span>
    {:else}
      Pushes <span class="mono">{source || 'the source branch'}</span> to origin, then opens the pull request on
      {providerName}{prRepo ? ` in ${prRepo.name}` : ''}. Everyone with access to the repository can see it; reviewers are notified.
    {/if}
  </p>
  </div>

  {#snippet footer()}
    <label class="draft-toggle" title="GitHub: draft PR · GitLab: 'Draft:' title prefix · Bitbucket: draft flag">
      <input type="checkbox" checked={openAsDraft} disabled={busy} onchange={toggleDraft} />
      Open as draft
    </label>
    <button class="btn" disabled={busy} onclick={requestClose}>Cancel</button>
    <button
      class="btn primary"
      disabled={!canCreate}
      title="Open pull request (⌘↵)"
      onclick={create}
    >
      {phase === 'pushing' ? 'Pushing…' : phase === 'creating' ? 'Opening…' : 'Open pull request'}
    </button>
  {/snippet}
</Modal>

<style>
  /* Selects must be able to shrink inside the flex row so a long branch name
     never forces the modal wider than the viewport. */
  .branch-row .field { min-width: 0; }
  .branch-row .createpr-input { inline-size: 100%; min-inline-size: 0; }
  .branch-swap { flex: none; align-self: center; color: var(--text-dim); }
  .branch-swap:hover:not(:disabled) { color: var(--text); }
  .draft-row {
    display: flex;
    align-items: center;
    gap: 10px;
    margin-bottom: 12px;
    flex-wrap: wrap;
  }
  /* Reviewer chips share the .input frame; the inner text field is chrome-less. */
  .chips-input {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 4px;
    height: auto;
    min-height: 30px;
    padding: 2px 6px;
  }
  /* The bare inner field drops its outline: the chip box carries the ring,
     like `.input:focus` / `.input-group:focus-within`. */
  .chips-input:focus-within {
    border-color: var(--accent-text);
    box-shadow: 0 0 0 3px var(--accent-soft-strong);
  }
  .chips-text {
    flex: 1;
    min-width: 120px;
    border: none;
    background: transparent;
    color: inherit;
    font: inherit;
    outline: none;
    padding: 2px;
  }
  .rev-chip {
    display: inline-flex;
    align-items: center;
    gap: 4px;
  }
  .cp-where {
    margin: 0;
    font-size: var(--fs-xs);
  }
  .cp-warn {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    color: var(--warning);
  }
  .rev-chip-x {
    display: inline-flex;
    border: none;
    background: none;
    color: inherit;
    cursor: pointer;
    padding: 0 2px;
  }
  .rev-suggest {
    margin-top: 4px;
    padding: 4px;
    display: flex;
    flex-direction: column;
    gap: 2px;
    max-height: 180px;
    overflow-y: auto;
  }
  .rev-suggest-item {
    display: flex;
    align-items: center;
    gap: 8px;
    padding: 4px 8px;
    border: none;
    background: transparent;
    border-radius: var(--radius-s);
    cursor: pointer;
    text-align: start;
    font-size: var(--fs-s);
    color: var(--text);
  }
  .rev-suggest-item:hover,
  .rev-suggest-item.active {
    background: var(--hover);
  }
  /* Draft toggle sits at the start of the footer, before the buttons. */
  .draft-toggle {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    font-size: var(--fs-s);
    cursor: pointer;
    margin-inline-end: auto;
    user-select: none;
  }
  .draft-hint {
    font-size: var(--fs-xs);
  }

  /* ── Mobile + tablet (≤1024px): stack the branch selectors so each gets full
     width (the arrow becomes a downward separator), and grow touch targets so
     the form is comfortable on a phone. The shared Modal already fits the
     viewport horizontally + scrolls when tall. ── */
  @media (max-width: 1024px) {
    .branch-row {
      flex-direction: column;
      align-items: stretch;
      gap: 8px;
    }
    .branch-swap {
      align-self: center;
      margin-top: 0 !important;
      transform: rotate(90deg);
    }
    /* Scoped to this modal's own controls so nothing leaks to other pages. */
    .createpr-input { font-size: var(--fs-l); }
    :is(input, select).createpr-input { block-size: 40px; }
    .draft-row > button { min-block-size: var(--hit-min); }
  }
</style>
