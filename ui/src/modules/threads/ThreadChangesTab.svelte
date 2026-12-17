<script lang="ts">
  import { changeCount } from '../../lib/gitNextStep';
  // Review an uncommitted change, one outgoing commit or the full outgoing range.
  import { focusRow, focusSettled } from './changesFocus';
  import { tick } from 'svelte';
  import { indexNotesByLine, kindLabel, kindTone, notesForLine, windowHunks } from './changesHelpers';
  import { api, isAbortError } from '../../lib/api/client';
  import { copyWithToast } from '../../lib/clipboard';
  import { confirmer } from '../../lib/confirm.svelte';
  import { ensureHljs, highlightLine, langFromPath } from '../../lib/hl';
  import { toasts } from '../../lib/toast.svelte';
  import Badge from '../../lib/components/Badge.svelte';
  import EmptyState from '../../lib/components/EmptyState.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import { loadErrorText } from '../../lib/loadError';
  import { plural } from '../../lib/plural';
  import { onTabKey } from '../../lib/tabKeys';
  import { git } from '../../lib/stores/git.svelte';
  import { codeWrap } from '../../lib/stores/codeWrap.svelte';
  import type { CommitInfo, DiffLine, DiffResp, RepoStatusResp } from '../../lib/api/types';
  import { assembleComposerMessage, diffContext, type ComposerContext } from './runtime/composerContext';
  import { runtimeThreads } from './runtime/runtimeThreads.svelte';
  import { toastError } from '../../lib/toastError';
  import Modal from '../../lib/components/Modal.svelte';
  import { newId } from '../../lib/id';
  import { viewport } from '../../lib/stores/viewport.svelte';
  import DiffNoteCard from './DiffNoteCard.svelte';
  import DiffNoteEditor from './DiffNoteEditor.svelte';
  import DiffReviewBar from './DiffReviewBar.svelte';
  import { isOutdated, noteAnchor, noteWhere, reviewMessage, type ReviewNote } from './runtime/reviewNotes';
  import { reviewNotes } from './runtime/reviewNotes.svelte';
  import { threadRepos } from './threadRepos.svelte';
  import { threads } from './threadsStore.svelte';

  interface Props {
    workspaceId: string | null;
    sessionCwd: string | null;
    wsKey: string;
    threadId?: string | null;
    oncontext?: (context: ComposerContext, threadId: string) => void;
  }
  let { workspaceId, sessionCwd, wsKey, threadId = null, oncontext }: Props = $props();

  interface ChangeRow {
    path: string;
    oldPath: string | null;
    kind: string;
    added: number | null;
    deleted: number | null;
  }

  const MAX_COMMITS = 50;
  /** Diff lines rendered (and highlighted) per step of a long file. */
  const LINE_STEP = 1000;

  let status = $state.raw<RepoStatusResp | null>(null);
  let summaryByPath = $state.raw<Record<string, { added: number; deleted: number }>>({});
  let statusLoading = $state(false);
  let statusFor = $state<string | null>(null);
  let statusError = $state<string | null>(null);
  let statusRetry = $state(0);

  let scope = $state<'working' | 'commits'>('working');
  let commits = $state.raw<CommitInfo[]>([]);
  let commitTarget = $state<string | null>(null);
  let commitFiles = $state.raw<ChangeRow[]>([]);
  let commitsLoading = $state(false);
  let commitsError = $state<string | null>(null);
  let commitsRetry = $state(0);

  let selectedPath = $state<string | null>(null);
  let fileQuery = $state('');
  let diffResp = $state.raw<DiffResp | null>(null);
  let diffLoading = $state(false);
  let diffError = $state<string | null>(null);
  let diffRetry = $state(0);
  let diffMode = $state<'unified' | 'split'>('unified');
  let diffPaneEl = $state<HTMLDivElement | null>(null);
  let hunkCursor = $state(0);
  /** `target\0path` whose per-file cap (`too_large`) the person lifted with "Load full". */
  let fullFor = $state<string | null>(null);
  let lineBudget = $state(LINE_STEP);
  let hlReady = $state(false);
  $effect(() => { void ensureHljs().then(() => (hlReady = true)); });

  // Ensure workspace repos are loaded.
  $effect(() => {
    if (workspaceId) void git.loadRepos(workspaceId);
  });

  const repo = $derived(threadRepos.repoFor(sessionCwd, workspaceId));
  const ahead = $derived(status?.upstream ? (status.ahead ?? 0) : 0);
  const allRange = $derived(status?.upstream ? `range:${status.upstream}...HEAD` : null);
  const activeScope = $derived(scope === 'commits' && ahead > 0 ? 'commits' : 'working');
  const diffTarget = $derived(activeScope === 'commits' ? commitTarget : 'working');

  const workingRows = $derived<ChangeRow[]>(
    (status?.changes ?? []).map((c) => ({
      path: c.path,
      oldPath: c.orig_path,
      kind: c.kind,
      added: summaryByPath[c.path]?.added ?? null,
      deleted: summaryByPath[c.path]?.deleted ?? null,
    })),
  );
  const rows = $derived(activeScope === 'commits' ? commitFiles : workingRows);
  const filteredRows = $derived.by(() => {
    const q = fileQuery.trim().toLowerCase();
    return q ? rows.filter((r) => r.path.toLowerCase().includes(q)) : rows;
  });
  const selectedOldPath = $derived(rows.find((r) => r.path === selectedPath)?.oldPath ?? null);
  const selectedIdx = $derived(filteredRows.findIndex((r) => r.path === selectedPath));
  function stepFile(delta: -1 | 1): void {
    if (filteredRows.length < 2) return;
    const base = selectedIdx >= 0 ? selectedIdx : 0;
    const next = (base + delta + filteredRows.length) % filteredRows.length;
    selectedPath = filteredRows[next].path;
    hunkCursor = 0;
  }
  function stepHunk(delta: -1 | 1): void {
    const total = activeFileDiff?.hunks.length ?? 0;
    if (total === 0) return;
    hunkCursor = (hunkCursor + delta + total) % total;
    const idx = hunkCursor;
    if (idx >= shownDiff.shown.length) lineBudget = activeFileDiff!.hunks.slice(0, idx + 1).reduce((n, h) => n + h.lines.length, 0);
    void tick().then(() => {
      const h = diffPaneEl?.querySelector<HTMLElement>(`[data-hunk-idx="${idx}"]`);
      if (h && diffPaneEl) diffPaneEl.scrollTop += h.getBoundingClientRect().top - diffPaneEl.getBoundingClientRect().top;
    });
  }
  async function stageFile(path: string): Promise<void> {
    if (!repo) return;
    try {
      await git.stage(repo.id, [path], true);
      toasts.info('Staged', path);
      statusRetry++;
    } catch (e) { toastError('Couldn’t stage file', e); }
  }
  async function discardFile(path: string): Promise<void> {
    const owner = repo?.id;
    if (!owner) return;
    const ok = await confirmer.ask(`Uncommitted edits in ${path} will be lost.`, {
      title: 'Discard changes?',
      confirmLabel: 'Discard changes',
      danger: true,
    });
    if (!ok || repo?.id !== owner) return;
    try {
      const next = await api.post<RepoStatusResp>(`/repos/${encodeURIComponent(owner)}/discard`, { paths: [path] });
      git.setStatus(owner, next);
      toasts.info('Discarded', path);
      statusRetry++;
    } catch (e) { toastError('Couldn’t discard file', e); }
  }

  // A turn's changes card asked for a file (threads.changesFocus): show it;
  // once THIS repo's list has loaded without it, drop the ask (stale rows
  // from another repo never consume it).
  $effect(() => {
    const want = threads.changesFocus;
    if (!want) return;
    const hit = focusRow(rows, want);
    if (hit) {
      if (!filteredRows.some((r) => r.path === hit.path)) fileQuery = '';
      selectedPath = hit.path;
    }
    const loadedFor = activeScope === 'commits' ? null : statusFor;
    if (focusSettled({ hit: !!hit, loading: statusLoading, loadedFor, repoId: repo?.id ?? null })) threads.changesFocus = null;
  });
  // Keep a valid selection as the list changes (wait for refresh to finish before clearing).
  $effect(() => {
    if (statusLoading && rows.length === 0) return;
    if (filteredRows.length === 0) selectedPath = null;
    else if (!selectedPath || !filteredRows.some((r) => r.path === selectedPath)) selectedPath = filteredRows[0].path;
  });

  // Load working-tree status + numstat summary for the active repo.
  let lastStatusRepoId: string | null = null;
  $effect(() => {
    void threadId;
    const repoId = repo?.id ?? null;
    void statusRetry;
    if (!repoId) {
      lastStatusRepoId = null;
      status = null;
      summaryByPath = {};
      return;
    }
    const ctl = new AbortController();
    // Preserve previous rows while refreshing the same repo so selection and note drafts survive.
    if (repoId !== lastStatusRepoId) {
      lastStatusRepoId = repoId;
      status = null;
      summaryByPath = {};
    }
    statusLoading = true;
    statusError = null;
    void Promise.all([
      api.get<RepoStatusResp>(`/repos/${encodeURIComponent(repoId)}/status`, ctl.signal),
      api.get<DiffResp>(`/repos/${encodeURIComponent(repoId)}/diff?target=working&summary=true`, ctl.signal).catch(() => ({ files: [] })),
    ])
      .then(([st, sum]) => {
        if (ctl.signal.aborted) return;
        status = st;
        statusFor = repoId;
        const map: Record<string, { added: number; deleted: number }> = {};
        for (const f of sum.files) map[f.path] = { added: f.added ?? 0, deleted: f.deleted ?? 0 };
        summaryByPath = map;
      })
      .catch((e) => {
        if (ctl.signal.aborted || isAbortError(e)) return;
        statusError = loadErrorText(e);
      })
      .finally(() => {
        if (!ctl.signal.aborted) statusLoading = false;
      });
    return () => ctl.abort();
  });

  // Local commits (HEAD's newest `ahead` — what the upstream doesn't have yet).
  $effect(() => {
    void threadId;
    const repoId = repo?.id ?? null;
    const n = Math.min(ahead, MAX_COMMITS);
    void commitsRetry;
    if (activeScope !== 'commits' || !repoId || n === 0) {
      commits = [];
      return;
    }
    const ctl = new AbortController();
    void api
      .get<CommitInfo[]>(`/repos/${repoId}/log?limit=${n}`, ctl.signal)
      .then((list) => {
        if (!ctl.signal.aborted) commits = list.slice(0, n);
      })
      .catch(() => {
        if (!ctl.signal.aborted) commits = [];
      });
    return () => ctl.abort();
  });

  // Default (and re-aim after a push/rebase) to "all local commits".
  $effect(() => {
    if (activeScope !== 'commits') return;
    if (!commitTarget || (commitTarget.startsWith('range:') && commitTarget !== allRange)) commitTarget = allRange;
  });

  // Files touched by the chosen commit / range.
  $effect(() => {
    void threadId;
    const repoId = repo?.id ?? null;
    const target = activeScope === 'commits' ? commitTarget : null;
    void commitsRetry;
    if (!repoId || !target) {
      commitFiles = [];
      return;
    }
    const ctl = new AbortController();
    commitsLoading = true;
    commitsError = null;
    void api
      .get<DiffResp>(`/repos/${repoId}/diff?target=${encodeURIComponent(target)}&summary=true`, ctl.signal)
      .then((r) => {
        if (ctl.signal.aborted) return;
        commitFiles = r.files.map((f) => ({
          path: f.path,
          oldPath: f.old_path,
          kind: f.status ?? 'modified',
          added: f.added ?? null,
          deleted: f.deleted ?? null,
        }));
      })
      .catch((e) => {
        if (ctl.signal.aborted || isAbortError(e)) return;
        commitFiles = [];
        commitsError = loadErrorText(e);
      })
      .finally(() => {
        if (!ctl.signal.aborted) commitsLoading = false;
      });
    return () => ctl.abort();
  });

  // Load per-file hunks when the selection, target, or manual retry changes.
  $effect(() => {
    void threadId;
    void diffRetry;
    void statusRetry;
    const repoId = repo?.id ?? null;
    const path = selectedPath;
    const target = diffTarget;
    const oldPath = selectedOldPath;
    const full = fullFor === `${target}\0${path}`;
    hunkCursor = 0;
    lineBudget = LINE_STEP;
    if (!repoId || !path || !target) {
      diffResp = null;
      diffError = null;
      diffLoading = false;
      return;
    }
    const ctl = new AbortController();
    diffResp = null;
    diffLoading = true;
    diffError = null;
    const q = `target=${encodeURIComponent(target)}&path=${encodeURIComponent(path)}${
      oldPath && oldPath !== path && target !== 'working' ? `&old_path=${encodeURIComponent(oldPath)}` : ''
    }${full ? '&full=true' : ''}`;
    void api
      .get<DiffResp>(`/repos/${repoId}/diff?${q}`, ctl.signal)
      .then((res) => {
        if (!ctl.signal.aborted) diffResp = res;
      })
      .catch((e) => {
        if (ctl.signal.aborted || isAbortError(e)) return;
        diffResp = null;
        diffError = loadErrorText(e);
      })
      .finally(() => {
        if (!ctl.signal.aborted) diffLoading = false;
      });
    return () => ctl.abort();
  });

  const activeFileDiff = $derived(diffResp?.files[0] ?? null);
  const activeLang = $derived(hlReady && activeFileDiff ? langFromPath(activeFileDiff.path) : null);
  const shownDiff = $derived(activeFileDiff ? windowHunks(activeFileDiff.hunks, lineBudget, diffMode === 'split') : { shown: [], hidden: 0 });

  const notes = $derived(reviewNotes.for(threadId));
  const fileNotes = $derived(repo && activeFileDiff ? notes.filter((n) => n.repoId === repo.id && n.target === (diffTarget ?? 'working') && n.path === activeFileDiff.path) : []);
  const noteIdx = $derived(indexNotesByLine(fileNotes));
  let pending = $state<{ hunk: number; from: number; to: number } | null>(null);
  let noteDrafts = new Map<string, string>();
  let userPickedMode = false;
  $effect(() => {
    if (!userPickedMode && (viewport.isPhone || viewport.isTablet) && diffMode === 'split') diffMode = 'unified';
  });
  /** A phone (upright or on its side): the note box is a sheet, not inline. */
  const sheet = $derived(viewport.isPhone || viewport.isShort);
  let lastDiffScope = '';
  $effect(() => {
    const scope = `${threadId ?? ''}:${repo?.id ?? ''}:${diffTarget ?? ''}:${selectedPath ?? ''}`;
    if (scope !== lastDiffScope) {
      lastDiffScope = scope;
      pending = null;
    }
  });
  const pendingKey = $derived(
    pending && activeFileDiff
      ? `${threadId ?? ''}:${repo?.id ?? ''}:${diffTarget ?? 'working'}:${activeFileDiff.path}:${pending.hunk}:${Math.min(pending.from, pending.to)}:${Math.max(pending.from, pending.to)}`
      : '',
  );
  const pendingLines = $derived(pending && activeFileDiff && activeFileDiff.hunks[pending.hunk] ? activeFileDiff.hunks[pending.hunk].lines.slice(Math.min(pending.from, pending.to), Math.max(pending.from, pending.to) + 1) : []);
  const pendingWhere = $derived(activeFileDiff && pendingLines.length ? `${activeFileDiff.path} · ${noteWhere(noteAnchor(pendingLines))}` : '');
  const picked = (h: number, l: number): boolean => !!pending && pending.hunk === h && l >= Math.min(pending.from, pending.to) && l <= Math.max(pending.from, pending.to);
  const editorAt = (h: number, l: number): boolean => !!pending && !sheet && pending.hunk === h && l === Math.max(pending.from, pending.to);

  function lineClick(e: MouseEvent, hunk: number, line: number): void {
    pending = e.shiftKey && pending && pending.hunk === hunk ? { ...pending, to: line } : { hunk, from: line, to: line };
  }
  function saveNote(comment: string): void {
    if (!repo || !activeFileDiff || !threadId || !pendingLines.length) return;
    if (pendingKey) noteDrafts.delete(pendingKey);
    reviewNotes.add(threadId, { repoId: repo.id, target: diffTarget ?? 'working', path: activeFileDiff.path, comment, ...noteAnchor(pendingLines) });
    pending = null;
  }
  function cancelNote(): void {
    if (pendingKey) noteDrafts.delete(pendingKey);
    pending = null;
  }
  function splitRowNotes(pair: { left: DiffLine | null; right: DiffLine | null }): ReviewNote[] {
    if (!pair.left && !pair.right) return [];
    if (!pair.left) return notesForLine(noteIdx, pair.right!);
    // Shared context rows point left and right to the same DiffLine — deduplicate.
    if (!pair.right || pair.left === pair.right) return notesForLine(noteIdx, pair.left);
    const leftNotes = notesForLine(noteIdx, pair.left);
    const rightNotes = notesForLine(noteIdx, pair.right);
    if (leftNotes.length === 0) return rightNotes;
    if (rightNotes.length === 0) return leftNotes;
    const seen = new Set(leftNotes.map((n) => n.id));
    return [...leftNotes, ...rightNotes.filter((n) => !seen.has(n.id))];
  }

  function plainLines(): void {
    if (pending) {
      const start = Math.min(pending.from, pending.to);
      const end = Math.max(pending.from, pending.to);
      if (start === end) {
        addDiff({ hunk: pending.hunk, line: start });
      } else {
        addDiffRange(pending.hunk, start, end);
      }
    }
    pending = null;
  }

  function addDiffRange(hunkIdx: number, start: number, end: number): void {
    if (!repo || !activeFileDiff || !threadId || diffLoading || !oncontext) return;
    const hunk = activeFileDiff.hunks[hunkIdx];
    if (!hunk) return;
    const slice = hunk.lines.slice(start, end + 1);
    if (slice.length === 0) return;
    const target = diffTarget ?? 'working';
    const anchor = noteAnchor(slice);
    const rangeTag = anchor.newLines || (anchor.oldLines ? `old ${anchor.oldLines}` : `${start + 1}–${end + 1}`);
    const body = [
      hunk.header,
      ...slice.map((l) => {
        const nums = [
          l.old_line != null ? `old ${l.old_line}` : '',
          l.new_line != null ? `new ${l.new_line}` : '',
        ]
          .filter(Boolean)
          .join(', ');
        return `[${nums}] ${l.origin === 'add' ? '+' : l.origin === 'del' ? '-' : ' '}${l.content.replace(/\n$/, '')}`;
      }),
    ].join('\n');
    oncontext(
      {
        id: `diff:${repo.id}:${target}:${activeFileDiff.path}:${hunk.header}:range:${start}-${end}`,
        kind: 'diff',
        label: `${activeFileDiff.path}:${rangeTag}`,
        path: activeFileDiff.path,
        text: `Repository: ${repo.id}\nDiff: ${target === 'working' ? 'Working tree (uncommitted)' : target}\nFile: ${activeFileDiff.path}${activeFileDiff.old_path ? `\nPrevious path: ${activeFileDiff.old_path}` : ''}\n\n${body}`,
      },
      threadId,
    );
  }
  const notesContext = (drafts: readonly ReviewNote[]): ComposerContext => ({ id: `notes:${newId()}`, kind: 'review-comment', label: `Review · ${plural(drafts.length, 'note')}`, text: reviewMessage(drafts) });
  let sendingNotes = $state(false);
  /** "Send to agent": one message to the thread now (queued while it works); the
   *  notes read Sent once the daemon took it. A terminal thread gets them in its draft. */
  async function sendNotes(): Promise<void> {
    const id = threadId;
    const drafts = notes.filter((n) => n.state === 'draft');
    if (!id || !drafts.length || sendingNotes) return;
    if (!runtimeThreads.get(id)) return addNotesToDraft();
    sendingNotes = true;
    try {
      await runtimeThreads.prompt(id, { text: assembleComposerMessage('', [notesContext(drafts)]) });
      for (const n of drafts) reviewNotes.update(id, n.id, { state: 'sent' });
    } catch (e) {
      toastError('Couldn’t send the review', e);
    } finally {
      sendingNotes = false;
    }
  }
  /** "Add to message": the notes as one context item in the thread's draft, to add a sentence first. */
  function addNotesToDraft(): void {
    const drafts = notes.filter((n) => n.state === 'draft');
    if (!threadId || !drafts.length || !oncontext) return;
    const chip = `notes:${newId()}`;
    oncontext({ ...notesContext(drafts), id: chip }, threadId);
    // Sent while its chip rides the draft; removing the chip takes them back (reviewNotes.unsend).
    for (const n of drafts) reviewNotes.update(threadId, n.id, { state: 'sent', chip });
  }
  // The agent changed the noted lines since: the note says Outdated (kept, never lost).
  $effect(() => {
    const f = activeFileDiff;
    if (!f || !threadId || diffLoading) return;
    for (const n of fileNotes) if (!n.outdated && n.state !== 'resolved' && isOutdated(n, f)) reviewNotes.update(threadId, n.id, { outdated: true });
  });

  function addDiff(selection?: { hunk: number; line?: number }): void {
    if (repo && activeFileDiff && threadId && !diffLoading) {
      oncontext?.(diffContext(repo.id, activeFileDiff, selection, diffTarget ?? 'working'), threadId);
    }
  }
