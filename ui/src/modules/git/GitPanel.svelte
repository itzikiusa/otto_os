<script lang="ts">
  // The Side panel's Git tab: compact single-row header (repo name, interactive
  // branch switcher chip, ahead/behind counts, manual refresh, Open in Git),
  // CommitCard + worktrees, and a helpful EmptyState in non-git folders.
  import { git } from '../../lib/stores/git.svelte';
  import { ws } from '../../lib/stores/workspace.svelte';
  import { router } from '../../lib/router.svelte';
  import { rightPanel } from '../../lib/stores/rightPanel.svelte';
  import { ctxMenu, type MenuItem } from '../../lib/contextmenu.svelte';
  import { toasts } from '../../lib/toast.svelte';
  import { toastError } from '../../lib/toastError';
  import Icon from '../../lib/components/Icon.svelte';
  import Skeleton from '../../lib/components/Skeleton.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import EmptyState from '../../lib/components/EmptyState.svelte';
  import FolderPicker from '../../lib/components/LazyFolderPicker.svelte';
  import LazyMount from '../../lib/components/LazyMount.svelte';
  import { lazyComponent } from '../../lib/lazy-component.svelte';
  const CommitCard = lazyComponent(() => import('./CommitCard.svelte'));
  const GitPanelWorktrees = lazyComponent(() => import('./GitPanelWorktrees.svelte'));
  const repoRoute = (id: string): string => `git/${encodeURIComponent(id)}`;

  let pickerOpen = $state(false);
  let refreshing = $state(false);
  let switching = $state(false);

  $effect(() => {
    const cwd = rightPanel.folder;
    const wsId = ws.currentId;
    if (cwd && wsId) void git.detectFor(wsId, cwd);
  });

  $effect(() => {
    const id = git.primary?.id;
    if (id) return git.subscribeRepo(id);
  });

  const status = $derived(git.primary ? (git.statusById[git.primary.id] ?? git.primaryStatus) : null);

  async function refresh(): Promise<void> {
    if (!git.primary || refreshing) return;
    refreshing = true;
    try {
      await git.refreshStatus(git.primary.id, { force: true });
    } finally {
      refreshing = false;
    }
  }

  let branchMenuReqId = 0;
  async function openBranchMenu(e: MouseEvent): Promise<void> {
    const repo = git.primary;
    if (!repo || switching) return;
    const reqId = ++branchMenuReqId;
    const anchor = e.currentTarget as HTMLElement;
    const currentBranch = status?.branch ?? '';
    const refs = await git.refs(repo.id);
    if (reqId !== branchMenuReqId || git.primary?.id !== repo.id || !anchor.isConnected) return;
    const local = refs.refs?.local ?? [];
    if (!local.length) {
      ctxMenu.showAt(anchor, [
        { label: currentBranch || 'Detached HEAD', icon: 'branch', disabled: true },
        { separator: true },
        { label: 'Open in Git', icon: 'external', action: () => router.go(repoRoute(repo.id)) },
      ]);
      return;
    }
    const items: MenuItem[] = local.map((b) => ({
      label: b.name,
      icon: 'branch',
      checked: b.name === currentBranch,
      action: () => {
        if (b.name === currentBranch) return;
        switching = true;
        void git
          .checkout(repo.id, { branch: b.name })
          .then(() => toasts.success('Switched branch', b.name))
          .catch((err) => toastError('Couldn’t switch branch', err))
          .finally(() => { switching = false; });
      },
    }));
    ctxMenu.showAt(anchor, items, { filter: local.length > 8, filterPlaceholder: 'Switch branch…' });
  }
</script>

