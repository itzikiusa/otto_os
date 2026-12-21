<script lang="ts">
  import { announceShown } from '../../lib/announce.svelte';
  import { announce } from '../../lib/announce.svelte';
  import { plural } from '../../lib/plural';
  import { onMount, onDestroy, tick } from 'svelte';
  import { api } from '../../lib/api/client';
  import { copyWithToast } from '../../lib/clipboard';
  import type { GitRecoveryEntry, GitInteractivePlan, GitBisectState, RepoStatusResp, MergeResult, RefsResp } from '../../lib/api/types';
  import { git } from '../../lib/stores/git.svelte';
  import { confirmer } from '../../lib/confirm.svelte';
  import { toasts } from '../../lib/toast.svelte';
  import { loadErrorText } from '../../lib/loadError';
  import Modal from '../../lib/components/Modal.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import Badge from '../../lib/components/Badge.svelte';
  import { gitBridge, type RecoveryMode } from '../../lib/diff/gitBridge.svelte';
  import { ListWindow } from '../../lib/listWindow.svelte';
  import { rebasePublishedNote } from './operationState';
  import { planRowKey } from './gitopsPlan';
  import {
    annotateReflogReachability,
    classifyBisectEnvironmentChanges,
    computeMultiRepoBatchFingerprint,
    countSkippedInBisectLog,
    estimateBisectRoundsAfterSkips,
    interpretMultiRepoApplyReport,
    validateMultiRepoBatchItems,
    type BisectEnvironmentAlert,
    type MultiRepoApplyReportResp,
  } from './gitWorktreeRecoveryInsights';

  let { repoId, initialMode = 'history', initialOnto, onclose, onresolve }: {
    repoId: string; initialMode?: RecoveryMode; initialOnto?: string;
    onclose: () => void; onresolve: () => void;
  } = $props();
  // This component is mounted per repository. Requests capture that identity;
  // closing while one runs cannot apply its result to another repository.
  // svelte-ignore state_referenced_locally
  const id = repoId;
  let alive = true;
  onDestroy(() => { alive = false; });
  // svelte-ignore state_referenced_locally
  let mode = $state<RecoveryMode | 'batch'>(initialMode);
  let busy = $state(false);
  // Spoken through the shell's always-mounted region: a status element
  // inserted together with its text is silent in VoiceOver.
  $effect(() => {
    if (busy) announce('Working…');
  });
  let error = $state('');
  let entries = $state.raw<GitRecoveryEntry[]>([]);
  let reflogFilter = $state('');
  let unreachableOnly = $state(false);
  let refSuggestions = $state.raw<string[]>([]);
  let reachableRefShas = $state.raw<string[]>([]);
  let unknownRefShas = $state.raw<string[]>([]);
  let reachabilityComplete = $state(true);
  let lastBisectSha = $state<string | null>(null);
  let bisectEnvAlert = $state.raw<BisectEnvironmentAlert | null>(null);

  // OT-13.22: Live candidate range intersected with unique skipped SHAs.
  interface DaemonBisectInsights {
    active: boolean;
    live_candidates: number;
    active_skipped_shas: string[];
    total_skipped_refs: number;
    estimate: {
      total_candidates: number;
      skipped_commits: number;
      testable_candidates: number;
      min_rounds: number;
      worst_case_rounds: number;
      ambiguous_culprit_range: boolean;
      summary: string;
    };
  }
  let bisectInsights = $state.raw<DaemonBisectInsights | null>(null);

  // OT-13.03: Interrupted branch operation recovery inventory & dry-run plan.
  interface DaemonInterruptedInventory {
    interrupted: boolean;
    operation_kind: string;
    current_branch?: string | null;
    original_branch?: string | null;
    original_head_sha?: string | null;
    staged_paths: string[];
    unstaged_paths: string[];
    untracked_paths: string[];
    unresolved_paths: { path: string; xy: string; description: string }[];
    stash?: { stash_oid: string; is_partial_stash: boolean } | null;
    summary: string;
  }
  interface DaemonRecoveryPlan {
    can_restore_immediately: boolean;
    blocked_by_unresolved: boolean;
    steps: string[];
    warnings: string[];
  }
  let interruptedInv = $state.raw<DaemonInterruptedInventory | null>(null);
  let recoveryPlan = $state.raw<DaemonRecoveryPlan | null>(null);

  // OT-13.02: Multi-repo batch update rehearsal & separately confirmed apply.
  type BatchStrategy = 'fast_forward' | 'merge' | 'rebase';
  interface BatchItemDraft {
    repo_id: string;
    label: string;
    selected: boolean;
    branch: string;
    expected_base_sha: string;
    target_ref_or_sha: string;
    strategy: BatchStrategy;
  }
  interface DaemonMultiRepoEntry {
    label: string;
    repo_path: string;
    branch: string;
    strategy: BatchStrategy;
    expected_base_sha: string;
    target_ref_or_sha: string;
    observed_base_sha?: string | null;
    resolved_target_sha?: string | null;
    branch_unchanged_verified: boolean;
    outcome: { kind: string; detail?: string; message?: string; conflicting_paths?: string[]; dirty_paths?: string[] };
  }
  interface DaemonMultiRepoReport {
    entries: DaemonMultiRepoEntry[];
    all_clean: boolean;
    can_apply_atomically: boolean;
    summary: string;
  }
  let batchItems = $state<BatchItemDraft[]>([]);
  let batchReport = $state.raw<DaemonMultiRepoReport | null>(null);
  let batchReportRepoIds = $state.raw<string[]>([]);
  let batchReportFingerprint = $state<string | null>(null);
  let batchApplyReport = $state.raw<MultiRepoApplyReportResp | null>(null);
  let batchAppliedSummary = $state<string | null>(null);
  const currentBatchFingerprint = $derived(computeMultiRepoBatchFingerprint(batchItems));
  const batchReportCurrent = $derived(
    Boolean(batchReport && batchReportFingerprint !== null && batchReportFingerprint === currentBatchFingerprint),
  );
  function onBatchInputEdited(): void {
    batchReport = null;
    batchReportFingerprint = null;
    batchApplyReport = null;
    batchAppliedSummary = null;
  }
  let more = $state(true);
  // svelte-ignore state_referenced_locally
  let onto = $state(initialOnto ?? '');
  let plan = $state<GitInteractivePlan | null>(null);
  function firstKeptIndex(): number {
    return plan?.commits.findIndex(c => c.action !== 'drop') ?? -1;
  }
  const firstKept = $derived(firstKeptIndex());
  const invalidFold = $derived(firstKept >= 0 && ['squash', 'fixup'].includes(plan!.commits[firstKept].action));
  let bisect = $state.raw<GitBisectState | null>(null);
  let good = $state(gitBridge.bisectTargets[id]?.good ?? '');
  let bad = $state(gitBridge.bisectTargets[id]?.bad ?? 'HEAD');
  const op = $derived(git.statusById[id]?.op_in_progress);

  const entryHayCache = new WeakMap<GitRecoveryEntry, string>();
  function entryHay(e: GitRecoveryEntry): string {
    let h = entryHayCache.get(e);
    if (h === undefined) { h = `${e.selector}\0${e.sha}\0${e.subject}`.toLowerCase(); entryHayCache.set(e, h); }
    return h;
  }
  const reflogAnnotated = $derived.by(() => {
    const reachable = new Set<string>(reachableRefShas);
    if (reachable.size === 0) {
      const headEntry = entries.find((e) => e.selector === 'HEAD@{0}');
      if (headEntry) reachable.add(headEntry.sha);
    }
    return annotateReflogReachability(entries, reachable, {
      unknownShas: new Set(unknownRefShas),
      complete: reachabilityComplete,
    });
  });
  const filteredEntries = $derived.by(() => {
    const q = reflogFilter.trim().toLowerCase();
    const base = unreachableOnly
      ? reflogAnnotated.items.filter((e) => e.reachabilityState === 'unreachable')
      : reflogAnnotated.items;
    if (!q) return base;
    return base.filter((e) => entryHay(e).includes(q));
  });
  const bisectSkipEstimate = $derived.by(() => {
    if (!bisect?.active || bisect.finished) return null;
    if (bisectInsights?.active) {
      return estimateBisectRoundsAfterSkips(
        bisectInsights.live_candidates,
        bisectInsights.active_skipped_shas.length,
      );
    }
    if (bisect.remaining === null) return null;
    const skipped = countSkippedInBisectLog(bisect.log);
    return estimateBisectRoundsAfterSkips(bisect.remaining, skipped);
  });
  let scrollEl = $state<HTMLDivElement | null>(null);
  const histLw = new ListWindow('.entry', { min: 60, overscan: 15, rowH: 52, selfScroll: true });
  const histWin = $derived(histLw.range(filteredEntries.length));
  $effect(() => {
    void histWin;
    histLw.measure(scrollEl);
  });

  /** Branch + recent reflog SHA suggestions for rebase/bisect revision inputs. */
  const revisionOptions = $derived.by(() => {
    const seen = new Set<string>(['HEAD']);
    for (const r of refSuggestions) seen.add(r);
    for (const e of entries.slice(0, 20)) seen.add(e.sha.slice(0, 10));
    return [...seen];
  });

  function copySha(e: MouseEvent, sha: string): void {
    e.stopPropagation();
    const val = e.shiftKey ? sha : sha.slice(0, 10);
    void copyWithToast(val, e.shiftKey ? 'full commit SHA' : 'commit SHA');
  }

  async function run(action: () => Promise<void>): Promise<void> {
    if (!alive || busy) return;
    busy = true; error = '';
    try { await action(); }
    catch (e) { if (alive) error = loadErrorText(e); }
    finally { if (alive) busy = false; }
  }
  async function loadHistory(reset = false): Promise<void> {
    const targetId = id;
    // Kept tips come only with the first page and are not reflog rows (G-005).
    const reflogRows = (list: GitRecoveryEntry[]) => list.filter((e) => !e.kept).length;
    const offset = reset ? 0 : reflogRows(entries);
    const rows = await api.get<GitRecoveryEntry[]>(`/repos/${encodeURIComponent(targetId)}/reflog?limit=50&skip=${offset}`);
    if (alive && id === targetId) { entries = reset ? rows : [...entries, ...rows]; more = reflogRows(rows) === 50; }
  }
  async function loadRefs(): Promise<void> {
    const targetId = id;
    try {
      const [r, reach] = await Promise.all([
        api.get<RefsResp>(`/repos/${encodeURIComponent(targetId)}/refs`),
        api
          .get<{ reachable_shas: string[]; unknown_shas?: string[]; complete?: boolean }>(
            `/repos/${encodeURIComponent(targetId)}/reflog/reachability?limit=200`,
          )
          .catch(() => null),
      ]);
      if (!alive || id !== targetId) return;
      refSuggestions = [
        ...r.local.map((b) => b.name),
        ...r.remote.map((b) => b.name),
        ...r.tags.slice(0, 20).map((t) => t.name),
      ];
      if (reach && Array.isArray(reach.reachable_shas)) {
        reachableRefShas = reach.reachable_shas;
        unknownRefShas = Array.isArray(reach.unknown_shas) ? reach.unknown_shas : [];
        reachabilityComplete = reach.complete !== false;
      } else {
        reachableRefShas = [
          ...r.local.map((b) => b.sha),
          ...r.remote.map((b) => b.sha),
          ...r.tags.map((t) => t.sha),
        ].filter((s): s is string => typeof s === 'string' && s.length > 0);
        unknownRefShas = [];
        reachabilityComplete = false;
      }
    } catch {
      /* best-effort suggestions */
    }
  }
  async function loadInterruptedAndBisect(targetId: string): Promise<void> {
    const [inv, bi] = await Promise.all([
      api
        .get<DaemonInterruptedInventory>(`/repos/${encodeURIComponent(targetId)}/recovery/interrupted`)
        .catch(() => null),
      api
        .get<DaemonBisectInsights>(`/repos/${encodeURIComponent(targetId)}/bisect/insights`)
        .catch(() => null),
    ]);
    if (!alive || id !== targetId) return;
    interruptedInv = inv;
    bisectInsights = bi;
  }
  async function previewInterruptedPlan(handling: 'refuse_if_unresolved' | 'preserve_unresolved' | 'reset_and_replay_from_backup'): Promise<void> {
    const targetId = id;
    await run(async () => {
      const planRes = await api.post<DaemonRecoveryPlan>(`/repos/${encodeURIComponent(targetId)}/recovery/plan`, {
        handling,
        drop_stash_after_restore: false,
        restore_untracked: true,
      });
      if (alive && id === targetId) recoveryPlan = planRes;
    });
  }
  async function executeInterruptedRestore(handling: 'preserve_unresolved' | 'reset_and_replay_from_backup'): Promise<void> {
    const targetId = id;
    const label = handling === 'preserve_unresolved' ? 'Preserve unresolved & restore' : 'Reset & replay from backup';
    const ok = await confirmer.ask(
      `${label} for interrupted ${interruptedInv?.operation_kind ?? 'operation'}? Original staged vs unstaged state will be reconstructed.`,
      { title: 'Restore interrupted operation', confirmLabel: label, danger: handling === 'reset_and_replay_from_backup' },
    );
    if (!ok || !alive || busy || id !== targetId) return;
    await run(async () => {
      await api.post(`/repos/${encodeURIComponent(targetId)}/recovery/restore`, {
        handling,
        drop_stash_after_restore: handling === 'reset_and_replay_from_backup',
        restore_untracked: true,
      });
      recoveryPlan = null;
      toasts.success('Interrupted operation restored');
      await refresh();
    });
  }
  async function initBatchDrafts(): Promise<void> {
    if (batchItems.length > 0) return;
    const repos = git.allRepos.length > 0 ? git.allRepos : git.repos;
    const seeded: BatchItemDraft[] = [];
    for (const repo of repos.slice(0, 12)) {
      const st = git.statusById[repo.id];
      const branch = st?.branch || 'main';
      let baseSha = '';
      try {
        const r = await api.get<RefsResp>(`/repos/${encodeURIComponent(repo.id)}/refs`);
        baseSha = r.local.find((b) => b.name === branch || b.is_current)?.sha ?? '';
      } catch {
        /* leave editable */
      }
      seeded.push({
        repo_id: repo.id,
        label: repo.name,
        selected: repo.id === id,
        branch,
        expected_base_sha: baseSha,
        target_ref_or_sha: st?.upstream || `origin/${branch}`,
        strategy: 'fast_forward',
      });
    }
    if (alive) batchItems = seeded;
  }
  async function rehearseBatch(): Promise<void> {
    const validation = validateMultiRepoBatchItems(batchItems);
    if (!validation.ok) {
      batchReport = null;
      batchReportFingerprint = null;
      error = validation.error ?? 'Select at least one complete repository to rehearse.';
      return;
    }
    const picked = validation.selectedItems;
    const fp = computeMultiRepoBatchFingerprint(batchItems);
    await run(async () => {
      batchAppliedSummary = null;
      batchApplyReport = null;
      const report = await api.post<DaemonMultiRepoReport>('/git/multi-repo/rehearse', {
        items: picked.map((p) => ({
          repo_id: p.repo_id,
          branch: p.branch.trim(),
          expected_base_sha: p.expected_base_sha.trim(),
          target_ref_or_sha: p.target_ref_or_sha.trim(),
          strategy: p.strategy,
          label: p.label,
        })),
      });
      if (alive) {
        batchReport = report;
        batchReportRepoIds = picked.map((p) => p.repo_id);
        batchReportFingerprint = fp;
      }
    });
  }
  async function applyRehearsedBatch(): Promise<void> {
    if (!batchReport || !batchReportCurrent || !batchReport.all_clean || !batchReport.can_apply_atomically) return;
    const ok = await confirmer.ask(
      `Apply rehearsed updates across ${plural(batchReport.entries.length, 'repository', 'repositories')}? Every pinned base SHA and target will be re-verified before moving refs.`,
      { title: 'Apply rehearsed multi-repo updates', confirmLabel: 'Apply updates', danger: true },
    );
    if (!ok || !alive || busy) return;
    await run(async () => {
      const res = await api.post<MultiRepoApplyReportResp>('/git/multi-repo/apply', {
        repo_ids: batchReportRepoIds,
        report: batchReport,
        confirmed: true,
        allow_partial: false,
      });
      if (!alive) return;
      const outcome = interpretMultiRepoApplyReport(res);
      batchApplyReport = res;
      batchAppliedSummary = outcome.summary;
      if (outcome.shouldClearRehearsal) {
        batchReport = null;
        batchReportFingerprint = null;
      }
      if (outcome.toastTone === 'success') {
        toasts.success(outcome.headline, outcome.summary);
      } else if (outcome.toastTone === 'warn') {
        error = outcome.summary;
        toasts.warn(outcome.headline, outcome.summary);
      } else {
        error = outcome.summary;
        toasts.error(outcome.headline, outcome.summary);
      }
    });
  }
  async function refresh(): Promise<void> {
    const targetId = id;
    await git.refreshStatus(targetId);
    const state = await api.get<GitBisectState>(`/repos/${encodeURIComponent(targetId)}/bisect`);
    if (alive && id === targetId) bisect = state;
    await loadInterruptedAndBisect(targetId);
    if (alive && id === targetId && mode === 'history') await loadHistory(true);
  }
  onMount(() => {
    void loadRefs();
    void run(async () => { await refresh(); if (mode !== 'history') await loadHistory(true); });
  });

  async function recover(entry: GitRecoveryEntry): Promise<void> {
    if (!alive || busy) return;
    const targetId = id;
    const name = await confirmer.promptText(`Create a branch at ${entry.sha.slice(0, 10)}. Your current branch and files stay in place.`, {
      title: 'Recover a commit', placeholder: `recovery/${entry.sha.slice(0, 8)}`, confirmLabel: 'Create branch',
    });
    if (!name || !alive || busy || id !== targetId) return;
    await run(async () => {
      const status = await api.post<RepoStatusResp>(`/repos/${encodeURIComponent(targetId)}/branch`, { name, start_point: entry.sha, checkout: false });
      git.setStatus(targetId, status); toasts.success('Recovery branch created', name);
    });
  }
  function inspect(sha: string): void { gitBridge.focusCommit(id, sha); onclose(); }
  async function preview(): Promise<void> {
    const targetId = id;
    await run(async () => {
      plan = null;
      const result = await api.get<GitInteractivePlan>(`/repos/${encodeURIComponent(targetId)}/rebase/plan?onto=${encodeURIComponent(onto)}`);
      if (alive && id === targetId) plan = result;
    });
  }
  function move(index: number, delta: number): void {
    if (!plan || busy) return;
    const commits = [...plan.commits];
    const other = index + delta;
    if (other < 0 || other >= commits.length) return;
    [commits[index], commits[other]] = [commits[other], commits[index]];
    plan = { ...plan, commits };
  }
  /** G-272: on a row's action menu p/e/s/f set the action, Alt+↑/↓ move the row (focus follows). */
  async function planKey(e: KeyboardEvent, index: number): Promise<void> {
    if (!plan || busy) return;
    const k = planRowKey(e);
    if (!k) return;
    e.preventDefault();
    if ('action' in k) {
      const first = firstKeptIndex();
      if ((first >= 0 && index > first) || (k.action !== 'squash' && k.action !== 'fixup')) plan.commits[index].action = k.action;
      return;
    }
    move(index, k.move);
    await tick();
    document.querySelector<HTMLElement>(`[data-plan-row="${index + k.move}"] select`)?.focus();
  }
  async function startRebase(): Promise<void> {
    if (!alive || busy || !plan || invalidFold || firstKept < 0) return;
    const targetId = id;
    const snapshot = $state.snapshot(plan);
    const st = git.statusById[targetId];
    const published = st ? rebasePublishedNote(snapshot.commits.length, st.upstream, st.ahead) : '';
    const yes = await confirmer.ask(`Replay ${plural(snapshot.commits.length, 'commit')} in the displayed order onto ${snapshot.onto_sha.slice(0, 10)}? This rewrites local history.${published}`, {
      title: 'Start interactive rebase', confirmLabel: 'Start rebase', danger: true,
    });
    if (!yes || !alive || busy || id !== targetId) return;
    await run(async () => {
      const status = await api.post<RepoStatusResp>(`/repos/${encodeURIComponent(targetId)}/rebase/plan`, snapshot);
      git.setStatus(targetId, status); if (alive && id === targetId) plan = null;
      await refresh();
      if (alive && id === targetId && status.changes.some(c => c.kind === 'conflicted')) onresolve();
    });
  }
  async function rebaseAction(action: 'continue' | 'skip' | 'abort'): Promise<void> {
    if (!alive || busy) return;
    const targetId = id;
    if (action !== 'continue' && !await confirmer.ask(action === 'skip' ? 'Skip the current commit and discard all uncommitted changes in this worktree?' : 'Abort the rebase and restore the original branch?', {
      title: action === 'skip' ? 'Skip commit' : 'Abort rebase', confirmLabel: action === 'skip' ? 'Skip' : 'Abort', danger: true,
    })) return;
    if (!alive || busy || id !== targetId) return;
    await run(async () => {
      let status: RepoStatusResp;
      if (action === 'continue') {
        const result = await api.post<MergeResult>(`/repos/${encodeURIComponent(targetId)}/merge/commit`, {}); status = result.repo_status;
      } else { status = await api.post<RepoStatusResp>(`/repos/${encodeURIComponent(targetId)}/${action === 'skip' ? 'rebase/skip' : 'merge/abort'}`, {}); }
      git.setStatus(targetId, status); await refresh();
      if (alive && id === targetId && status.changes.some(c => c.kind === 'conflicted')) onresolve();
    });
  }
  async function bisectAction(action: 'start' | 'good' | 'bad' | 'skip' | 'reset'): Promise<void> {
    if (!alive || busy) return;
    const targetId = id;
    if (action === 'start' && !await confirmer.ask('Start bisect? Git will check out candidate commits for you to test, and End bisect returns to your current branch.', { title: 'Start bisect', confirmLabel: 'Start', danger: false })) return;
    if (!alive || busy || id !== targetId) return;
    await run(async () => {
      const prevSha = bisect?.current_sha ?? lastBisectSha;
      gitBridge.bisectTargets[targetId] = { good, bad };
      const state = await api.post<GitBisectState>(`/repos/${encodeURIComponent(targetId)}/bisect`, { op: action, good, bad, expected_head: bisect?.current_sha });
      if (alive && id === targetId) {
        bisect = state;
        if (state.active && prevSha && state.current_sha && prevSha !== state.current_sha) {
          const changed = await api
            .get<{ files?: { path: string; old_path?: string | null }[] }>(
              `/repos/${encodeURIComponent(targetId)}/diff?target=${encodeURIComponent(`range:${prevSha}..${state.current_sha}`)}&summary=true`,
            )
            .then((d) => (d.files ?? []).map((f) => ({ path: f.path, old_path: f.old_path ?? null })))
            .catch(() => null);
          bisectEnvAlert = classifyBisectEnvironmentChanges(prevSha, state.current_sha, changed);
        } else if (!state.active) {
          bisectEnvAlert = null;
        }
        lastBisectSha = state.active ? state.current_sha : null;
      }
      await loadInterruptedAndBisect(targetId);
      await git.refreshStatus(targetId);
    });
  }
