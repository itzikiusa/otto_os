<script lang="ts">
  import { formatDateTime } from '../../lib/intlCache';
  import { announceShown } from '../../lib/announce.svelte';
  // One file's history, opened from a diff header's ⋯ menu (via `gitBridge`)
  // in History's Detail pane (its header carries the title and Close).
  // `follow=true` walks THROUGH renames — a history that stops at the rename is
  // the reason the flag exists. Clicking a commit selects it in the graph and
  // shows what it did to this file under the list (↑/↓ step through them).
  import type { CommitInfo, DiffResp } from '../../lib/api/types';
  import { api, isAbortError } from '../../lib/api/client';
  import DiffViewer from '../../lib/diff/DiffViewer.svelte';
  import { repoDiffFileLoader } from '../../lib/diff/diff-load';
  import { listNav } from '../../lib/components/side/listNav';
  import { toasts } from '../../lib/toast.svelte';
  import { toastError } from '../../lib/toastError';
  import { fileLogUrl } from '../../lib/api/git';
  import { copyWithToast } from '../../lib/clipboard';
  import { rel } from '../../lib/stores/now.svelte';
  import { gitBridge } from '../../lib/diff/gitBridge.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import { loadErrorText } from '../../lib/loadError';
  import { ListWindow } from '../../lib/listWindow.svelte';
  import Skeleton from '../../lib/components/Skeleton.svelte';
  import {
    buildHistoricalCommitDiffUrl,
    fileRenamesPageUrl,
    formatRenameStepLabel,
    mergeDaemonRenameTraces,
    type DaemonRenameTrace,
    type FileRenameStep,
  } from './gitWorktreeBranchInsights';

  interface Props {
    repoId: string;
    path: string;
  }
  let { repoId, path }: Props = $props();

  let commits = $state.raw<CommitInfo[]>([]);
  let filter = $state('');
  let loading = $state(true);
  let error = $state<string | null>(null);
  let retryRev = $state(0);
  let renameTrace = $state.raw<DaemonRenameTrace | null>(null);
  const renameStepBySha = $derived.by(() => {
    const map = new Map<string, FileRenameStep>();
    for (const s of renameTrace?.steps ?? []) {
      map.set(s.sha, {
        sha: s.sha,
        shortSha: s.short_sha,
        timestamp: s.timestamp,
        author: s.author,
        subject: s.subject,
        status: s.status,
        previousPath: s.previous_path ?? null,
        path: s.path,
        similarityPct: s.similarity_pct ?? null,
        folderMoved: s.folder_moved,
      });
    }
    return map;
  });

  /** The entry whose change to this file shows under the list. */
  let selected = $state<string | null>(null);
  let shown = $state.raw<DiffResp | null>(null);
  let diffError = $state<string | null>(null);
  let diffRetry = $state(0);
  $effect(() => {
    const [id, p, sha] = [repoId, path, selected, diffRetry];
    const initialStep = sha ? renameStepBySha.get(sha) ?? null : null;
    shown = null;
    diffError = null;
    if (!sha) return;
    const ctl = new AbortController();
    void (async () => {
      try {
        // OT-13.05: If the selected commit is not yet in `renameStepBySha`
        // (e.g. deep page or race while loading), resolve its historical path
        // on demand before issuing the path-scoped commit diff request.
        let step = initialStep;
        if (!step) {
          const idx = commits.findIndex((c) => c.sha === sha);
          if (idx >= 0) {
            const onDemand = await api
              .get<DaemonRenameTrace>(fileRenamesPageUrl(id, p, 1, idx), ctl.signal)
              .catch(() => null);
            if (ctl.signal.aborted) return;
            if (onDemand && onDemand.steps.length > 0) {
              renameTrace = mergeDaemonRenameTraces(renameTrace, onDemand);
              const matched = onDemand.steps.find((s) => s.sha === sha);
              if (matched) {
                step = {
                  sha: matched.sha,
                  shortSha: matched.short_sha,
                  timestamp: matched.timestamp,
                  author: matched.author,
                  subject: matched.subject,
                  status: matched.status,
                  previousPath: matched.previous_path ?? null,
                  path: matched.path,
                  similarityPct: matched.similarity_pct ?? null,
                  folderMoved: matched.folder_moved,
                };
              }
            }
          }
        }
        const { url, isRename } = buildHistoricalCommitDiffUrl(id, p, sha, step);
        const d = await api.get<DiffResp>(url, ctl.signal);
        if (ctl.signal.aborted) return;
        if (isRename && step) {
          const wanted = new Set([step.path, step.previousPath!]);
          const matched = d.files.filter(
            (f) => wanted.has(f.path) || (f.old_path ? wanted.has(f.old_path) : false),
          );
          shown = { ...d, files: matched };
        } else {
          shown = d;
        }
      } catch (e: unknown) {
        if (!ctl.signal.aborted && !isAbortError(e)) diffError = loadErrorText(e);
      }
    })();
    return () => ctl.abort();
  });
  /** One page of the log. A full page means there may be more — say so and
   *  offer "Load more" instead of silently stopping at the page size. */
  const PAGE = 200;
  let hasMore = $state(false);
  let moreBusy = $state(false);
  let moreError = $state<string | null>(null);
  const logUrl = (id: string, p: string, skip: number): string => fileLogUrl(id, p, PAGE, skip);

  const commitHaystackCache = new WeakMap<CommitInfo, string>();
  function commitHaystack(c: CommitInfo): string {
    let h = commitHaystackCache.get(c);
    if (h === undefined) {
      h = `${c.subject}\0${c.author}\0${c.short_sha}\0${c.sha}`.toLowerCase();
      commitHaystackCache.set(c, h);
    }
    return h;
  }

  const filteredCommits = $derived.by(() => {
    const q = filter.trim().toLowerCase();
    if (!q) return commits;
    return commits.filter((c) => commitHaystack(c).includes(q));
  });

  /** OT-13.05: historical rename/folder-move hops observed for the selected commit. */
  const renameStepForShown = $derived.by((): FileRenameStep | null => {
    if (!selected) return null;
    const traced = renameStepBySha.get(selected);
    if (traced?.previousPath && traced.previousPath !== traced.path) return traced;
    if (!shown) return null;
    const hit = shown.files.find((f) => f.old_path && f.old_path !== f.path);
    if (!hit || !hit.old_path) return null;
    const c = commits.find((row) => row.sha === selected);
    const oldDir = hit.old_path.includes('/') ? hit.old_path.slice(0, hit.old_path.lastIndexOf('/')) : '';
    const newDir = hit.path.includes('/') ? hit.path.slice(0, hit.path.lastIndexOf('/')) : '';
    return {
      sha: selected,
      shortSha: c?.short_sha ?? selected.slice(0, 7),
      timestamp: 0,
      author: c?.author ?? '',
      subject: c?.subject ?? '',
      status: 'renamed',
      previousPath: hit.old_path,
      path: hit.path,
      similarityPct: null,
      folderMoved: oldDir !== newDir,
    };
  });

  const chronologicalMoveChain = $derived(
    renameTrace && renameTrace.rename_count > 0
      ? [...renameTrace.distinct_paths].reverse()
      : [],
  );

  const lw = new ListWindow('.fh-item', { min: 150, overscan: 20, rowH: 44 });
  const win = $derived(lw.range(filteredCommits.length));

  $effect(() => {
    void retryRev;
    const id = repoId;
    const p = path;
    filter = '';
    selected = null;
    loading = true;
    error = null;
    hasMore = false;
    moreError = null;
    moreSeq++;
    moreAbort?.abort();
    moreAbort = null;
    moreBusy = false;
    // Switching files aborts the previous request; a late response is dropped.
    const ctl = new AbortController();
    renameTrace = null;
    api
      .get<DaemonRenameTrace>(fileRenamesPageUrl(id, p, PAGE, 0), ctl.signal)
      .then((trace) => {
        if (!ctl.signal.aborted) renameTrace = trace;
      })
      .catch(() => {
        /* best-effort rename trace */
      });
    api
      .get<CommitInfo[]>(logUrl(id, p, 0), ctl.signal)
      .then((rows) => {
        if (ctl.signal.aborted) return;
        commits = rows;
        hasMore = rows.length >= PAGE;
      })
      .catch((e: unknown) => {
        if (ctl.signal.aborted) return;
        commits = [];
        error = loadErrorText(e);
      })
      .finally(() => {
        if (!ctl.signal.aborted) loading = false;
      });
    return () => {
      ctl.abort();
      moreSeq++;
      moreAbort?.abort();
      moreAbort = null;
      moreBusy = false;
    };
  });

  let moreSeq = 0;
  let moreAbort: AbortController | null = null;

  async function loadMore(): Promise<void> {
    if (moreBusy) return;
    const id = repoId;
    const p = path;
    const seq = ++moreSeq;
    moreAbort?.abort();
    const ctl = new AbortController();
    moreAbort = ctl;
    moreBusy = true;
    moreError = null;
    try {
      const skip = commits.length;
      const [rows, nextTrace] = await Promise.all([
        api.get<CommitInfo[]>(logUrl(id, p, skip), ctl.signal),
        api
          .get<DaemonRenameTrace>(fileRenamesPageUrl(id, p, PAGE, skip), ctl.signal)
          .catch(() => null),
      ]);
      if (seq !== moreSeq || ctl.signal.aborted || id !== repoId || p !== path) return;
      const seen = new Set(commits.map((c) => c.sha));
      commits = [...commits, ...rows.filter((c) => !seen.has(c.sha))];
      if (nextTrace) renameTrace = mergeDaemonRenameTraces(renameTrace, nextTrace);
      hasMore = rows.length >= PAGE;
    } catch (e) {
      if (seq === moreSeq && !ctl.signal.aborted && id === repoId && p === path) moreError = loadErrorText(e);
    } finally {
      if (seq === moreSeq && id === repoId && p === path) moreBusy = false;
      if (moreAbort === ctl) moreAbort = null;
    }
  }

  /** "Restore this version": the working copy takes this commit's content;
   *  Undo restores it from the backup the daemon made first. */
  let restoring = false;
  async function restore(c: CommitInfo): Promise<void> {
    if (restoring) return;
    restoring = true;
    const id = repoId, p = path;
    const post = (rev?: string) => api.post<{ backup_stash?: string | null }>(`/repos/${id}/restore-file`, { path: p, rev });
    try {
      const r = await post(c.sha);
      toasts.push('success', `Restored ${p.split('/').pop()} from ${c.short_sha}`, 'Not staged or committed yet.', 10_000, { action: { label: 'Undo', run: async () => void (await post(r.backup_stash ?? undefined)) } });
    } catch (e) {
      toastError('Couldn’t restore the file', e);
    } finally {
      restoring = false;
    }
  }

  function when(date: string): string {
    const d = new Date(date);
    return Number.isNaN(d.getTime()) ? '' : formatDateTime(d);
  }

  function copySha(e: MouseEvent, c: CommitInfo): void {
    e.stopPropagation();
    const val = e.shiftKey ? c.sha : c.short_sha;
    void copyWithToast(val, e.shiftKey ? 'full commit SHA' : 'commit SHA');
  }
