<script lang="ts">
  import { announceShown } from '../../lib/announce.svelte';
  import { threadChangesLive } from './threadChangesLive.svelte';
  import { changeCount } from '../../lib/gitNextStep';
  // Review an uncommitted change, one outgoing commit or the full outgoing range.
  import { liveCandidates, planFocusAction } from './changesFocus';
  import ChangesFocusPicker from './ChangesFocusPicker.svelte';
  import ThreadChangesDiffPane, { type DiffAnchor } from './ThreadChangesDiffPane.svelte';
  import ThreadChangesFileList, { type CommitChangeRow } from './ThreadChangesFileList.svelte';
  import ThreadChangesScopeBar from './ThreadChangesScopeBar.svelte';
  import ThreadCommitSheet from './ThreadCommitSheet.svelte';
  import ThreadPrScopeModal from './ThreadPrScopeModal.svelte';
  import AgentUndoModal from './AgentUndoModal.svelte';
  import {
    captureFilterAnchor,
    dismissSuspendedFilter,
    filterChangeRows,
    openFocusedFile,
    reconcileSelection,
    restoreSuspendedFilter,
    updateUserFilterQuery,
    type PendingScrollRestore,
    type SuspendedFileFilter,
  } from './changesFilterState';
  import {
    analyzeChangesOwnership,
    defaultWorkingDiffSide,
    groupWorkingRows,
    planDiscardAction,
    planStageAction,
    resolveWorkingDiffTarget,
    type EnrichedChangeRow,
    type WorkingDiffSide,
  } from './changesOwnership';
  import { collectAgentEditSources } from './threadAgentEdits';
  import { buildLiveChildChangeContributions, findIndependentChildChangesWaitingIntegration } from './childIntegrationHighlight';
  import { runtimeViews } from './runtime/runtimeView.svelte';
  import { tick } from 'svelte';
  import { api, isAbortError } from '../../lib/api/client';
  import { confirmer } from '../../lib/confirm.svelte';
  import { toasts } from '../../lib/toast.svelte';
  import Badge from '../../lib/components/Badge.svelte';
  import EmptyState from '../../lib/components/EmptyState.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import { loadErrorText } from '../../lib/loadError';
  import { plural } from '../../lib/plural';
  import { onTabKey } from '../../lib/tabKeys';
  import { git } from '../../lib/stores/git.svelte';
  import type { CommitInfo, DiffResp, DiscardReq, RepoStatusResp, StageHunkReq, StageHunkResp } from '../../lib/api/types';
  import { assembleComposerMessage, type ComposerContext } from './runtime/composerContext';
  import { runtimeThreads } from './runtime/runtimeThreads.svelte';
  import { toastError } from '../../lib/toastError';
  import { newId } from '../../lib/id';
  import { viewport } from '../../lib/stores/viewport.svelte';
  import DiffReviewDrafts from './DiffReviewDrafts.svelte';
  import { ReviewDrafts } from './runtime/reviewDrafts.svelte';
  import DiffReviewBar from './DiffReviewBar.svelte';
  import { readyForReview, reviewMessage, type ReviewNote } from './runtime/reviewNotes';
  import { reviewNotes } from './runtime/reviewNotes.svelte';
  import { threadRepos } from './threadRepos.svelte';
  import { threads } from './threadsStore.svelte';

  interface Props {
    workspaceId: string | null;
    sessionCwd: string | null;
    wsKey: string;
    threadId?: string | null;
    visible: boolean;
    oncontext?: (context: ComposerContext, threadId: string) => boolean;
  }
  let { workspaceId, sessionCwd, wsKey, threadId = null, oncontext, visible }: Props = $props();

  const MAX_COMMITS = 50;
  /** Diff lines rendered (and highlighted) per step of a long file. */
  const LINE_STEP = 1000;

  let statusRetry = $state(0);
  let scope = $state<'working' | 'commits'>('working');
  let commits = $state.raw<CommitInfo[]>([]);
  let commitTarget = $state<string | null>(null);
  let commitFiles = $state.raw<CommitChangeRow[]>([]);
  let commitsLoading = $state(false);
  let commitsError = $state<string | null>(null);
  let commitsRetry = $state(0);

  let selectedPath = $state<string | null>(null);
  let ambiguousFocus = $state.raw<{ want: string; paths: string[] } | null>(null);
  let fileQuery = $state('');
  let suspendedFilter = $state.raw<SuspendedFileFilter | null>(null);
  let pendingAnchor = $state.raw<SuspendedFileFilter | null>(null);
  let pendingScroll = $state.raw<PendingScrollRestore | null>(null);
  let workingDiffSide = $state<WorkingDiffSide>('worktree');
  let prScopeOpen = $state(false);
  let commitSheetOpen = $state(false);
  let agentUndoPath = $state<string | null>(null);
  let hunkBusy = $state(false);

  let diffResp = $state.raw<DiffResp | null>(null);
  let diffLoading = $state(false);
  let diffError = $state<string | null>(null);
  let diffRetry = $state(0);
  let diffMode = $state<'unified' | 'split'>('unified');
  let filesPaneEl = $state<HTMLDivElement | null>(null);
  let diffPaneEl = $state<HTMLDivElement | null>(null);
  let hunkCursor = $state(0);
  /** `target\0path` whose per-file cap (`too_large`) the person lifted with "Load full". */
  let fullFor = $state<string | null>(null);
  let lineBudget = $state(LINE_STEP);

  const repo = $derived(threadRepos.repoFor(sessionCwd, workspaceId));
  const lookupError = $derived(threadRepos.error(sessionCwd, workspaceId));
  let pending = $state<{ hunk: number; from: number; to: number } | null>(null);
  let activeAnchor = $state.raw<DiffAnchor | null>(null);
  const live = threadChangesLive({
    repoId: () => repo?.id, path: () => selectedPath, retry: () => statusRetry,
    visible: () => visible, reviewing: () => pending !== null,
  });
  const status = $derived(live.status);
  const pauseNotice = 'Files changed on disk. Save or cancel this note to refresh.';
  const ahead = $derived(status?.upstream ? (status.ahead ?? 0) : 0);
  const allRange = $derived(status?.upstream ? `range:${status.upstream}...HEAD` : null);
  const activeScope = $derived(scope === 'commits' && ahead > 0 ? 'commits' : 'working');

  const agentSources = $derived(collectAgentEditSources(repo, threadId));
  const ownership = $derived(
    analyzeChangesOwnership({
      changes: status?.changes ?? [],
      summary: live.summary,
      repoPath: repo?.path,
      agentSources,
    }),
  );
  const workingRows = $derived(ownership.rows);
  // OT-03.25: Derive pending independent child changes waiting for parent integration
  // from actual remaining worktree/branch differences rather than stale file_change history.
  const integrationOverview = $derived.by(() => {
    if (activeScope !== 'working' || !threadId) return null;
    const children = runtimeThreads.allChildrenOf(threadId);
    if (children.length === 0) return null;
    const parentChangedFiles = workingRows.map((r) => r.path);
    const childContributions = buildLiveChildChangeContributions({
      parentThreadId: threadId,
      parentCwd: sessionCwd,
      parentRepoId: repo?.id ?? null,
      parentWorkingFiles: parentChangedFiles,
      children: children.map((child) => {
        const proj = runtimeViews.projections[child.id];
        const historicalEditedFiles = (proj?.items ?? [])
          .flatMap((it) => it.type === 'file_change' && it.file_name ? [it.file_name] : []);
        const childRepo = child.cwd && child.cwd !== sessionCwd ? threadRepos.repoFor(child.cwd, child.workspace_id) : null;
        return {
          id: child.id,
          title: child.title,
          cwd: child.cwd,
          status: child.status,
          last_turn_status: child.last_turn_status,
          last_active_at: child.last_active_at,
          meta: (child.meta as Record<string, unknown> | null | undefined) ?? null,
          historicalEditedFiles,
          childRepoId: childRepo?.id ?? null,
          childRepoStatus: childRepo ? (git.statusById[childRepo.id] ?? null) : null,
        };
      }),
    });
    return findIndependentChildChangesWaitingIntegration({
      parentThreadId: threadId,
      parentChangedFiles,
      childContributions,
    });
  });
  const rows = $derived<readonly { path: string; oldPath: string | null; kind: string; added: number | null; deleted: number | null }[]>(
    activeScope === 'commits' ? commitFiles : workingRows,
  );
  const filteredWorkingRows = $derived(filterChangeRows(workingRows, fileQuery));
  const groupedWorking = $derived(groupWorkingRows(filteredWorkingRows));
  const filteredCommitRows = $derived(filterChangeRows(commitFiles, fileQuery));
  const filteredRows = $derived(activeScope === 'commits' ? filteredCommitRows : groupedWorking.orderedRows);
  const selectedWorkingRow = $derived(activeScope === 'working' && selectedPath ? (ownership.byPath.get(selectedPath) ?? null) : null);
  const selectedOldPath = $derived(rows.find((r) => r.path === selectedPath)?.oldPath ?? null);
  const selectedIdx = $derived(filteredRows.findIndex((r) => r.path === selectedPath));

  let lastSideKey: string | null = null;
  $effect(() => {
    const row = selectedWorkingRow;
    const key = row ? `${row.path}:${row.stageState}` : null;
    if (key !== lastSideKey) {
      lastSideKey = key;
      workingDiffSide = defaultWorkingDiffSide(row);
    }
  });
  const diffTarget = $derived(
    activeScope === 'commits' ? commitTarget : resolveWorkingDiffTarget(selectedWorkingRow, workingDiffSide),
  );

  function clearPausedFilter(): void {
    suspendedFilter = null;
    pendingAnchor = null;
    pendingScroll = null;
  }

  function stepFile(delta: -1 | 1): void {
    if (filteredRows.length < 2) return;
    const base = selectedIdx >= 0 ? selectedIdx : 0;
    const next = (base + delta + filteredRows.length) % filteredRows.length;
    selectedPath = filteredRows[next].path;
    hunkCursor = 0;
  }

  async function stageFile(row: EnrichedChangeRow): Promise<void> {
    const owner = repo?.id;
    if (!owner) return;
    const plan = planStageAction(row);
    if (plan.needsConfirm) {
      const ok = await confirmer.ask(plan.message, {
        title: plan.title,
        confirmLabel: plan.confirmLabel,
        danger: false,
      });
      if (!ok || repo?.id !== owner) return;
    }
    try {
      await git.stage(owner, [row.path], plan.stage);
      toasts.info(plan.stage ? 'Staged' : 'Unstaged', row.path);
      statusRetry++;
    } catch (e) { toastError(plan.stage ? 'Couldn’t stage file' : 'Couldn’t unstage file', e); }
  }

  async function discardFile(row: EnrichedChangeRow | string): Promise<void> {
    const owner = repo?.id;
    if (!owner) return;
    const path = typeof row === 'string' ? row : row.path;
    const stageState = typeof row === 'string' ? 'unstaged' : row.stageState;
    const plan = typeof planDiscardAction === 'function' && typeof row !== 'string'
      ? planDiscardAction(row)
      : { title: 'Discard changes?', message: `Discard changes to ${path}?`, confirmLabel: 'Discard', danger: true, keepStaged: false };
    const ok = await confirmer.ask(plan.message, {
      title: plan.title,
      confirmLabel: plan.confirmLabel,
      danger: plan.danger,
    });
    if (!ok || repo?.id !== owner) return;
    try {
      const req: DiscardReq = plan.keepStaged ? { paths: [path], keep_staged: true } : { paths: [path] };
      const next = await api.post<RepoStatusResp>(`/repos/${encodeURIComponent(owner)}/discard`, req);
      git.setStatus(owner, next);
      toasts.info(plan.keepStaged && stageState === 'mixed' ? 'Discarded unstaged edits' : 'Discarded', path);
      statusRetry++;
    } catch (e) { toastError('Couldn’t discard file', e); }
  }

  async function stageHunk(hunkIdx: number, hunkHeader: string, op: 'stage' | 'unstage'): Promise<void> {
    const owner = repo?.id;
    const file = diffResp?.files[0];
    if (!owner || !file?.fingerprint || hunkBusy) return;
    hunkBusy = true;
    try {
      const req: StageHunkReq = { path: file.path, hunk_index: hunkIdx, hunk_header: hunkHeader, fingerprint: file.fingerprint, op };
      const res = await api.post<StageHunkResp>(`/repos/${encodeURIComponent(owner)}/stage-hunk`, req);
      git.setStatus(owner, res.status);
      diffResp = res.diff;
      toasts.info(op === 'stage' ? 'Staged hunk' : 'Unstaged hunk', file.path);
      statusRetry++;
    } catch (e) {
      toastError(op === 'stage' ? 'Couldn’t stage hunk' : 'Couldn’t unstage hunk', e);
    } finally {
      hunkBusy = false;
    }
  }

  const liveAmbiguous = $derived(liveCandidates(rows, ambiguousFocus));
  function focusPath(path: string): void {
    const next = openFocusedFile(
      { query: fileQuery, selectedPath, suspended: suspendedFilter },
      {
        targetPath: path,
        rows,
        filesScrollTop: filesPaneEl?.scrollTop ?? 0,
        diffScrollTop: diffPaneEl?.scrollTop ?? 0,
        preCapturedAnchor: pendingAnchor,
      },
    );
    ambiguousFocus = null;
    pendingAnchor = null;
    pendingScroll = null;
    fileQuery = next.query;
    selectedPath = next.selectedPath;
    suspendedFilter = next.suspended;
    hunkCursor = 0;
  }

  function restoreFilter(): void {
    const { state: next, scroll } = restoreSuspendedFilter(
      { query: fileQuery, selectedPath, suspended: suspendedFilter },
      rows,
    );
    fileQuery = next.query;
    selectedPath = next.selectedPath;
    suspendedFilter = next.suspended;
    pendingAnchor = null;
    pendingScroll = scroll;
    hunkCursor = 0;
    if (scroll) {
      const listTop = scroll.filesScrollTop;
      void tick().then(() => { if (filesPaneEl) filesPaneEl.scrollTop = listTop; });
    }
  }

  function dismissFilter(): void {
    suspendedFilter = dismissSuspendedFilter({ query: fileQuery, selectedPath, suspended: suspendedFilter }).suspended;
    pendingAnchor = null;
    pendingScroll = null;
  }

  function onFilterInput(e: Event): void {
    const val = (e.currentTarget as HTMLInputElement).value;
    const next = updateUserFilterQuery({ query: fileQuery, selectedPath, suspended: suspendedFilter }, val);
    fileQuery = next.query;
    suspendedFilter = next.suspended;
    pendingAnchor = null;
    pendingScroll = null;
  }

  function dismissAmbiguous(): void {
    ambiguousFocus = null;
    if (pendingAnchor) {
      const anchor = pendingAnchor;
      pendingAnchor = null;
      if (anchor.selectedPath && filteredRows.some((r) => r.path === anchor.selectedPath)) {
        selectedPath = anchor.selectedPath;
        pendingScroll = { filesScrollTop: anchor.filesScrollTop, diffScrollTop: anchor.diffScrollTop, targetPath: anchor.selectedPath };
      }
    }
  }

  // Resolve a turn card's requested file against this repo + thread cwd: exact
  // matches win over suffixes, and ambiguous suffix hits ask before opening.
  $effect(() => {
    const want = threads.changesFocus;
    if (!want) return;
    const repoId = repo?.id ?? null;
    const loading = activeScope === 'commits' ? commitsLoading : live.loading;
    const loadedFor = activeScope === 'commits' ? (commitsLoading ? null : repoId) : live.loadedFor;
    const act = planFocusAction({ rows, want, repoPath: repo?.path, cwd: sessionCwd, repoId, loadedFor, loading });
    if (act.kind === 'wait') return;
    if (act.kind === 'select') focusPath(act.row.path);
    else if (act.kind === 'ask') {
      pendingAnchor = captureFilterAnchor(
        { query: fileQuery, selectedPath, suspended: suspendedFilter },
        { filesScrollTop: filesPaneEl?.scrollTop ?? 0, diffScrollTop: diffPaneEl?.scrollTop ?? 0 },
      );
      ambiguousFocus = { want: act.want, paths: act.candidates.map((c) => c.path) };
      selectedPath = null;
    } else {
      ambiguousFocus = null;
    }
    threads.changesFocus = null;
  });

  // Keep a valid selection as the list changes (wait for refresh to finish before clearing).
  $effect(() => {
    if (ambiguousFocus && !liveAmbiguous) ambiguousFocus = null;
    if (liveAmbiguous || threads.changesFocus || (live.loading && rows.length === 0)) return;
    const next = reconcileSelection(filteredRows, selectedPath);
    if (next !== selectedPath) selectedPath = next;
  });

  // Local commits (HEAD's newest `ahead` — what the upstream doesn't have yet).
  $effect(() => {
    void threadId;
    const repoId = repo?.id ?? null;
    const n = Math.min(ahead, MAX_COMMITS);
    void commitsRetry;
    void live.refsRevision;
    if (activeScope !== 'commits' || !repoId || n === 0) { commits = []; return; }
    const ctl = new AbortController();
    void api
      .get<CommitInfo[]>(`/repos/${repoId}/log?limit=${n}`, ctl.signal)
      .then((list) => {
        if (ctl.signal.aborted) return;
        commits = list.slice(0, n);
        if (commitTarget?.startsWith('commit:') && !commits.some((c) => 'commit:' + c.sha === commitTarget)) commitTarget = allRange;
      })
      .catch(() => { if (!ctl.signal.aborted) commits = []; });
    return () => ctl.abort();
  });

  $effect(() => {
    if (activeScope !== 'commits') return;
    if (!commitTarget || (commitTarget.startsWith('range:') && commitTarget !== allRange)) commitTarget = allRange;
  });

  $effect(() => {
    void threadId;
    const repoId = repo?.id ?? null;
    const target = activeScope === 'commits' ? commitTarget : null;
    void commitsRetry;
    void live.refsRevision;
    if (!repoId || !target) { commitFiles = []; return; }
    const ctl = new AbortController();
    commitsLoading = true;
    commitsError = null;
    void api
      .get<DiffResp>(`/repos/${repoId}/diff?target=${encodeURIComponent(target)}&summary=true`, ctl.signal)
      .then((r) => {
        if (ctl.signal.aborted) return;
        commitFiles = r.files.map((f) => ({
          path: f.path, oldPath: f.old_path, kind: f.status ?? 'modified', added: f.added ?? null, deleted: f.deleted ?? null,
        }));
      })
      .catch((e) => {
        if (ctl.signal.aborted || isAbortError(e)) return;
        commitFiles = [];
        commitsError = loadErrorText(e);
      })
      .finally(() => { if (!ctl.signal.aborted) commitsLoading = false; });
    return () => ctl.abort();
  });

  let loadedDiff: string | null = null;
  $effect(() => {
    void threadId;
    void diffRetry;
    void statusRetry;
    const repoId = repo?.id ?? null;
    const path = selectedPath;
    const target = diffTarget;
    const oldPath = selectedOldPath;
    const full = fullFor === `${target}\0${path}`;
    void (activeScope === 'working' ? live.fileRevision : live.refsRevision);
    const identity = JSON.stringify([repoId, target, path, oldPath]);
    if (loadedDiff !== identity) {
      loadedDiff = identity;
      hunkCursor = 0;
      lineBudget = LINE_STEP;
      diffResp = null;
    }
    if (!repoId || !path || !target) {
      diffResp = null;
      diffError = null;
      diffLoading = false;
      return;
    }
    const ctl = new AbortController();
    diffLoading = true;
    diffError = null;
    const q = `target=${encodeURIComponent(target)}&path=${encodeURIComponent(path)}${
      oldPath && oldPath !== path && target !== 'working' && target !== 'worktree' ? `&old_path=${encodeURIComponent(oldPath)}` : ''
    }${full ? '&full=true' : ''}`;
    void api
      .get<DiffResp>(`/repos/${repoId}/diff?${q}`, ctl.signal)
      .then((res) => { if (!ctl.signal.aborted) diffResp = res; })
      .catch((e) => {
        if (ctl.signal.aborted || isAbortError(e)) return;
        diffResp = null;
        diffError = loadErrorText(e);
      })
      .finally(() => { if (!ctl.signal.aborted) diffLoading = false; });
    return () => ctl.abort();
  });

  // Restore saved diff scroll position once the previously selected file renders.
  $effect(() => {
    const restore = pendingScroll;
    if (!restore) return;
    if (selectedPath !== restore.targetPath) { pendingScroll = null; return; }
    const rendered = diffResp?.files[0];
    if (!diffLoading && rendered && rendered.path === restore.targetPath && diffPaneEl) {
      const top = restore.diffScrollTop;
      pendingScroll = null;
      if (top !== null) void tick().then(() => { if (diffPaneEl) diffPaneEl.scrollTop = top; });
    }
  });

  const notes = $derived(reviewNotes.for(threadId));
  const unfinished = $derived(new ReviewDrafts(threadId));
  let userPickedMode = false;
  $effect(() => {
    if (!userPickedMode && (viewport.isPhone || viewport.isTablet) && diffMode === 'split') diffMode = 'unified';
  });

  const notesContext = (drafts: readonly ReviewNote[]): ComposerContext => ({ id: `notes:${newId()}`, kind: 'review-comment', label: `Review · ${plural(drafts.length, 'note')}`, text: reviewMessage(drafts) });
  let sendingNotes = $state(false);
  async function sendNotes(): Promise<void> {
    const id = threadId;
    const drafts = notes.filter(readyForReview);
    if (!id || !drafts.length || sendingNotes) return;
    if (!runtimeThreads.get(id)) return addNotesToDraft();
    sendingNotes = true;
    try {
      await runtimeThreads.prompt(id, { text: assembleComposerMessage('', [notesContext(drafts)]) });
      reviewNotes.submitted(id, drafts);
    } catch (e) { toastError('Couldn’t send the review', e); } finally { sendingNotes = false; }
  }
  function addNotesToDraft(): void {
    const drafts = notes.filter(readyForReview);
    if (!threadId || !drafts.length || !oncontext) return;
    const context = notesContext(drafts);
    if (!oncontext(context, threadId)) return;
    reviewNotes.submitted(threadId, drafts, context.id);
  }
