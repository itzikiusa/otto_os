<script lang="ts">
  import { isImeComposing } from '../../../lib/safeNum';
  // Integrated Git Log + File History / Blame view for the IDE bottom dock.
  // Reuses Otto's shared `DiffViewer.svelte`, `BlamePanel.svelte`, and `diff-load.ts`.
  import { api, isAbortError } from '../../../lib/api/client';
  import { fileLogUrl, gitApi } from '../../../lib/api/git';
  import type { CommitInfo, DiffResp, RefBranch, Repo } from '../../../lib/api/types';
  import { copyWithToast } from '../../../lib/clipboard';
  import Badge from '../../../lib/components/Badge.svelte';
  import EmptyState from '../../../lib/components/EmptyState.svelte';
  import Icon from '../../../lib/components/Icon.svelte';
  import { ctxMenu } from '../../../lib/contextmenu.svelte';
  import LoadState from '../../../lib/components/LoadState.svelte';
  import { loadErrorText } from '../../../lib/loadError';
  import { ListWindow } from '../../../lib/listWindow.svelte';
  import ListPane from '../../../lib/components/side/ListPane.svelte';
  import ListDetail from '../../../lib/components/side/ListDetail.svelte';
  import { git } from '../../../lib/stores/git.svelte';
  import { rel } from '../../../lib/stores/now.svelte';
  import BlamePanel from '../../../lib/diff/BlamePanel.svelte';
  import { repoDiffFileLoader } from '../../../lib/diff/diff-load';
  import DiffViewer from '../../../lib/diff/DiffViewer.svelte';
  import { ide, ideBasename } from '../ideStore.svelte';
  import { ideGit } from './ideGitController.svelte';

  interface Props {
    repo: Repo;
    mode: 'log' | 'file';
    refreshTick?: number;
    explicitRelPath?: string | null;
    explicitAbsPath?: string | null;
    initialFileMode?: 'history' | 'blame';
    modeSeq?: number;
  }

  let {
    repo,
    mode,
    refreshTick = 0,
    explicitRelPath = null,
    explicitAbsPath = null,
    initialFileMode = 'history',
    modeSeq = 0,
  }: Props = $props();

  // The commits are the list of a ListDetail nested in the tool window (rich rows: `wide`; the old key is read once).
  const LOG_LIMIT = 250;

  // A phone pushes: the list fills the tool window; a tapped commit is shown with "‹ Commits" in the page header.
  let phoneOpen = $state(false);
  let branchFilter = $state<string>('__all__');
  const branchLabel = $derived(branchFilter === '__all__' ? 'All branches' : branchFilter === '__head__' ? 'HEAD (current)' : branchFilter);
  /** The log's branch scope: the pane's menu-button picker (redesign.md "HeaderChrome"), not a native select. */
  function pickBranch(e: MouseEvent): void {
    const pick = (v: string, label: string) => ({ label, checked: branchFilter === v, action: () => (branchFilter = v) });
    const items = [pick('__all__', 'All branches'), pick('__head__', 'HEAD (current)'), ...branches.map((br) => pick(br.name, br.name))];
    ctxMenu.show(e, items, { filter: items.length > 8, filterPlaceholder: 'Find a branch' });
  }
  let searchQuery = $state('');
  let branches = $state.raw<RefBranch[]>([]);
  let branchesLoading = $state(false);
  let commits = $state.raw<CommitInfo[]>([]);
  let logLimit = $state(LOG_LIMIT);
  let logRetryTick = $state(0);
  let diffRetryTick = $state(0);
  let logLoading = $state(false);
  let logError = $state<string | null>(null);
  let selectedSha = $state<string | null>(null);
  let commitDiff = $state.raw<DiffResp | null>(null);
  let commitDiffSha = $state<string | null>(null);
  let diffLoading = $state(false);
  let diffError = $state<string | null>(null);
  let fileMode = $state<'history' | 'blame'>('history');
  let jumpLineInput = $state('1');

  $effect(() => {
    void modeSeq;
    fileMode = initialFileMode;
  });

  const targetAbsPath = $derived(explicitAbsPath ?? ide.activePath);

  const relFilePath = $derived.by((): string | null => {
    if (mode !== 'file') return null;
    if (explicitRelPath) return explicitRelPath;
    if (!ide.activePath) return null;
    const rel = ideGit.repoRelativePath(repo, ide.activePath);
    return rel ? rel : null;
  });

  // Load branch refs when in `log` mode.
  $effect(() => {
    void refreshTick;
    const repoId = repo.id;
    void git.refsRev[repoId];
    if (mode !== 'log') return;
    let canceled = false;
    branchesLoading = true;
    void gitApi.readRefs(repoId).then(
      (res) => {
        if (canceled || !res.refs) return;
        branches = [...res.refs.local, ...res.refs.remote];
      },
      () => {
        if (!canceled) branches = [];
      },
    ).finally(() => { if (!canceled) branchesLoading = false; });
    return () => {
      canceled = true;
    };
  });

  $effect(() => {
    void branchFilter;
    void repo.id;
    logLimit = LOG_LIMIT;
  });

  // Load commit history for either repo-wide Log or file History.
  $effect(() => {
    void refreshTick;
    void logRetryTick;
    const repoId = repo.id;
    void git.refsRev[repoId];
    const curMode = mode;
    const fPath = relFilePath;
    const bFilter = branchFilter;
    const limit = logLimit;
    const targetBranch = bFilter !== '__all__' && bFilter !== '__head__' ? branches.find((b) => b.name === bFilter) : null;

    if (curMode === 'file' && (!fPath || fileMode === 'blame')) {
      commits = [];
      logLoading = false;
      logError = null;
      return;
    }
    if (curMode === 'log' && bFilter !== '__all__' && bFilter !== '__head__' && !targetBranch && branchesLoading) {
      logLoading = true;
      return;
    }

    const ctl = new AbortController();
    logLoading = true;
    logError = null;
    const untilParam = targetBranch?.sha ? `&until=${encodeURIComponent(targetBranch.sha)}` : '';
    const url =
      curMode === 'file' && fPath
        ? fileLogUrl(repoId, fPath, limit)
        : bFilter === '__head__'
          ? `/repos/${encodeURIComponent(repoId)}/log?limit=${limit}&skip=0`
          : `/repos/${encodeURIComponent(repoId)}/log?all=true&limit=${limit}&skip=0${untilParam}`;

    api
      .get<CommitInfo[]>(url, ctl.signal)
      .then((rows) => {
        if (ctl.signal.aborted) return;
        commits = rows;
        if (!selectedSha || !rows.some((c) => c.sha === selectedSha)) {
          selectedSha = rows[0]?.sha ?? null;
        }
      })
      .catch((e: unknown) => {
        if (ctl.signal.aborted || isAbortError(e)) return;
        commits = [];
        logError = loadErrorText(e);
      })
      .finally(() => {
        if (!ctl.signal.aborted) logLoading = false;
      });

    return () => ctl.abort();
  });

  const commitBySha = $derived.by(() => {
    const map = new Map<string, CommitInfo>();
    for (let i = 0; i < commits.length; i++) map.set(commits[i].sha, commits[i]);
    return map;
  });

  // Cached lowercase search haystacks keyed by CommitInfo object identity (WeakMap).
  const commitHayCache = new WeakMap<CommitInfo, { hay: string; shaLower: string }>();
  function commitHay(c: CommitInfo): { hay: string; shaLower: string } {
    let cached = commitHayCache.get(c);
    if (!cached) {
      cached = {
        hay: `${c.subject}\0${c.author}\0${c.short_sha}`.toLowerCase(),
        shaLower: c.sha.toLowerCase(),
      };
      commitHayCache.set(c, cached);
    }
    return cached;
  }

  // Filter commits by selected branch ancestry + text query.
  const branchScoped = $derived.by((): { items: CommitInfo[]; truncatedBranch: boolean } => {
    let list = commits;
    let truncatedBranch = false;
    if (mode === 'log' && branchFilter !== '__all__' && branchFilter !== '__head__') {
      const targetBranch = branches.find((b) => b.name === branchFilter);
      if (!targetBranch?.sha) return { items: [], truncatedBranch: false };
      const bySha = commitBySha;
      if (!bySha.has(targetBranch.sha)) return { items: [], truncatedBranch: false };
      const reachable = new Set<string>();
      const stack = [targetBranch.sha];
      while (stack.length > 0) {
        const cur = stack.pop()!;
        if (reachable.has(cur)) continue;
        reachable.add(cur);
        const node = bySha.get(cur);
        if (node) {
          for (let p = 0; p < node.parents.length; p++) {
            if (!bySha.has(node.parents[p])) truncatedBranch = true;
            stack.push(node.parents[p]);
          }
        }
      }
      list = list.filter((c) => reachable.has(c.sha));
    }
    return { items: list, truncatedBranch };
  });

  const filteredCommits = $derived.by((): CommitInfo[] => {
    const list = branchScoped.items;
    const q = searchQuery.trim().toLowerCase();
    if (!q) return list;
    return list.filter((c) => {
      const h = commitHay(c);
      return h.hay.includes(q) || h.shaLower.startsWith(q);
    });
  });

  const commitWin = new ListWindow('.gl-commit-item', { min: 80, overscan: 15, rowH: 52 });
  const win = $derived(commitWin.range(filteredCommits.length));

  const canLoadMoreCommits = $derived(
    !logLoading && !logError && (commits.length >= logLimit || branchScoped.truncatedBranch),
  );

  const selectedCommit = $derived(selectedSha ? (commitBySha.get(selectedSha) ?? null) : null);

  // Load diff of the selected commit (scoped to `relFilePath` in file history mode).
  $effect(() => {
    void diffRetryTick;
    const repoId = repo.id;
    const sha = selectedCommit?.sha ?? null;
    const fPath = mode === 'file' ? relFilePath : null;
    if (!sha || (mode === 'file' && fileMode === 'blame')) {
      commitDiff = null;
      commitDiffSha = null;
      diffLoading = false;
      diffError = null;
      return;
    }
    const ctl = new AbortController();
    commitDiff = null;
    commitDiffSha = null;
    diffLoading = true;
    diffError = null;
    const pathParam = fPath ? `&path=${encodeURIComponent(fPath)}` : '&summary=true';
    api
      .get<DiffResp>(
        `/repos/${encodeURIComponent(repoId)}/diff?target=${encodeURIComponent(`commit:${sha}`)}${pathParam}`,
        ctl.signal,
      )
      .then((d) => {
        if (ctl.signal.aborted) return;
        commitDiff = d;
        commitDiffSha = sha;
      })
      .catch((e: unknown) => {
        if (ctl.signal.aborted || isAbortError(e)) return;
        commitDiff = null;
        commitDiffSha = null;
        diffError = loadErrorText(e);
      })
      .finally(() => {
        if (!ctl.signal.aborted) diffLoading = false;
      });
    return () => ctl.abort();
  });

  function jumpToEditorLine(): void {
    if (!targetAbsPath) return;
    const line = Math.max(1, Number.parseInt(jumpLineInput, 10) || 1);
    void ide.openFile(targetAbsPath, { line, preview: false });
  }

  function compareRevisionWithCurrent(sha: string): void {
    if (!targetAbsPath) return;
    window.dispatchEvent(
      new CustomEvent('otto:ide-open-compare', {
        detail: { mode: 'git-revision', path: targetAbsPath, ref: sha },
      }),
    );
  }