</script>

{#snippet noteCard(n: ReviewNote)}
  <DiffNoteCard
    note={n}
    onedit={(comment) => threadId && reviewNotes.update(threadId, n.id, { comment, state: 'draft', chip: undefined })}
    onresolve={(r) => threadId && reviewNotes.update(threadId, n.id, { state: r ? 'resolved' : 'sent' })}
    ondelete={() => threadId && reviewNotes.remove(threadId, n.id)}
  />
{/snippet}

{#if pending && sheet && pendingWhere}
  <!-- A phone: the note box is a sheet, above the on-screen keyboard. -->
  <Modal title="Note for the agent" onclose={() => (pending = null)}>
    <DiffNoteEditor where={pendingWhere} onsave={saveNote} oncancel={() => (pending = null)} onplain={oncontext ? plainLines : undefined} />
  </Modal>
{/if}

<div class="tch-wrap" data-testid="inspector-changes-tab">
  {#if !repo}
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
            onclick={() => (scope = 'working')}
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
            onclick={() => (scope = 'commits')}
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
          <button
            type="button"
            class:active={diffMode === 'unified'}
            aria-pressed={diffMode === 'unified'}
            onkeydown={onTabKey}
            onclick={() => (diffMode = 'unified')}
          >
            Unified
          </button>
          <button
            type="button"
            class:active={diffMode === 'split'}
            aria-pressed={diffMode === 'split'}
            onkeydown={onTabKey}
            onclick={() => { userPickedMode = true; diffMode = 'split'; }}
          >
            Split
          </button>
        </div>
        <button
          type="button"
          class="icon-btn"
          aria-label="Refresh changes"
          title="Refresh changes"
          onclick={() => {
            statusRetry++;
            commitsRetry++;
          }}
        >
          <Icon name="refresh" size={12} />
        </button>
      </div>
    </div>

    {#if threadId}
      {#key threadId}
        {@const notesThreadId = threadId}
        <DiffReviewBar
          {notes}
          onsend={() => void sendNotes()}
          ondraft={oncontext ? addNotesToDraft : undefined}
          sending={sendingNotes}
          onclear={() => reviewNotes.clear(notesThreadId)}
          onrestore={(list) => reviewNotes.restore(notesThreadId, list)}
          onedit={(id, comment) => reviewNotes.update(notesThreadId, id, { comment, state: 'draft', chip: undefined })}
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
      loading={activeScope === 'commits' ? commitsLoading : statusLoading}
      error={activeScope === 'commits' ? commitsError : statusError}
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
        {#if rows.length > 8 || fileQuery}
          <div class="tch-filter">
            <input type="search" class="input tch-filter-in" dir="ltr" aria-label="Filter changed files" placeholder="Filter {rows.length} files…" bind:value={fileQuery} />
          </div>
        {/if}
        <div class="tch-files">
          {#each filteredRows as ch (ch.path)}
            <div class="tch-file-row" class:selected={selectedPath === ch.path}>
              <button
                type="button"
                class="tch-file-btn"
                dir="ltr"
                title={ch.oldPath && ch.oldPath !== ch.path ? `${ch.oldPath} → ${ch.path}` : ch.path}
                onclick={() => (selectedPath = ch.path)}
              >
                <span title={kindLabel(ch.kind)}><Badge tone={kindTone(ch.kind)} variant="outline" label={ch.kind.slice(0, 1).toUpperCase()} /></span>
                <span class="mono ellipsis">{ch.path}</span>
                {#if ch.added || ch.deleted}
                  <span class="tch-counts mono">
                    {#if ch.added}<span class="tch-add">+{ch.added}</span>{/if}
                    {#if ch.deleted}<span class="tch-del">-{ch.deleted}</span>{/if}
                  </span>
                {/if}
              </button>
              <button type="button" class="icon-btn reveal-on-hover" aria-label="Copy path {ch.path}" title="Copy path" onclick={() => void copyWithToast(ch.path, 'file path')}><Icon name="copy" size={12} /></button>
              {#if activeScope === 'working'}
                <button type="button" class="icon-btn reveal-on-hover" aria-label="Stage {ch.path}" title="Stage file" onclick={() => void stageFile(ch.path)}><Icon name="plus" size={12} /></button>
                <button type="button" class="icon-btn reveal-on-hover" aria-label="Discard changes to {ch.path}" title="Discard changes…" onclick={() => void discardFile(ch.path)}><Icon name="undo" size={12} /></button>
              {/if}
              <button
                type="button"
                class="icon-btn"
                aria-label="Open {ch.path} in Files"
                title="Open in Files tab"
                onclick={() => repo && threads.openFileTab(wsKey, `${repo.path.replace(/\/+$/, '')}/${ch.path}`, { pin: true })}
              >
                <Icon name="file" size={12} />
              </button>
            </div>
          {/each}
        </div>

        <div class="tch-diff-pane" bind:this={diffPaneEl}>
          <LoadState
            what="file diff"
            variant="compact"
            loading={diffLoading}
            error={diffError}
            empty={!activeFileDiff || activeFileDiff.hunks.length === 0}
            onretry={() => diffRetry++}
          >
            {#snippet emptyView()}
              {#if activeFileDiff?.too_large}
                <p class="tch-diff-empty">Too large to show.
                  <button type="button" class="btn small" data-testid="diff-load-full" onclick={() => (fullFor = `${diffTarget}\0${selectedPath}`)}>Load full</button>
                </p>
              {:else}
                <p class="tch-diff-empty">
                  {filteredRows.length === 0 ? 'No matching files.' : activeFileDiff?.is_binary ? 'Binary file changed.' : 'No text changes in this file.'}
                </p>
              {/if}
            {/snippet}

            {#if activeFileDiff}
              <div class="tch-diff-bar">
                <button type="button" class="icon-btn" aria-label="Wrap lines" title="Wrap lines" aria-pressed={codeWrap.enabled} onclick={() => codeWrap.toggle()}><Icon name="wrap" size={14} /></button>
                {#if filteredRows.length > 1}
                  <button type="button" class="icon-btn" aria-label="Previous file" title="Previous file" onclick={() => stepFile(-1)}><Icon name="chevronLeft" size={12} /></button>
                  <button type="button" class="icon-btn" aria-label="Next file" title="Next file" onclick={() => stepFile(1)}><Icon name="chevronRight" size={12} /></button>
                {/if}
                {#if activeFileDiff.hunks.length > 1}
                  <button type="button" class="icon-btn" aria-label="Previous hunk" title="Previous hunk" onclick={() => stepHunk(-1)}><Icon name="chevronUp" size={12} /></button>
                  <button type="button" class="icon-btn" aria-label="Next hunk" title="Next hunk" onclick={() => stepHunk(1)}><Icon name="chevronDown" size={12} /></button>
                {/if}
                {#if oncontext && threadId}
                  <button type="button" class="btn small" data-testid="diff-file-context" onclick={() => addDiff()}>Add file diff to chat</button>
                {/if}
              </div>
              <div class="tch-hunks mono hljs" class:wrap={codeWrap.enabled} dir="ltr">
                {#each shownDiff.shown as { hunk, hIdx, lines, split } (hIdx)}
                  <div class="tch-hunk-head" data-hunk-idx={hIdx}><span>{hunk.header}</span>
                    {#if oncontext && threadId}<button type="button" class="btn small ghost" data-testid="diff-hunk-context-{hIdx}" onclick={() => addDiff({ hunk: hIdx })}>Add hunk to chat</button>{/if}
                  </div>
                  {#if !split}
                    {#each lines as ln, lIdx (lIdx)}
                      <div class="tch-line {ln.origin}" class:picked={picked(hIdx, lIdx)}>
                        <span class="tch-ln">{ln.old_line ?? ''}</span>
                        {#if oncontext && threadId}
                          <button type="button" class="tch-ln tch-line-add" aria-label="Note on {activeFileDiff.path} {ln.origin === 'del' ? 'old' : 'new'} line {ln.new_line ?? ln.old_line}" title="Add a note (⇧-click another line for a range)" data-testid="diff-line-note" onclick={(e) => lineClick(e, hIdx, lIdx)}>{ln.new_line ?? ln.old_line ?? '+'}</button>
                        {:else}<span class="tch-ln">{ln.new_line ?? ''}</span>{/if}
                        <span class="tch-sig">{ln.origin === 'add' ? '+' : ln.origin === 'del' ? '-' : ' '}</span>
                        <span class="tch-code">{@html highlightLine(ln.content || ' ', activeLang)}</span>
                      </div>
                      {#each notesForLine(noteIdx, ln) as n (n.id)}{@render noteCard(n)}{/each}
                      {#if editorAt(hIdx, lIdx)}<DiffNoteEditor where={pendingWhere} initial={pendingKey ? (noteDrafts.get(pendingKey) ?? '') : ''} onchange={(v) => { if (pendingKey) noteDrafts.set(pendingKey, v); }} onsave={saveNote} oncancel={cancelNote} onplain={oncontext ? plainLines : undefined} />{/if}
                    {/each}
                  {:else}
                    {#each split as pair, pIdx (pIdx)}
                      {@const endIdx = pair.right ? pair.rightIdx : pair.leftIdx}
                      <div class="tch-split-row" class:picked={(pair.leftIdx >= 0 && picked(hIdx, pair.leftIdx)) || (pair.rightIdx >= 0 && picked(hIdx, pair.rightIdx))}>
                        <div class="tch-half {pair.left?.origin ?? 'empty'}">
                          {#if oncontext && threadId && pair.left}
                            <button type="button" class="tch-ln tch-line-add" aria-label="Note on {activeFileDiff.path} old line {pair.left.old_line}" title="Add a note (⇧-click another line for a range)" onclick={(e) => lineClick(e, hIdx, pair.leftIdx)}>{pair.left.old_line ?? '+'}</button>
                          {:else}<span class="tch-ln">{pair.left?.old_line ?? ''}</span>{/if}
                          <span class="tch-code">{@html pair.left ? highlightLine(pair.left.content || ' ', activeLang) : ''}</span>
                        </div>
                        <div class="tch-half {pair.right?.origin ?? 'empty'}">
                          {#if oncontext && threadId && pair.right}
                            <button type="button" class="tch-ln tch-line-add" aria-label="Note on {activeFileDiff.path} new line {pair.right.new_line}" title="Add a note (⇧-click another line for a range)" onclick={(e) => lineClick(e, hIdx, pair.rightIdx)}>{pair.right.new_line ?? '+'}</button>
                          {:else}<span class="tch-ln">{pair.right?.new_line ?? ''}</span>{/if}
                          <span class="tch-code">{@html pair.right ? highlightLine(pair.right.content || ' ', activeLang) : ''}</span>
                        </div>
                      </div>
                      {#each splitRowNotes(pair) as n (n.id)}{@render noteCard(n)}{/each}
                      {#if editorAt(hIdx, endIdx) || (pair.left && pair.right && editorAt(hIdx, pair.leftIdx))}<DiffNoteEditor where={pendingWhere} initial={pendingKey ? (noteDrafts.get(pendingKey) ?? '') : ''} onchange={(v) => { if (pendingKey) noteDrafts.set(pendingKey, v); }} onsave={saveNote} oncancel={cancelNote} onplain={oncontext ? plainLines : undefined} />{/if}
                    {/each}
                  {/if}
                {/each}
              </div>
              {#if shownDiff.hidden > 0}
                <p class="tch-diff-empty">
                  <button type="button" class="btn small" data-testid="diff-show-more" onclick={() => (lineBudget += LINE_STEP)}>Show {Math.min(LINE_STEP, shownDiff.hidden)} more of {plural(shownDiff.hidden, 'hidden line')}</button>
                </p>
              {/if}
            {/if}
          </LoadState>
        </div>
      {/if}
    </LoadState>
  {/if}
</div>

<style>
  .tch-line-add { border: 0; border-radius: 0; background: transparent; font: inherit; cursor: pointer; }
  .tch-line-add:hover { color: var(--accent-text); background: var(--hover); }
  .tch-line.picked, .tch-split-row.picked { background: var(--accent-soft); }
  .tch-hunk-head { display: flex; align-items: center; justify-content: space-between; gap: 8px; }
  @media (max-width: 640px) {
    .tch-line-add { min-block-size: 36px; }
    .tch-line, .tch-half { align-items: center; }
  }
  .tch-wrap { display: flex; flex-direction: column; flex: 1; min-width: 0; min-height: 0; }
  .tch-head { display: flex; flex-wrap: wrap; align-items: center; justify-content: space-between; gap: 8px; padding: 6px 8px; border-block-end: 1px solid var(--border); background: var(--surface); flex-shrink: 0; }
  .tch-repo-meta { display: flex; align-items: center; gap: 6px; min-width: 0; font-size: var(--fs-xs); font-weight: 500; }
  .tch-head-actions { display: flex; align-items: center; gap: 4px; flex-shrink: 0; }
  .tch-commit-pick { padding: 6px 8px; border-block-end: 1px solid var(--border); flex-shrink: 0; }
  .tch-commit-pick select { inline-size: 100%; font-size: var(--fs-s); }
  .tch-filter { padding: 4px 6px; border-block-end: 1px solid var(--border); flex-shrink: 0; }
  .tch-filter-in { inline-size: 100%; font-size: var(--fs-xs); }
  .tch-diff-bar { display: flex; flex-wrap: wrap; align-items: center; gap: 4px; padding: 4px 8px; border-block-end: 1px solid var(--border); background: var(--surface); }
  .tch-files { max-block-size: min(34%, 192px); overflow-y: auto; padding: 4px 6px; border-block-end: 1px solid var(--border); display: flex; flex-direction: column; gap: 2px; flex-shrink: 0; }
  .tch-file-row { display: flex; align-items: center; gap: 4px; border-radius: var(--radius-s); }
  .tch-file-row:hover { background: var(--hover); }
  .tch-file-row.selected { background: var(--accent-soft); }
  .tch-file-btn { flex: 1; min-width: 0; display: flex; align-items: center; gap: 6px; padding: 4px 6px; border: 0; background: transparent; color: var(--text); font: inherit; font-size: var(--fs-xs); text-align: start; cursor: pointer; }
  .tch-counts { margin-inline-start: auto; display: inline-flex; gap: 4px; font-size: var(--fs-xs); flex-shrink: 0; }
  .tch-add { color: var(--success); }
  .tch-del { color: var(--danger); }
  .tch-diff-pane { flex: 1; min-width: 0; min-height: 0; overflow: auto; background: var(--bg); }
  .tch-diff-empty { margin: 0; padding: 16px; font-size: var(--fs-xs); color: var(--text-dim); }
  .tch-hunks { font-size: var(--fs-xs); line-height: 1.5; }
  .tch-hunk-head { padding: 4px 8px; background: var(--surface-2); color: var(--text-dim); border-block: 1px solid var(--border); }
  .tch-line { display: flex; white-space: pre; min-width: max-content; }
  .tch-line.add, .tch-half.add { background: var(--success-soft); }
  .tch-line.del, .tch-half.del { background: var(--danger-soft); }
  .tch-ln { inline-size: 36px; padding-inline: 4px; text-align: end; color: var(--text-dim); user-select: none; flex-shrink: 0; }
  .tch-sig { inline-size: 16px; text-align: center; color: var(--text-dim); user-select: none; flex-shrink: 0; }
  .tch-code { padding-inline-end: 12px; }
  .wrap .tch-line { min-inline-size: 0; }
  .wrap .tch-code { min-inline-size: 0; white-space: pre-wrap; overflow-wrap: anywhere; }
  .wrap .tch-split-row { min-inline-size: 0; grid-template-columns: repeat(2, minmax(0, 1fr)); }
  .tch-split-row { display: grid; grid-template-columns: repeat(2, minmax(max-content, 1fr)); min-width: max-content; border-block-end: 1px solid var(--separator); }
  .tch-half { display: flex; white-space: pre; }
  .tch-half + .tch-half { border-inline-start: 1px solid var(--border); }
</style>