{#if pickerOpen}
  <FolderPicker
    title="Choose a git folder"
    start={rightPanel.folder}
    onpick={(p) => {
      pickerOpen = false;
      rightPanel.pickFolder(p);
    }}
    onclose={() => (pickerOpen = false)}
  />
{/if}

<div class="gpanel">
  {#if git.detecting && !git.primary}
    <div class="gp-pad"><Skeleton rows={4} height={26} /></div>
  {:else if !git.primary && git.reposError}
    <LoadState
      what="this workspace’s repositories"
      variant="compact"
      error={git.reposError}
      empty
      onretry={() => ws.currentId && void git.retryRepos(ws.currentId, rightPanel.folder)}
    />
  {:else if !git.primary}
    <div class="gp-empty">
      <EmptyState
        icon="branch"
        title={git.notARepo ? 'Not a git repository' : 'No repository yet'}
        body={git.notARepo
          ? `${rightPanel.session || rightPanel.threadFolder ? 'This session’s folder' : 'This folder'} isn’t inside a git repository.`
          : `No repository for ${rightPanel.session ? 'this session' : 'this workspace'} yet.`}
        actionLabel={!rightPanel.session && !rightPanel.threadFolder ? 'Choose another folder…' : 'Open Git'}
        actionIcon={!rightPanel.session && !rightPanel.threadFolder ? 'folder' : 'branch'}
        actionKind="secondary"
        onaction={() => (!rightPanel.session && !rightPanel.threadFolder ? (pickerOpen = true) : router.go('git'))}
      />
      {#if !rightPanel.session && !rightPanel.threadFolder}
        <button type="button" class="btn small ghost gp-empty-alt" onclick={() => router.go('git')}>
          Open Git
        </button>
      {/if}
    </div>
  {:else}
    {@const primary = git.primary}
    {#if primary}
      <div class="gp-head">
        <span class="gp-name ellipsis" title={primary.path}>{primary.name}</span>
        {#if status?.branch}
          <button
            type="button"
            class="gp-branch"
            aria-haspopup="menu"
            disabled={switching}
            title={`Branch: ${status.branch} — click to switch`}
            onclick={(e) => void openBranchMenu(e)}
          >
            <Icon name="branch" size={12} />
            <span class="gp-branch-label">{status.branch}</span>
            {#if status.ahead > 0}<span class="gp-sync">↑{status.ahead}</span>{/if}
            {#if status.behind > 0}<span class="gp-sync">↓{status.behind}</span>{/if}
            <Icon name="chevronDown" size={12} />
          </button>
        {/if}
        <button
          type="button"
          class="icon-btn gp-act"
          disabled={refreshing}
          title="Refresh git status"
          aria-label="Refresh git status"
          onclick={() => void refresh()}
        >
          <Icon name="refresh" size={12} />
        </button>
        <button type="button" class="btn small ghost gp-open" data-testid="git-panel-open" onclick={() => router.go(repoRoute(primary.id))}>Open in Git</button>
      </div>
      {#key primary.id}
        <div class="gp-body">
          <LazyMount lazy={CommitCard} what="the changes" variant="panel" props={{ repo: primary, layout: 'sheet', onopenpr: (n: number) => router.go(`${repoRoute(primary.id)}/pr/${n}`), onresolve: () => router.go(repoRoute(primary.id)) }} />
        </div>
        <LazyMount lazy={GitPanelWorktrees} what="worktrees" variant="compact" props={{ repoId: primary.id, repoPath: primary.path }} />
      {/key}
    {/if}
  {/if}
</div>

<style>
  .gpanel {
    display: flex;
    flex-direction: column;
    height: 100%;
    min-height: 0;
  }
  .gp-head {
    display: flex;
    align-items: center;
    gap: 4px;
    padding-block: 4px;
    padding-inline: 10px 6px;
    border-block-end: 1px solid var(--separator);
    background: var(--surface);
    font-size: var(--fs-s);
    color: var(--text-dim);
    flex-shrink: 0;
    min-inline-size: 0;
  }
  .gp-name {
    min-inline-size: 0;
    flex: 1;
    font-weight: 600;
    color: var(--text);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .gp-branch {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    max-inline-size: 140px;
    min-inline-size: 0;
    block-size: 22px;
    padding-inline: 6px;
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    background: var(--surface-2);
    color: var(--text);
    font-family: var(--font-mono);
    font-size: var(--fs-xs);
    cursor: pointer;
    flex-shrink: 0;
  }
  .gp-branch:hover:not(:disabled) { background: var(--hover); }
  .gp-branch:focus-visible { outline: 2px solid var(--accent-text); outline-offset: -2px; }
  .gp-branch:disabled { opacity: var(--disabled-opacity); cursor: default; }
  .gp-branch-label { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; min-inline-size: 0; }
  .gp-sync { color: var(--text-dim); font-variant-numeric: tabular-nums; flex-shrink: 0; }
  .gp-act { inline-size: 24px; block-size: 24px; flex-shrink: 0; }
  .gp-open { flex-shrink: 0; white-space: nowrap; }
  .gp-empty {
    display: flex;
    flex-direction: column;
    align-items: center;
    gap: 4px;
    padding-block: 8px;
  }
  .gp-empty-alt { margin-block-start: -8px; }
  .gp-body {
    flex: 1;
    min-height: 0;
    display: flex;
    flex-direction: column;
  }
  .gp-body > :global(:last-child) {
    flex: 1;
    min-height: 0;
  }
  .gp-pad {
    padding: 12px;
  }
</style>
