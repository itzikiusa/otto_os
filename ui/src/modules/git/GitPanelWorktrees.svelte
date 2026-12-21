<script lang="ts">
  // Compact worktrees list for the right-side Git panel (GitPanel.svelte):
  // visible whenever the active repository has linked worktrees (or stale
  // entries to prune), letting the user inspect and safely delete worktrees
  // directly from the Git panel without leaving their session or thread.
  import { onDestroy, untrack } from 'svelte';
  import { api, ApiError } from '../../lib/api/client';
  import type { Repo, WorktreeInfo } from '../../lib/api/types';
  import Icon from '../../lib/components/Icon.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import { confirmer } from '../../lib/confirm.svelte';
  import { ctxMenu, type MenuItem } from '../../lib/contextmenu.svelte';
  import { copyWithToast } from '../../lib/clipboard';
  import { loadErrorText } from '../../lib/loadError';
  import { canRevealInFinder, revealInFinder } from '../../lib/pathLinks/open';
  import { router } from '../../lib/router.svelte';
  import { git } from '../../lib/stores/git.svelte';
  import { ws } from '../../lib/stores/workspace.svelte';
  import { toasts } from '../../lib/toast.svelte';
  import { toastError } from '../../lib/toastError';
  import { plural } from '../../lib/plural';
  import { normPath } from './ref-menus';
  import { worktreeFacts, worktreeName, worktreeRemovePlan, worktreeSummary } from './gitopsPlan';
  import { loadSeen, markSeen, reduceSeen, saveSeen } from './worktreeSeen';
  import {
    correlateLockedWorktreeOwner,
    formatDiskBytes,
    type AgentWorktreeOwnerSession,
  } from './gitWorktreeSubmoduleWorktree';

  interface Props {
    repoId: string;
    repoPath: string;
    /** Optional active agent sessions for linking locked worktrees (OT-13.10). */
    agentSessions?: readonly AgentWorktreeOwnerSession[];
    /** Optional per-worktree build-output disk usage bytes keyed by path (OT-13.09). */
    buildDiskBytesByPath?: Readonly<Record<string, number>>;
  }
  let { repoId, repoPath, agentSessions, buildDiskBytesByPath }: Props = $props();

  interface DaemonWorktreeDiskUsage {
    path: string;
    total_build_bytes: number;
    categories: { name: string; bytes: number }[];
  }
  interface DaemonRuntimeSession {
    id: string;
    title?: string;
    provider?: string;
    status?: string;
    cwd?: string;
    meta?: { delegated_worktree?: { worktree_path?: string } } | null;
  }

  let worktrees = $state.raw<WorktreeInfo[]>([]);
  let measuredDiskByPath = $state.raw<Record<string, number>>({});
  let measuredBreakdownByPath = $state.raw<Record<string, string>>({});
  let liveSessions = $state.raw<AgentWorktreeOwnerSession[]>([]);
  let sessionsKnown = $state(false);
  let open = $state(true);
  let busyPath = $state('');
  let loadError = $state<string | null>(null);
  let loading = $state(false);
  let loadedFor = '';
  let loadSeq = 0;
  let loadAbort: AbortController | null = null;
  /** Worktrees that moved since you last opened them on this device (G-291). */
  let unseen = $state(new Set<string>());

  const effectiveSessions = $derived(agentSessions ?? liveSessions);
  const effectiveSessionsKnown = $derived(agentSessions !== undefined ? true : sessionsKnown);
  function diskBytesFor(wtPath: string): number {
    if (buildDiskBytesByPath) {
      return buildDiskBytesByPath[wtPath] ?? buildDiskBytesByPath[normPath(wtPath)] ?? 0;
    }
    return measuredDiskByPath[wtPath] ?? measuredDiskByPath[normPath(wtPath)] ?? 0;
  }
  function diskBreakdownFor(wtPath: string): string {
    return measuredBreakdownByPath[wtPath] ?? measuredBreakdownByPath[normPath(wtPath)] ?? '';
  }

  onDestroy(() => {
    loadSeq++;
    loadAbort?.abort();
    loadAbort = null;
  });

  const currentNorm = $derived(normPath(repoPath));
  const staleCount = $derived(worktrees.filter((w) => w.prunable).length);
  const hasLinkedOrStale = $derived(worktrees.length > 1 || staleCount > 0);
  const showSection = $derived(hasLinkedOrStale || loadError !== null);

  async function load(id: string): Promise<void> {
    const seq = ++loadSeq;
    loadAbort?.abort();
    const ctl = new AbortController();
    loadAbort = ctl;
    loading = true;
    loadError = null;
    try {
      const list = await api.bg.get<WorktreeInfo[]>(`/repos/${encodeURIComponent(id)}/worktrees`, ctl.signal);
      if (seq !== loadSeq || ctl.signal.aborted || repoId !== id) return;
      worktrees = list;
      loadError = null;
      const seen = reduceSeen(loadSeen(id), list, list.find((w) => normPath(w.path) === currentNorm)?.path ?? '');
      saveSeen(id, seen.seen);
      unseen = seen.unseen;
      // OT-13.09: Fetch per-worktree build-output disk usage totals.
      if (!buildDiskBytesByPath && list.length > 0) {
        void api.bg
          .get<DaemonWorktreeDiskUsage[]>(`/repos/${encodeURIComponent(id)}/worktrees/disk-usage`, ctl.signal)
          .then((rows) => {
            if (seq !== loadSeq || ctl.signal.aborted || repoId !== id) return;
            const byPath: Record<string, number> = {};
            const breaks: Record<string, string> = {};
            for (const r of rows ?? []) {
              byPath[r.path] = r.total_build_bytes;
              byPath[normPath(r.path)] = r.total_build_bytes;
              const top = (r.categories ?? [])
                .filter((c) => c.bytes > 0)
                .slice(0, 3)
                .map((c) => `${c.name} ${formatDiskBytes(c.bytes)}`)
                .join(' · ');
              if (top) {
                breaks[r.path] = top;
                breaks[normPath(r.path)] = top;
              }
            }
            measuredDiskByPath = byPath;
            measuredBreakdownByPath = breaks;
          })
          .catch(() => { /* best-effort disk usage */ });
      }
      // OT-13.10: Fetch live runtime agent sessions when not explicitly supplied.
      if (agentSessions === undefined && list.some((w) => w.locked)) {
        void api.bg
          .get<DaemonRuntimeSession[]>('/runtime-sessions', ctl.signal)
          .then((rows) => {
            if (seq !== loadSeq || ctl.signal.aborted || repoId !== id) return;
            liveSessions = (rows ?? []).map((s) => ({
              sessionId: s.id,
              agentName: s.title || s.provider || s.id,
              provider: s.provider || 'agent',
              status: s.status || 'running',
              worktreePath: s.meta?.delegated_worktree?.worktree_path || s.cwd || '',
            }));
            sessionsKnown = true;
          })
          .catch(() => {
            if (seq === loadSeq && !ctl.signal.aborted && repoId === id) {
              sessionsKnown = false;
            }
          });
      }
    } catch (e) {
      if (seq === loadSeq && !ctl.signal.aborted && repoId === id) loadError = loadErrorText(e);
    } finally {
      if (seq === loadSeq && repoId === id) loading = false;
    }
  }

  $effect(() => {
    const id = repoId;
    if (id && id !== loadedFor) {
      loadedFor = id;
      worktrees = [];
      loadError = null;
      untrack(() => void load(id));
    }
  });

  function cleanupRemovedTab(removedPath: string): void {
    const norm = normPath(removedPath);
    const stale = git.allRepos.find((r) => normPath(r.path) === norm);
    if (stale) {
      git.closeRepoTab(stale.id);
      void git.loadAllRepos(true);
    }
  }

  async function pruneStale(): Promise<void> {
    const targetRepo = repoId;
    const count = staleCount;
    if (!targetRepo || busyPath !== '' || count === 0) return;
    const ok = await confirmer.ask(
      `Prune ${plural(count, 'stale worktree entry')}? This cleans up Git metadata for worktree folders that no longer exist on disk.`,
      { title: 'Prune stale worktrees', confirmLabel: `Prune (${count})`, danger: true },
    );
    if (!ok || repoId !== targetRepo || busyPath !== '') return;
    busyPath = '__prune__';
    try {
      const next = await api.post<WorktreeInfo[]>(`/repos/${encodeURIComponent(targetRepo)}/worktrees/prune`, {});
      if (repoId === targetRepo) worktrees = next;
      const removed = Math.max(0, count - next.filter((w) => w.prunable).length);
      toasts.success('Pruned', `${plural(removed, 'stale worktree entry')} removed`);
    } catch (e) {
      toastError('Couldn’t prune the worktrees', e);
    } finally {
      busyPath = '';
    }
  }

  async function openWorktree(w: WorktreeInfo): Promise<void> {
    if (w.prunable || busyPath !== '') return;
    saveSeen(repoId, markSeen(loadSeen(repoId), w));
    const nextUnseen = new Set(unseen);
    nextUnseen.delete(w.path);
    unseen = nextUnseen;
    const norm = normPath(w.path);
    const existing = git.allRepos.find((r) => normPath(r.path) === norm);
    if (existing) {
      git.openRepoTab(existing.id);
      router.go('git');
      return;
    }
    const parent = git.allRepos.find((r) => r.id === repoId) ?? git.repos.find((r) => r.id === repoId);
    const wsId = parent?.workspace_id || ws.currentId;
    if (!wsId) {
      toasts.error('Couldn’t open worktree', 'No workspace available to register the worktree');
      return;
    }
    busyPath = w.path;
    try {
      const repo = await api.post<Repo>(`/workspaces/${wsId}/repos/detect`, { path: w.path });
      await git.loadAllRepos(true);
      git.openRepoTab(repo.id);
      router.go('git');
    } catch (e) {
      toastError('Couldn’t open worktree', e);
    } finally {
      busyPath = '';
    }
  }

  function copyValue(value: string, label: string): void {
    void copyWithToast(value, label);
  }

  function headerMenu(e: MouseEvent): void {
    e.stopPropagation();
    const items: MenuItem[] = [
      { label: 'Refresh worktrees', icon: 'refresh', disabled: loading || busyPath !== '', action: () => void load(repoId) },
    ];
    if (staleCount > 0) {
      items.push(
        { separator: true },
        {
          label: `Prune stale entries (${staleCount})…`,
          icon: 'trash',
          danger: true,
          disabled: busyPath !== '',
          action: () => void pruneStale(),
        },
      );
    }
    ctxMenu.show(e, items);
  }

  function rowMenu(e: MouseEvent, w: WorktreeInfo): void {
    e.preventDefault();
    const items: MenuItem[] = [];
    if (!w.prunable) {
      items.push({ label: 'Open in Git', icon: 'branch', disabled: busyPath !== '', action: () => void openWorktree(w) });
    }
    items.push({ label: 'Copy path', icon: 'copy', action: () => copyValue(w.path, 'path') });
    if (w.branch) {
      items.push({ label: 'Copy branch', icon: 'copy', action: () => copyValue(w.branch!, 'branch') });
    }
    if (!w.prunable && canRevealInFinder()) {
      items.push({ label: 'Reveal in Finder', icon: 'external', action: () => void revealInFinder(w.path) });
    }
    if (!w.is_main && !w.prunable) {
      items.push(
        { separator: true },
        { label: 'Remove worktree…', icon: 'trash', danger: true, disabled: busyPath !== '', action: () => void removeWorktree(w) },
      );
    } else if (w.prunable) {
      items.push(
        { separator: true },
        { label: `Prune stale entries (${staleCount})…`, icon: 'trash', danger: true, disabled: busyPath !== '', action: () => void pruneStale() },
      );
    }
    ctxMenu.show(e, items);
  }

  async function removeWorktree(w: WorktreeInfo): Promise<void> {
    const targetRepo = repoId;
    if (!targetRepo || w.is_main || w.prunable || busyPath !== '') return;
    const url = `/repos/${encodeURIComponent(targetRepo)}/worktrees`;
    let fresh: WorktreeInfo;
    busyPath = w.path;
    try {
      fresh = await api.get<WorktreeInfo>(`${url}/status?path=${encodeURIComponent(w.path)}`);
    } catch (e) {
      toastError('Couldn’t check the worktree', e);
      return;
    } finally {
      busyPath = '';
    }
    if (repoId !== targetRepo) return;
    const plan = worktreeRemovePlan(fresh);
    if (plan.blocked) {
      toasts.error(plan.title, plan.message);
      return;
    }
    if (!(await confirmer.ask(plan.message, { title: plan.title, confirmLabel: plan.confirmLabel, danger: true }))) return;
    if (repoId !== targetRepo || busyPath !== '') return;
    busyPath = w.path;
    try {
      const next = await api.post<WorktreeInfo[]>(`${url}/remove`, { path: w.path, force: plan.force });
      if (repoId === targetRepo) worktrees = next;
      toasts.success('Worktree removed', w.branch ? `${worktreeName(w)} · branch “${w.branch}” kept` : worktreeName(w));
      cleanupRemovedTab(w.path);
    } catch (e) {
      if (e instanceof ApiError && e.status === 409 && !plan.force && /isn.t safe to remove/.test(e.message)) {
        const force = await confirmer.ask(`${e.message}\n\nThis cannot be undone.`, {
          title: 'Force-remove worktree',
          confirmLabel: 'Force remove',
          danger: true,
        });
        if (force && repoId === targetRepo) {
          try {
            const next = await api.post<WorktreeInfo[]>(`${url}/remove`, { path: w.path, force: true });
            if (repoId === targetRepo) worktrees = next;
            toasts.success('Worktree removed', worktreeName(w));
            cleanupRemovedTab(w.path);
          } catch (e2) {
            toastError('Couldn’t remove the worktree', e2);
          }
        }
      } else {
        toastError('Couldn’t remove the worktree', e);
      }
    } finally {
      busyPath = '';
    }
  }