</script>

<section class="fh" aria-label="File history">
  <header class="fh-head">
    <Icon name="clock" size={13} />
    <span class="fh-title mono" title={path}>{path}</span>
    <span class="grow"></span>
    <button
      type="button"
      class="btn small ghost"
      onclick={() => gitBridge.openFileTool({ kind: 'blame', repoId, path })}
      title="Open git blame for {path}"
      aria-label="Open git blame for {path}"
    >
      <Icon name="user" size={12} /> Blame
    </button>
  </header>

  {#if chronologicalMoveChain.length > 1}
    <div class="fh-rename-note" data-testid="file-history-move-chain" title={renameTrace?.summary}>
      <Icon name="branch" size={12} />
      <span class="mono" dir="ltr">{chronologicalMoveChain.join(' → ')}</span>
    </div>
  {/if}

  {#if !loading && !error && commits.length > 0}
    <div class="fh-filter-bar">
      <input
        type="search"
        class="fh-filter"
        dir="auto"
        placeholder="Filter commits by message, author, or SHA…"
        aria-label="Filter file history"
        bind:value={filter}
      />
    </div>
  {/if}

  <div class="fh-body">
    {#if loading}
      <div class="fh-pad"><Skeleton rows={4} height={30} /></div>
    {:else if error}
      <div class="fh-pad"><LoadState what="this file’s history" {error} empty onretry={() => retryRev++} variant="compact" /></div>
    {:else if commits.length === 0}
      <p class="fh-msg">No commits touch this file.</p>
    {:else}
      {#if filteredCommits.length === 0}
        <p class="fh-msg">No loaded commits match “{filter}”.</p>
      {:else}
        <ul class="fh-list" use:listNav={{ rows: '.fh-row' }} {@attach lw.attach}>
          {#if win.top}<li class="fh-spacer" aria-hidden="true" style="height:{win.top}px"></li>{/if}
          {#each filteredCommits.slice(win.start, win.end) as c (c.sha)}
            {@const rowStep = renameStepBySha.get(c.sha)}
            <li class="fh-item">
              <button type="button" class="fh-row" class:sel={selected === c.sha} aria-current={selected === c.sha} onfocus={() => (selected = c.sha)} onclick={() => { selected = c.sha; gitBridge.focusCommit(repoId, c.sha); }}>
                <span class="fh-subject" title={c.subject}>{c.subject}</span>
                <span class="fh-meta">
                  <span class="mono">{c.short_sha}</span>
                  · {c.author} · <span title={when(c.date)}>{rel(c.date, { compact: true })}</span>
                  {#if rowStep?.previousPath && rowStep.previousPath !== rowStep.path}
                    · <span class="mono" dir="ltr">{formatRenameStepLabel(rowStep)}</span>
                  {:else if rowStep && rowStep.path !== path}
                    · <span class="mono" dir="ltr">{rowStep.path}</span>
                  {/if}
                </span>
              </button>
              <button
                type="button"
                class="icon-btn fh-copy"
                onclick={(e) => copySha(e, c)}
                title="Copy SHA ({c.short_sha}) — Shift-click for full SHA"
                aria-label="Copy commit SHA {c.short_sha}"
              >
                <Icon name="copy" size={12} />
              </button>
              <button type="button" class="icon-btn fh-copy" onclick={() => void restore(c)} title="Restore this version to the working copy (Undo in the toast)" aria-label="Restore this version from {c.short_sha}">
                <Icon name="undo" size={12} />
              </button>
            </li>
          {/each}
          {#if win.bottom}<li class="fh-spacer" aria-hidden="true" style="height:{win.bottom}px"></li>{/if}
        </ul>
      {/if}
      {#if hasMore}
        <div class="fh-pad fh-more">
          <span class="dim">Showing the latest {commits.length} commits.</span>
          <button class="btn small" disabled={moreBusy} onclick={() => void loadMore()}>
            {moreBusy ? 'Loading older commits…' : 'Load more'}
          </button>
          {#if moreError}<span class="fh-more-err" use:announceShown={{ text: `Couldn’t load more: ${moreError}`, assertive: true }}>Couldn’t load more: {moreError}</span>{/if}
        </div>
      {/if}
    {/if}
  </div>
  {#if selected}
    <div class="fh-diff" aria-label="This commit’s change to the file">
      {#if diffError}
        <div class="fh-pad"><LoadState what="this change" error={diffError} empty onretry={() => diffRetry++} variant="compact" /></div>
      {:else if !shown}
        <div class="fh-pad"><Skeleton rows={4} height={18} /></div>
      {:else if shown.files.length === 0}
        <p class="fh-msg">This commit changed the file under an earlier name — open it in the graph to see it.</p>
      {:else}
        {#if renameStepForShown}
          <div class="fh-rename-note" data-testid="file-history-rename-trail">
            <Icon name="chevronRight" size={12} />
            <span class="mono" dir="ltr">{formatRenameStepLabel(renameStepForShown)}</span>
          </div>
        {/if}
        <DiffViewer diff={shown} {repoId} loadFile={repoDiffFileLoader(repoId, `commit:${selected}`)} />
      {/if}
    </div>
  {/if}
</section>

<style>
  .fh-more {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 8px;
    font-size: var(--fs-xs);
  }
  .fh-more-err {
    color: var(--danger);
  }
  .fh-rename-note {
    display: flex;
    align-items: center;
    gap: 6px;
    padding: 4px 10px;
    font-size: var(--fs-xs);
    color: var(--accent-text);
    background: var(--accent-soft);
    border-block-end: 1px solid var(--border);
  }
  .fh {
    display: flex;
    flex-direction: column;
    flex: 1;
    min-height: 0;
  }
  .fh-head {
    display: flex;
    align-items: center;
    gap: 8px;
    padding: 8px 10px;
    border-bottom: 1px solid var(--border);
  }
  .fh-title {
    font-size: var(--fs-s);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .grow {
    flex: 1;
  }
  .fh-filter-bar {
    padding: 6px 10px;
    border-bottom: 1px solid var(--border);
  }
  .fh-filter {
    width: 100%;
    box-sizing: border-box;
    padding: 4px 8px;
    font-size: var(--fs-xs);
    color: var(--text);
    background: var(--surface-2);
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
  }
  .fh-body {
    flex: 1;
    min-height: 0;
    overflow-y: auto;
  }
  .fh-diff {
    flex: 1.6;
    min-height: 0;
    overflow-y: auto;
    border-block-start: 1px solid var(--border);
  }
  .fh-row.sel {
    background: var(--accent-soft);
  }
  .fh-pad {
    padding: 10px;
  }
  .fh-msg {
    padding: 14px 12px;
    margin: 0;
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  .fh-list {
    list-style: none;
    margin: 0;
    padding: 4px;
  }
  .fh-spacer {
    padding: 0;
    margin: 0;
    pointer-events: none;
  }
  .fh-item {
    display: flex;
    align-items: center;
    gap: 4px;
    border-radius: var(--radius-s);
  }
  .fh-item:hover {
    background: var(--hover);
  }
  .fh-row {
    display: flex;
    flex-direction: column;
    gap: 2px;
    flex: 1;
    min-width: 0;
    padding: 6px 8px;
    border: none;
    border-radius: var(--radius-s);
    background: transparent;
    color: var(--text);
    text-align: start;
    cursor: pointer;
  }
  .fh-copy {
    flex-shrink: 0;
    margin-inline-end: 4px;
    opacity: 0.65;
  }
  .fh-item:hover .fh-copy,
  .fh-copy:focus-visible {
    opacity: 1;
  }
  .fh-subject {
    font-size: var(--fs-s);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .fh-meta {
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
</style>