</script>

{#if prScopeOpen && repo && status}
  <ThreadPrScopeModal
    {repo}
    {status}
    analysis={ownership}
    intent="inspect"
    onclose={() => (prScopeOpen = false)}
    oncommit={() => { prScopeOpen = false; commitSheetOpen = true; }}
    onstaged={() => statusRetry++}
  />
{/if}

{#if commitSheetOpen && repo}
  <ThreadCommitSheet {repo} {threadId} onclose={() => { commitSheetOpen = false; statusRetry++; }} />
{/if}

{#if agentUndoPath && repo}
  <AgentUndoModal
    {repo}
    filePath={agentUndoPath}
    {agentSources}
    onclose={() => (agentUndoPath = null)}
    onapplied={() => { statusRetry++; diffRetry++; }}
  />
{/if}

<div class="tch-wrap" data-testid="inspector-changes-tab">
  {#if !repo && (!threadRepos.checked(sessionCwd, workspaceId) || lookupError)}
    <LoadState variant="panel" what="the thread’s checkout" loading={!lookupError} error={lookupError}
      empty onretry={() => threadRepos.retry(sessionCwd, workspaceId)} />
  {:else if !repo}
    <EmptyState
      variant="panel"
      icon="branch"
      title="No Git repository detected"
      body="Register a repository in Git or start a thread inside a git working tree to inspect live diffs."
    />
  {:else}
    <div class="tch-head">
      {#if ahead > 0}
        <div class="segmented" role="group" aria-label="What to review">
          <button
            type="button"
            class:active={activeScope === 'working'}
            aria-pressed={activeScope === 'working'}
            onkeydown={onTabKey}
            title="Uncommitted changes in the working tree"
            data-testid="changes-scope-working"
            onclick={() => { ambiguousFocus = null; clearPausedFilter(); scope = 'working'; }}
          >
            Uncommitted{status && status.changes.length > 0 ? ` ${changeCount(status)}` : ''}
          </button>
          <button
            type="button"
            class:active={activeScope === 'commits'}
            aria-pressed={activeScope === 'commits'}
            onkeydown={onTabKey}
            title="Commits not on {status?.upstream ?? 'the upstream'} yet — what a push or PR would send"
            data-testid="changes-scope-commits"
            onclick={() => { ambiguousFocus = null; clearPausedFilter(); scope = 'commits'; }}
          >
            Unpushed {ahead}
          </button>
        </div>
      {:else}
        <div class="tch-repo-meta">
          <Icon name="branch" size={13} />
          <span class="mono ellipsis" dir="ltr">{status?.branch ?? repo.name}</span>
          {#if status && status.changes.length > 0}
            <Badge tone="info" label={`${changeCount(status)}`} />
          {/if}
        </div>
      {/if}
      <div class="tch-head-actions">
        <div class="segmented" role="group" aria-label="Diff layout">
          <button type="button" class:active={diffMode === 'unified'} aria-pressed={diffMode === 'unified'} onkeydown={onTabKey} onclick={() => (diffMode = 'unified')}>Unified</button>
          <button type="button" class:active={diffMode === 'split'} aria-pressed={diffMode === 'split'} onkeydown={onTabKey} onclick={() => { userPickedMode = true; diffMode = 'split'; }}>Split</button>
        </div>
        <button
          type="button"
          class="icon-btn"
          aria-label="Refresh changes"
          title="Refresh changes"
          onclick={() => { pending = null; statusRetry++; commitsRetry++; }}
        >
          <Icon name="refresh" size={12} />
        </button>
      </div>
    </div>

    {#if live.paused}
      <div class="tch-paused" use:announceShown={pauseNotice} data-testid="changes-paused">{pauseNotice}</div>
    {/if}
    {#if threadId}
      {#key threadId}
        {@const notesThreadId = threadId}
        <DiffReviewDrafts drafts={unfinished} threadId={notesThreadId} active={activeAnchor} />
        <DiffReviewBar
          {notes} threadId={notesThreadId}
          onsend={() => void sendNotes()}
          ondraft={oncontext ? addNotesToDraft : undefined}
          sending={sendingNotes}
          onclear={() => reviewNotes.clear(notesThreadId)}
          onrestore={(list) => reviewNotes.restore(notesThreadId, list)}
          onedit={(id, comment) => reviewNotes.update(notesThreadId, id, { comment, state: 'draft', chip: undefined, editing: undefined })}
          onresolve={(id, r) => reviewNotes.update(notesThreadId, id, { state: r ? 'resolved' : 'sent' })}
          ondelete={(id) => reviewNotes.remove(notesThreadId, id)}
        />
      {/key}
    {/if}

    {#if activeScope === 'commits'}
      <div class="tch-commit-pick">
        <select
          class="input"
          aria-label="Commit to review"
          data-testid="changes-commit-select"
          bind:value={commitTarget}
          onchange={clearPausedFilter}
        >
          {#if allRange}
            <option value={allRange}>All {plural(ahead, 'unpushed commit')}</option>
          {/if}
          {#each commits as c (c.sha)}
            <option value="commit:{c.sha}">{c.short_sha} · {c.subject}</option>
          {/each}
        </select>
      </div>
    {/if}

    <LoadState
      what={activeScope === 'commits' ? 'commit changes' : 'working-tree changes'}
      variant="panel"
      loading={activeScope === 'commits' ? commitsLoading : live.loading}
      error={activeScope === 'commits' ? commitsError : live.error}
      empty={rows.length === 0}
      onretry={() => (activeScope === 'commits' ? commitsRetry++ : statusRetry++)}
    >
      {#snippet emptyView()}
        <EmptyState
          variant="panel"
          icon="check"
          title={activeScope === 'commits' ? 'No file changes' : 'Working tree clean'}
          body={activeScope === 'commits'
            ? 'The selected commits change no files.'
            : `No uncommitted changes in ${repo?.name ?? 'this repo'}.`}
        />
      {/snippet}

      {#if rows.length > 0}
        {#if liveAmbiguous}
          <ChangesFocusPicker want={liveAmbiguous.want} candidates={liveAmbiguous.candidates} {visible} onpick={focusPath} ondismiss={dismissAmbiguous} />
        {/if}
        <ThreadChangesScopeBar
          {suspendedFilter}
          analysis={activeScope === 'working' ? ownership : null}
          working={activeScope === 'working'}
          {integrationOverview}
          onrestorefilter={restoreFilter}
          ondismissfilter={dismissFilter}
          onopenprscope={() => (prScopeOpen = true)}
        />
        {#if rows.length > 8 || fileQuery || suspendedFilter}
          <div class="tch-filter">
            <input
              type="search"
              class="input tch-filter-in"
              dir="ltr"
              aria-label="Filter changed files"
              placeholder="Filter {rows.length} files…"
              value={fileQuery}
              oninput={onFilterInput}
            />
          </div>
        {/if}
        <ThreadChangesFileList
          {activeScope}
          workingGroups={groupedWorking.groups}
          hasMultipleGroups={groupedWorking.hasMultipleGroups}
          commitRows={filteredCommitRows}
          {selectedPath}
          bind:listEl={filesPaneEl}
          onselect={(path) => { ambiguousFocus = null; pendingAnchor = null; selectedPath = path; }}
          onstage={(row) => void stageFile(row)}
          ondiscard={(row) => void discardFile(row)}
          onopenfile={(path) => repo && threads.openFileTab(wsKey, `${repo.path.replace(/\/+$/, '')}/${path}`, { pin: true })}
        />
        <ThreadChangesDiffPane
          {repo}
          {threadId}
          {diffTarget}
          {selectedPath}
          {selectedWorkingRow}
          {activeScope}
          {workingDiffSide}
          onworkingdiffside={(side) => (workingDiffSide = side)}
          {diffMode}
          {diffResp}
          {diffLoading}
          {diffError}
          liveAmbiguous={Boolean(liveAmbiguous)}
          filteredCount={filteredRows.length}
          {hunkBusy}
          {unfinished}
          lineStep={LINE_STEP}
          bind:pending
          bind:anchor={activeAnchor}
          bind:lineBudget
          bind:hunkCursor
          bind:paneEl={diffPaneEl}
          onretry={() => diffRetry++}
          onloadfull={() => (fullFor = `${diffTarget}\0${selectedPath}`)}
          onstepfile={stepFile}
          onstagehunk={(idx, header, op) => void stageHunk(idx, header, op)}
          onseparateundo={selectedWorkingRow && selectedWorkingRow.owners.length > 0 ? () => (agentUndoPath = selectedWorkingRow.path) : undefined}
          {oncontext}
        />
      {/if}
    </LoadState>
  {/if}
</div>

<style>
  .tch-wrap { display: flex; flex-direction: column; flex: 1; min-inline-size: 0; min-block-size: 0; }
  .tch-head { display: flex; flex-wrap: wrap; align-items: center; justify-content: space-between; gap: 8px; padding: 6px 8px; border-block-end: 1px solid var(--border); background: var(--surface); flex-shrink: 0; }
  .tch-repo-meta { display: flex; align-items: center; gap: 6px; min-inline-size: 0; font-size: var(--fs-xs); font-weight: 500; }
  .tch-head-actions { display: flex; align-items: center; gap: 4px; flex-shrink: 0; }
  .tch-commit-pick { padding: 6px 8px; border-block-end: 1px solid var(--border); flex-shrink: 0; }
  .tch-commit-pick select { inline-size: 100%; font-size: var(--fs-s); }
  .tch-paused { padding: var(--sp-1) var(--sp-2); color: var(--text-dim); font-size: var(--fs-s); }
  .tch-filter { padding: 4px 6px; border-block-end: 1px solid var(--border); flex-shrink: 0; }
  .tch-filter-in { inline-size: 100%; font-size: var(--fs-xs); }
</style>