</script>

<div class="gl-root" data-testid={mode === 'log' ? 'ide-git-log-view' : 'ide-git-file-view'}>
  {#if mode === 'file' && !relFilePath}
    <EmptyState
      icon="file"
      title="Open a repository file"
      body="Select any file inside this repository in the editor to inspect its Git commit history and line-by-line blame."
      headingLevel={2}
    />
  {:else if mode === 'file' && relFilePath}
    <div class="gl-file-bar">
      <Icon name="file" size={12} />
      <span class="gl-file-path mono ellipsis" dir="ltr" title={relFilePath}>{relFilePath}</span>
      <div class="segmented" role="group" aria-label="File Git view">
        <button
          type="button"
          class:active={fileMode === 'history'}
          aria-pressed={fileMode === 'history'}
          onclick={() => (fileMode = 'history')}
          data-testid="ide-git-file-mode-history"
        >History</button>
        <button
          type="button"
          class:active={fileMode === 'blame'}
          aria-pressed={fileMode === 'blame'}
          onclick={() => (fileMode = 'blame')}
          data-testid="ide-git-file-mode-blame"
        >Blame</button>
      </div>
      <span class="grow"></span>
      <div class="gl-jump">
        <input
          class="gl-jump-input mono"
          type="number"
          min="1"
          dir="ltr"
          aria-label="Line number to jump to in editor"
          bind:value={jumpLineInput}
          onkeydown={(e) => e.key === 'Enter' && !isImeComposing(e) && jumpToEditorLine()}
        />
        <button type="button" class="btn small ghost" onclick={jumpToEditorLine}>
          <Icon name="external" size={12} />
          <span>Jump to line</span>
        </button>
      </div>
    </div>
  {/if}

  {#if mode === 'file' && relFilePath && fileMode === 'blame'}
    <div class="gl-blame-wrap">
      <BlamePanel
        repoId={repo.id}
        path={relFilePath}
        onclose={() => (fileMode = 'history')}
        onfocuscommit={(sha) => {
          selectedSha = sha;
          fileMode = 'history';
        }}
      />
    </div>
  {:else if mode === 'log' || (mode === 'file' && relFilePath)}
    <div class="gl-split">
      <!-- A list nested in the tool window (the page's list is the explorer). -->
      <ListDetail module="ide" pane="gitLog" name="Commits" wide open={phoneOpen} onback={() => (phoneOpen = false)} defaultWidth={380} legacy={{ w: 'otto.ide.gitLogW' }}>
      {#snippet list()}
      <ListPane count={filteredCommits.length}>
        {#snippet searchRow()}<div class="gl-filters">
          {#if mode === 'log'}
            <button type="button" class="btn small ghost gl-branch-select" dir="ltr" aria-haspopup="menu" aria-label="Filter commits by branch: {branchLabel}" title="Filter commits by branch" onclick={pickBranch} data-testid="ide-git-branch-filter">
              <span class="ellipsis">{branchLabel}</span><Icon name="chevronDown" size={12} />
            </button>
          {/if}
          <div class="side-search gl-search">
            <Icon name="search" size={14} />
            <input
              type="search"
              dir="ltr"
              aria-label="Filter commits"
              placeholder="Search message, author, SHA…"
              bind:value={searchQuery}
              data-testid="ide-git-log-search"
            />
          </div>
        </div>{/snippet}

          <LoadState what="commits" loading={logLoading} error={logError} empty={filteredCommits.length === 0} variant="compact" onretry={() => (logRetryTick += 1)}>
            {#snippet emptyView()}
              <EmptyState
                icon="commit"
                title={searchQuery.trim() ? 'No matching commits' : 'No commits yet'}
                body={searchQuery.trim() ? 'Clear the commit filter to see earlier history.' : 'Commits on this repository will appear here.'}
                headingLevel={2}
              />
            {/snippet}

            <div {@attach commitWin.attach}>
              {#if win.top}<div style:height="{win.top}px" aria-hidden="true"></div>{/if}
              {#each filteredCommits.slice(win.start, win.end) as c (c.sha)}
                <div class="side-row two-line gl-commit-item" class:selected={selectedCommit?.sha === c.sha}>
                  <button
                    type="button"
                    class="side-row-main gl-commit-row"
                    class:active={selectedCommit?.sha === c.sha}
                    data-side-row
                    aria-current={selectedCommit?.sha === c.sha ? 'true' : undefined}
                    onclick={() => { selectedSha = c.sha; phoneOpen = true; }}
                    data-testid="ide-git-commit-row"
                  >
                    <span class="side-row-text">
                      <span class="side-row-title" dir="auto" title={c.subject}>{c.subject || '(no commit message)'}</span>
                      <span class="side-row-meta">{c.author} · <span class="mono">{c.short_sha}</span> · {rel(c.date, { compact: true })}</span>
                    </span>
                    {#if c.refs.length > 0}<span class="side-row-trailing"><Badge tone="accent" variant="outline" label={c.refs[0]} /></span>{/if}
                  </button>
                </div>
              {/each}
              {#if win.bottom}<div style:height="{win.bottom}px" aria-hidden="true"></div>{/if}
            </div>
            {#if canLoadMoreCommits}
              <div class="gl-load-more">
                <button type="button" class="btn small ghost" onclick={() => (logLimit += LOG_LIMIT)} data-testid="ide-git-load-more">Load older commits</button>
              </div>
            {/if}
          </LoadState>
      </ListPane>
      {/snippet}

      <section class="gl-right" aria-label="Commit diff">
        {#if !selectedCommit}
          <EmptyState icon="commit" title="Select a commit" body="Pick a commit on the start pane to inspect its changed files and syntax-highlighted diff." headingLevel={2} />
        {:else}
          <header class="gl-commit-head">
            <button type="button" class="btn small ghost mono" title="Copy full commit SHA" onclick={() => void copyWithToast(selectedCommit.sha, 'Copied commit SHA')}>
              <Icon name="commit" size={12} />
              <span>{selectedCommit.short_sha}</span>
            </button>
            <span class="gl-head-subject ellipsis" dir="auto" title={selectedCommit.subject}>{selectedCommit.subject}</span>
            <span class="gl-head-author dim ellipsis">{selectedCommit.author}</span>
            {#if mode === 'file' && targetAbsPath}
              <button type="button" class="btn small ghost" onclick={() => compareRevisionWithCurrent(selectedCommit.sha)}>
                <Icon name="columns" size={12} />
                <span>Compare with Current</span>
              </button>
              <button type="button" class="btn small ghost" onclick={() => void ide.openFile(targetAbsPath, { preview: false })}>
                <Icon name="file" size={12} />
                <span>{ideBasename(targetAbsPath)}</span>
              </button>
            {/if}
          </header>

          {@const resolvedDiff = commitDiff && commitDiffSha === selectedCommit.sha ? commitDiff : null}
          <div class="gl-diff-body">
            <LoadState what="commit diff" loading={diffLoading || !resolvedDiff && !diffError} error={diffError} empty={!resolvedDiff || resolvedDiff.files.length === 0} variant="panel" onretry={() => (diffRetryTick += 1)}>
              {#snippet emptyView()}
                <EmptyState icon="commit" title="Empty commit diff" body="This commit did not modify any tracked file lines." headingLevel={2} />
              {/snippet}
              {#if resolvedDiff && commitDiffSha}
                <DiffViewer
                  diff={resolvedDiff}
                  repoId={repo.id}
                  loadFile={repoDiffFileLoader(repo.id, `commit:${commitDiffSha}`)}
                  stateKey={`${repo.id}:${commitDiffSha}:${relFilePath ?? 'all'}`}
                />
              {/if}
            </LoadState>
          </div>
        {/if}
      </section>
      </ListDetail>
    </div>
  {/if}
</div>

<style>
  .gl-root { display: flex; flex-direction: column; flex: 1; min-block-size: 0; min-inline-size: 0; overflow: hidden; background: var(--surface); }
  .gl-file-bar { display: flex; align-items: center; gap: 8px; block-size: 30px; min-block-size: 30px; padding-inline: 10px; border-block-end: 1px solid var(--border); background: var(--surface-2); flex-shrink: 0; }
  .gl-file-path { font-size: var(--fs-xs); color: var(--text); max-inline-size: 320px; }
  .gl-jump { display: inline-flex; align-items: center; gap: 4px; }
  .gl-jump-input { inline-size: 56px; block-size: 22px; padding-inline: 6px; font-size: var(--fs-xs); color: var(--text); background: var(--surface); border: 1px solid var(--border); border-radius: var(--radius-s); }
  .gl-blame-wrap { flex: 1; min-block-size: 0; overflow: auto; }
  .gl-split { display: flex; flex: 1; min-block-size: 0; min-inline-size: 0; overflow: hidden; }
  .gl-filters { display: flex; align-items: center; gap: 6px; }
  .gl-branch-select { flex: none; max-inline-size: 136px; }
  .gl-search { flex: 1; min-inline-size: 80px; }

  .gl-right { display: flex; flex-direction: column; flex: 1; min-block-size: 0; min-inline-size: 0; overflow: hidden; }
  .gl-commit-head { display: flex; align-items: center; gap: 8px; block-size: 30px; min-block-size: 30px; padding-inline: 10px; border-block-end: 1px solid var(--border); background: var(--surface-2); flex-shrink: 0; min-inline-size: 0; }
  .gl-head-subject { flex: 1; font-size: var(--fs-xs); font-weight: 600; }
  .gl-head-author { font-size: var(--fs-xs); max-inline-size: 180px; }
  .gl-diff-body { flex: 1; min-block-size: 0; overflow: auto; }
  .gl-load-more { display: flex; justify-content: center; padding: var(--sp-2); }
</style>