</script>

{#if showSection}
  <section class="gp-wt" data-testid="git-panel-worktrees" aria-label="Worktrees">
    <div class="gp-wt-head-bar">
      <button
        type="button"
        class="gp-wt-head"
        aria-expanded={open}
        onclick={() => { open = !open; }}
      >
        <Icon name={open ? 'chevronDown' : 'chevronRight'} size={12} />
        <Icon name="worktree" size={12} />
        <span>Worktrees</span>
        {#if worktrees.length > 0}<span class="gp-wt-count">{worktrees.length}</span>{/if}
      </button>
      <button
        type="button"
        class="icon-btn gp-wt-more"
        aria-haspopup="menu"
        aria-label="Worktree actions"
        title={staleCount > 0 ? `Worktree actions (${staleCount} stale)` : 'Worktree actions'}
        onclick={headerMenu}
      >
        <Icon name="more" size={13} />
      </button>
    </div>
    {#if open}
      {#if loadError}
        <div class="gp-wt-err">
          <LoadState what="worktrees" error={loadError} empty onretry={() => void load(repoId)} variant="compact" />
        </div>
      {:else}
        <ul class="gp-wt-list">
          {#each worktrees as w (w.path)}
            {@const isHere = currentNorm !== '' && normPath(w.path) === currentNorm}
            {@const f = worktreeFacts(w)}
            {@const lockLink = correlateLockedWorktreeOwner(w, effectiveSessions, effectiveSessionsKnown)}
            {@const buildBytes = diskBytesFor(w.path)}
            {@const buildBreakdown = diskBreakdownFor(w.path)}
            <li
              class="gp-wt-row"
              oncontextmenu={(e) => rowMenu(e, w)}
            >
              {#if !w.prunable}
                <button
                  type="button"
                  class="gp-wt-meta gp-wt-open"
                  disabled={busyPath !== ''}
                  title={`Open ${worktreeName(w)} in Git\n${w.path}${w.branch ? ` · ${w.branch}` : ''} — ${worktreeSummary(w)}${lockLink ? `\n${lockLink.guidance}` : ''}${buildBytes > 0 ? `\nBuild outputs: ${formatDiskBytes(buildBytes)}${buildBreakdown ? ` (${buildBreakdown})` : ''}` : ''}`}
                  onclick={() => void openWorktree(w)}
                >
                  <bdi class="gp-wt-name">{worktreeName(w)}</bdi>
                  <bdi class="gp-wt-branch">{w.branch || (w.head ? `Detached · ${w.head.slice(0, 8)}` : 'Bare repository')}</bdi>
                  <span class="gp-wt-badges">
                    {#if unseen.has(w.path)}
                      <span class="gp-wt-new" role="img" aria-label="Changed since you last opened it" title="Changed since you last opened it"></span>
                    {/if}
                    {#if lockLink}
                      <span class="gp-wt-flag" data-testid="worktree-lock-owner" title={lockLink.guidance}>{lockLink.badgeLabel}</span>
                    {/if}
                    {#if buildBytes > 0}
                      <span class="gp-wt-flag" data-testid="worktree-build-disk" title={`Build outputs in ${worktreeName(w)}: ${formatDiskBytes(buildBytes)}${buildBreakdown ? ` (${buildBreakdown})` : ''}`}>{formatDiskBytes(buildBytes)}</span>
                    {/if}
                    {#if f.changes + f.untracked > 0}
                      <span class="gp-wt-dirty" title={`${plural(f.changes, 'uncommitted change')}, ${plural(f.untracked, 'untracked file')}`}>●{f.changes + f.untracked}</span>
                    {/if}
                    {#if f.unpushed > 0}
                      <span class="gp-wt-dirty" title={`${plural(f.unpushed, 'commit')} exist only here`}>↑{f.unpushed}</span>
                    {/if}
                    {#if isHere}
                      <span class="gp-wt-flag">current</span>
                    {:else if w.is_main}
                      <span class="gp-wt-flag">main</span>
                    {/if}
                  </span>
                </button>
              {:else}
                <div class="gp-wt-meta" title={`${w.path}${w.branch ? ` · ${w.branch}` : ''} — ${worktreeSummary(w)}`}>
                  <bdi class="gp-wt-name dim">{worktreeName(w)}</bdi>
                  {#if w.branch}<bdi class="gp-wt-branch">{w.branch}</bdi>{/if}
                  <span class="gp-wt-badges">
                    <span class="gp-wt-flag">stale</span>
                  </span>
                </div>
              {/if}
              {#if !w.is_main && !w.prunable}
                <button
                  type="button"
                  class="icon-btn gp-wt-del"
                  disabled={busyPath !== ''}
                  aria-label={`Remove worktree ${worktreeName(w)}`}
                  title={`Remove worktree ${worktreeName(w)}`}
                  onclick={() => void removeWorktree(w)}
                >
                  <Icon name="trash" size={13} />
                </button>
              {/if}
            </li>
          {/each}
        </ul>
      {/if}
    {/if}
  </section>
{/if}

<style>
  .gp-wt {
    border-block-start: 1px solid var(--border);
    flex-shrink: 0;
    background: var(--surface);
  }
  .gp-wt-head-bar {
    display: flex;
    align-items: center;
    padding-inline-end: var(--sp-2);
  }
  .gp-wt-head {
    flex: 1;
    min-inline-size: 0;
    display: flex;
    align-items: center;
    gap: var(--sp-2);
    padding-block: var(--sp-2);
    padding-inline: var(--sp-4) var(--sp-2);
    background: none;
    border: none;
    color: var(--text-dim);
    font-size: var(--fs-xs);
    font-weight: 600;
    text-align: start;
    cursor: pointer;
  }
  .gp-wt-head:hover {
    color: var(--text);
    background: var(--hover);
  }
  .gp-wt-more {
    flex-shrink: 0;
    color: var(--text-dim);
  }
  .gp-wt-err {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: var(--sp-2);
    padding: var(--sp-1) var(--sp-4) var(--sp-2);
    font-size: var(--fs-xs);
    color: var(--danger);
  }
  .gp-wt-open {
    background: none;
    border: none;
    padding: 0;
    font: inherit;
    color: inherit;
    text-align: start;
    cursor: pointer;
  }
  .gp-wt-open:focus-visible {
    outline: 2px solid var(--accent-text);
    outline-offset: 2px;
    border-radius: var(--radius-s);
  }
  .gp-wt-count {
    margin-inline-start: auto;
    font-family: var(--font-mono);
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .gp-wt-list {
    list-style: none;
    margin: 0;
    padding: 0 var(--sp-2) var(--sp-2);
    max-block-size: min(32dvh, 300px);
    grid-template-columns: minmax(0, 1fr);
    overflow-y: auto;
    display: grid;
    gap: var(--sp-1);
  }
  .gp-wt-row {
    display: flex;
    align-items: center;
    gap: var(--sp-2);
    padding: var(--sp-1) var(--sp-2);
    border-radius: var(--radius-s);
    font-size: var(--fs-xs);
  }
  .gp-wt-row:hover {
    background: var(--hover);
  }
  .gp-wt-meta {
    flex: 1;
    min-inline-size: 0;
    display: flex;
    flex-direction: column;
    align-items: stretch;
    overflow-wrap: anywhere;
    white-space: normal;
    line-height: 1.4;
    gap: 2px;
  }
  .gp-wt-name {
    color: var(--text);
    font-size: var(--fs-s);
    font-weight: 600;
  }
  .gp-wt-branch { font-family: var(--font-mono); color: var(--text-dim); }
  .gp-wt-name.dim {
    color: var(--text-dim);
  }
  .gp-wt-badges {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: var(--sp-2);
  }
  .gp-wt-badges:empty { display: none; }
  .gp-wt-dirty {
    color: var(--warning);
    font-family: var(--font-mono);
  }
  .gp-wt-new {
    width: 6px;
    height: 6px;
    border-radius: 50%;
    background: var(--accent);
    align-self: center;
  }
  .gp-wt-flag {
    color: var(--text-dim);
    font-family: var(--font-mono);
  }
  .gp-wt-del {
    flex-shrink: 0;
    color: var(--text-dim);
  }
  .gp-wt-del:hover {
    color: var(--danger);
  }
</style>