</script>

<Modal title="Git recovery tools" width={820} dismissable={!busy} {onclose}>
  <div class="tools">
    <nav aria-label="Recovery tools">
      <!-- Mode switch is a segmented control, not three buttons with the active
           one painted as the primary action (which read as "click me"). -->
      <div class="segmented" role="group" aria-label="Recovery tool">
        {#each [{ id: 'history', label: 'Recovery history' }, { id: 'rebase', label: 'Interactive rebase' }, { id: 'bisect', label: 'Bisect' }, { id: 'batch', label: 'Multi-repo update' }] as tab}
          <button class:active={mode === tab.id} aria-pressed={mode === tab.id} onclick={() => { mode = tab.id as RecoveryMode | 'batch'; if (tab.id === 'batch') void initBatchDrafts(); }}>{tab.label}</button>
        {/each}
      </div>
      <button class="btn" disabled={busy} onclick={() => run(refresh)}>Refresh</button>
    </nav>
    {#if interruptedInv?.interrupted}
      <div class="interrupted-box" role="region" aria-label="Interrupted operation recovery" data-testid="interrupted-recovery-panel">
        <p><strong>Interrupted operation detected:</strong> {interruptedInv.summary}</p>
        {#if interruptedInv.unresolved_paths.length > 0}
          <p class="dim">Unresolved paths: {interruptedInv.unresolved_paths.map((u) => `${u.path} (${u.xy})`).join(', ')}</p>
        {/if}
        <div class="actions">
          <button type="button" class="btn small" disabled={busy} onclick={() => void previewInterruptedPlan('preserve_unresolved')}>Preview recovery plan</button>
          <button type="button" class="btn small" disabled={busy} onclick={() => void executeInterruptedRestore('preserve_unresolved')}>Preserve unresolved &amp; restore…</button>
          <button type="button" class="btn small danger" disabled={busy} onclick={() => void executeInterruptedRestore('reset_and_replay_from_backup')}>Reset &amp; replay from backup…</button>
        </div>
        {#if recoveryPlan}
          <ul class="plan-steps">
            {#each recoveryPlan.steps as step (step)}<li>{step}</li>{/each}
            {#each recoveryPlan.warnings as w (w)}<li class="error">{w}</li>{/each}
          </ul>
        {/if}
      </div>
    {/if}
    {#if error}<p class="error" use:announceShown={{ text: error, assertive: true }}>{error}</p>{/if}
    {#if busy}<p>Working…</p>{/if}
    <datalist id="git-recovery-refs-{id}">
      {#each revisionOptions as opt (opt)}
        <option value={opt}></option>
      {/each}
    </datalist>
    {#if mode === 'history'}
      <p>Browse previous HEAD positions and the tips Otto kept before a delete, reset, amend, rebase or discard (30 days). Recover creates a new branch without moving your current branch.</p>
      {#if entries.length > 0}
        <div class="reflog-bar">
          <input
            type="search"
            dir="auto"
            placeholder="Filter reflog by selector, SHA, or message…"
            aria-label="Filter recovery history"
            bind:value={reflogFilter}
          />
          <button
            type="button"
            class="btn small ghost"
            aria-pressed={unreachableOnly}
            data-testid="reflog-unreachable-toggle"
            title="Show commits not currently on HEAD or kept by Otto (read-only)"
            onclick={() => (unreachableOnly = !unreachableOnly)}
          >Unreachable ({reflogAnnotated.unreachableCount})</button>
        </div>
      {/if}
      <div class="scroll" bind:this={scrollEl} bind:clientHeight={histLw.viewH} onscroll={histLw.onscroll}>
        {#if histWin.top}<div style:height="{histWin.top}px" aria-hidden="true"></div>{/if}
        {#each filteredEntries.slice(histWin.start, histWin.end) as entry (entry.selector)}
          <div class="entry">
            <div>
              <code>{entry.selector} · {entry.sha.slice(0, 10)}</code>
              {#if entry.reachabilityState === 'unreachable'}
                <Badge tone="warn" variant="outline" label="Unreachable" title={entry.recoveryCommand} />
              {:else if entry.reachabilityState === 'unknown'}
                <Badge tone="neutral" variant="outline" label="Unverified" title="Reachability could not be fully verified" />
              {/if}
              <p>{entry.subject}</p>
            </div>
            <button
              type="button"
              class="icon-btn"
              onclick={(e) => copySha(e, entry.sha)}
              title="Copy SHA ({entry.sha.slice(0, 10)}) — Shift-click for full SHA"
              aria-label="Copy SHA {entry.sha.slice(0, 10)}"
            ><Icon name="copy" size={12} /></button>
            <button type="button" class="btn small" onclick={() => inspect(entry.sha)}>Inspect</button>
            <button type="button" class="btn small" disabled={busy} onclick={() => recover(entry)}>Recover…</button>
          </div>
        {/each}
        {#if histWin.bottom}<div style:height="{histWin.bottom}px" aria-hidden="true"></div>{/if}
        {#if entries.length === 0 && !busy}<p>No recovery history is available.</p>{/if}
        {#if entries.length > 0 && filteredEntries.length === 0}<p>No reflog entries match “{reflogFilter}”.</p>{/if}
      </div>
      <button type="button" class="btn" disabled={busy || !more} onclick={() => run(() => loadHistory())}>Load more</button>
    {:else if mode === 'rebase'}
      {#if op === 'rebase'}
        <p>A rebase is in progress. At an Edit stop, amend the current commit from the graph’s WIP row, then continue.</p>
        <div class="actions">
          <button class="btn primary" disabled={busy} onclick={() => rebaseAction('continue')}>Continue rebase</button>
          <button class="btn" disabled={busy} onclick={onresolve}>Open conflict resolver</button>
          <button class="btn" disabled={busy} onclick={() => rebaseAction('skip')}>Skip commit…</button>
          <button class="btn danger" disabled={busy} onclick={() => rebaseAction('abort')}>Abort…</button>
        </div>
      {:else}
        <p>Preview linear commits, reorder them, squash or fix up into the previous commit, drop one, or stop to edit. Commit or stash changes before starting.</p>
        <div class="actions"><label>Onto revision <input dir="auto" list="git-recovery-refs-{id}" bind:value={onto} oninput={() => { plan = null; }} placeholder="main or a commit SHA" disabled={busy} /></label>
          <button class="btn" disabled={busy || !onto.trim()} onclick={preview}>Preview plan</button></div>
        {#if plan}
          <p>{plural(plan.commits.length, 'commit')} · current {plan.head_sha.slice(0, 10)} → onto {plan.onto_sha.slice(0, 10)}</p>
          <div class="scroll">
            {#each plan.commits as commit, index (commit.sha)}
              <div class="entry" data-plan-row={index}>
                <span>{index + 1}</span>
                <select aria-label="Action for {commit.subject}" title="p pick · e edit · s squash · f fixup · ⌥↑/⌥↓ move" bind:value={commit.action} disabled={busy} onkeydown={(e) => planKey(e, index)}>
                  <option value="pick">Pick</option><option value="edit">Edit</option><option value="squash" disabled={firstKept < 0 || index <= firstKept}>Squash</option><option value="fixup" disabled={firstKept < 0 || index <= firstKept}>Fixup (keep the previous message)</option><option value="drop">Drop</option>
                </select>
                <div><code>{commit.sha.slice(0, 10)}</code><p>{commit.subject}</p></div>
                <button
                  type="button"
                  class="icon-btn"
                  onclick={(e) => copySha(e, commit.sha)}
                  title="Copy SHA ({commit.sha.slice(0, 10)}) — Shift-click for full SHA"
                  aria-label="Copy SHA {commit.sha.slice(0, 10)}"
                ><Icon name="copy" size={12} /></button>
                <button class="btn small" aria-label="Move {commit.subject} up" title="Move {commit.subject} up" disabled={busy || index === 0} onclick={() => move(index, -1)}><Icon name="arrowUp" size={12} /></button>
                <button class="btn small" aria-label="Move {commit.subject} down" title="Move {commit.subject} down" disabled={busy || index === plan!.commits.length - 1} onclick={() => move(index, 1)}><Icon name="arrowDown" size={12} /></button>
              </div>
            {/each}
          </div>
          {#if invalidFold}<p class="error">The first commit you keep must be Pick or Edit.</p>{/if}
          <button class="btn primary" disabled={busy || firstKept < 0 || invalidFold} onclick={startRebase}>Start rebase…</button>
        {/if}
      {/if}
    {:else if mode === 'bisect'}
      {#if bisect?.active}
        <p>{bisect.finished ? 'First bad commit found' : 'Test the current candidate, then mark the result.'}</p>
        <div class="entry"><div><code>{bisect.first_bad ?? bisect.current_sha}</code><p>{bisect.current_subject}</p></div>
          <button
            type="button"
            class="icon-btn"
            onclick={(e) => copySha(e, bisect!.first_bad ?? bisect!.current_sha)}
            title="Copy SHA — Shift-click for full SHA"
            aria-label="Copy bisect commit SHA"
          ><Icon name="copy" size={12} /></button>
          <button class="btn" onclick={() => inspect(bisect!.first_bad ?? bisect!.current_sha)}>Inspect in graph</button></div>
        {#if bisectSkipEstimate}
          <p class="bisect-est" class:warn={bisectSkipEstimate.ambiguousCulpritRange} data-testid="bisect-skip-estimate">
            {bisectSkipEstimate.summary}
          </p>
        {:else if bisect.remaining !== null && !bisect.finished}
          <p>{plural(bisect.remaining, 'commit')} {bisect.remaining === 1 ? 'remains' : 'remain'} in the range.</p>
        {/if}
        {#if bisectEnvAlert?.requiresAttention}
          <p class="bisect-env-warn" role="note" data-testid="bisect-env-alert">{bisectEnvAlert.summary}</p>
        {/if}
        <div class="actions">
          {#if !bisect.finished}
            <button class="btn primary" disabled={busy} onclick={() => bisectAction('good')}>Works (good)</button>
            <button class="btn" disabled={busy} onclick={() => bisectAction('bad')}>Broken (bad)</button>
            <button class="btn" disabled={busy} onclick={() => bisectAction('skip')}>Can’t test (skip)</button>
          {/if}
          <button class="btn" disabled={busy} onclick={() => bisectAction('reset')}>End bisect / return to branch</button>
        </div>
        {#if bisect.output}<pre>{bisect.output}</pre>{/if}
        <details><summary>Bisect history</summary><pre>{bisect.log}</pre></details>
      {:else}
        <p>Choose known good and bad revisions, or select them from a commit’s graph menu. Progress survives closing Otto.</p>
        <label>Known good <input dir="auto" list="git-recovery-refs-{id}" bind:value={good} placeholder="Commit SHA or revision" disabled={busy} /></label>
        <label>Known bad <input dir="auto" list="git-recovery-refs-{id}" bind:value={bad} placeholder="HEAD" disabled={busy} /></label>
        <button class="btn primary" disabled={busy || !good.trim() || !bad.trim()} onclick={() => bisectAction('start')}>Start bisect…</button>
      {/if}
    {/if}
    {#if mode === 'batch'}
      <div class="batch-box" data-testid="multi-repo-rehearsal-panel">
        <p>Rehearse branch updates across multiple repositories against pinned base SHAs before moving any branch tip.</p>
        {#if batchAppliedSummary}<p class="dim">{batchAppliedSummary}</p>{/if}
        <div class="scroll">
          {#each batchItems as item, idx (item.repo_id)}
            <div class="entry">
              <input type="checkbox" bind:checked={item.selected} onchange={onBatchInputEdited} aria-label="Include {item.label}" disabled={busy} />
              <div>
                <strong>{item.label}</strong>
                <div class="batch-fields">
                  <input dir="ltr" bind:value={item.branch} oninput={onBatchInputEdited} placeholder="Branch" aria-label="Branch for {item.label}" disabled={busy} />
                  <input dir="ltr" bind:value={item.expected_base_sha} oninput={onBatchInputEdited} placeholder="Pinned base SHA" aria-label="Pinned base SHA for {item.label}" disabled={busy} />
                  <input dir="ltr" bind:value={item.target_ref_or_sha} oninput={onBatchInputEdited} placeholder="Target ref or SHA" aria-label="Target ref for {item.label}" disabled={busy} />
                  <select bind:value={item.strategy} onchange={onBatchInputEdited} aria-label="Strategy for {item.label}" disabled={busy}>
                    <option value="fast_forward">Fast-forward</option>
                    <option value="merge">Merge</option>
                    <option value="rebase">Rebase</option>
                  </select>
                </div>
              </div>
            </div>
          {/each}
        </div>
        <div class="actions">
          <button type="button" class="btn" disabled={busy} onclick={() => void rehearseBatch()}>Rehearse batch (dry run)</button>
          <button
            type="button"
            class="btn primary"
            data-testid="multi-repo-apply-btn"
            disabled={busy || !batchReport || !batchReportCurrent || !batchReport.all_clean || !batchReport.can_apply_atomically}
            onclick={() => void applyRehearsedBatch()}
          >Apply rehearsed updates…</button>
        </div>
        {#if batchApplyReport}
          <div class="scroll" data-testid="multi-repo-apply-report">
            {#each batchApplyReport.entries as a (`${a.repo_path}:${a.branch}`)}
              <div class="entry">
                <div>
                  <strong>{a.label}</strong> · <code>{a.branch}</code>
                  <p class="dim">
                    {#if a.outcome.kind === 'updated'}
                      Updated {a.outcome.before_sha?.slice(0, 8)} → {a.outcome.after_sha?.slice(0, 8)}
                    {:else if a.outcome.kind === 'already_up_to_date'}
                      Already up to date ({a.outcome.sha?.slice(0, 8)})
                    {:else if a.outcome.kind === 'skipped'}
                      Skipped — {a.outcome.reason ?? 'not applied'}
                    {:else}
                      Failed — {a.outcome.error ?? 'apply error'}
                    {/if}
                  </p>
                </div>
                <Badge
                  tone={a.outcome.kind === 'updated' || a.outcome.kind === 'already_up_to_date' ? 'ok' : a.outcome.kind === 'failed' ? 'bad' : 'warn'}
                  label={a.outcome.kind}
                />
              </div>
            {/each}
          </div>
        {/if}
        {#if batchReport}
          <p class="dim">{batchReport.summary}</p>
          <div class="scroll" data-testid="multi-repo-rehearsal-report">
            {#each batchReport.entries as e (`${e.repo_path}:${e.branch}`)}
              <div class="entry">
                <div>
                  <strong>{e.label}</strong> · <code>{e.branch}</code> → <code>{e.target_ref_or_sha}</code>
                  <p class="dim">Outcome: {e.outcome.kind}{e.outcome.conflicting_paths?.length ? ` (${e.outcome.conflicting_paths.join(', ')})` : ''}{e.outcome.detail ? ` — ${e.outcome.detail}` : ''}{e.outcome.message ? ` — ${e.outcome.message}` : ''}</p>
                </div>
                <Badge tone={e.outcome.kind === 'clean_fast_forward' || e.outcome.kind === 'clean_merge' ? 'ok' : 'warn'} label={e.outcome.kind} />
              </div>
            {/each}
          </div>
        {/if}
      </div>
    {/if}
  </div>
</Modal>
<style>
  .tools { padding: 16px; display: flex; flex-direction: column; gap: 12px; min-width: 0; }
  nav, .actions { display: flex; flex-wrap: wrap; align-items: end; gap: 8px; }
  nav { align-items: center; justify-content: space-between; }
  p { margin: 4px 0; overflow-wrap: anywhere; }
  label { display: flex; flex-direction: column; gap: 4px; flex: 1; }
  input, select { padding: 6px; color: var(--text); background: var(--surface); border: 1px solid var(--border); border-radius: var(--radius-s); min-width: 0; }
  .scroll { max-height: 45vh; overflow: auto; }
  .entry { display: flex; align-items: center; gap: 8px; padding: 10px 0; border-bottom: 1px solid var(--border); }
  .entry > div { flex: 1; min-width: 0; }
  code { font-size: var(--fs-xs); overflow-wrap: anywhere; }
  pre { white-space: pre-wrap; overflow-wrap: anywhere; max-height: 25vh; overflow: auto; }
  .error { color: var(--danger); }
  .reflog-bar { display: flex; flex-wrap: wrap; align-items: center; gap: 8px; }
  .reflog-bar input { flex: 1; min-inline-size: 180px; }
  .bisect-est { font-size: var(--fs-s); color: var(--text-dim); }
  .bisect-est.warn, .bisect-env-warn { padding: 6px 8px; border-radius: var(--radius-s); background: var(--warning-soft); color: var(--text); font-size: var(--fs-s); }
  .interrupted-box { padding: 10px 12px; border: 1px solid var(--border); border-radius: var(--radius-s); background: var(--warning-soft); display: flex; flex-direction: column; gap: 6px; font-size: var(--fs-s); }
  .plan-steps { margin: 4px 0 0; padding-inline-start: 18px; font-size: var(--fs-xs); display: grid; gap: 2px; }
  .batch-box { display: flex; flex-direction: column; gap: 8px; }
  .batch-fields { display: grid; grid-template-columns: repeat(auto-fit, minmax(120px, 1fr)); gap: 6px; margin-block-start: 4px; }
  @media (max-width: 640px) { .entry { flex-wrap: wrap; } .entry > div { flex-basis: 55%; } }
</style>
