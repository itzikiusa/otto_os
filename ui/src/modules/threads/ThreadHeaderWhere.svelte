<script lang="ts">
  // Beside a thread's title in the page header: where it works — the project
  // (or its personal agent) and the branch, which opens the branch menu.
  import type { Repo } from '../../lib/api/types';
  import { ctxMenu } from '../../lib/contextmenu.svelte';
  import { git } from '../../lib/stores/git.svelte';
  import { toastError } from '../../lib/toastError';

  let { project, repo }: { project: string; repo: Repo | null } = $props();

  const branch = $derived(repo ? (git.statusById[repo.id]?.branch || null) : null);
  $effect(() => {
    if (!repo) return;
    git.ensureStatus(repo.id);
    return git.subscribeRepo(repo.id);
  });

  // The menus load on the first press. Another menu or thread meanwhile wins.
  async function openBranches(e: MouseEvent): Promise<void> {
    const anchor = e.currentTarget as HTMLElement;
    const at = repo;
    const seq = ctxMenu.seq;
    if (!at) return;
    try {
      const { openBranchMenu } = await import('./threadGitMenus');
      if (ctxMenu.seq === seq && repo?.id === at.id) await openBranchMenu(anchor, at, () => repo?.id === at.id);
    } catch (err) {
      toastError('Couldn’t load branches', err);
    }
  }
</script>

<span class="tw">
  <span class="ellipsis" dir="auto" data-testid="threads-header-project">{project}</span>{#if branch}<span aria-hidden="true">,&nbsp;</span><button type="button" class="tw-branch ellipsis" dir="ltr" aria-haspopup="menu" title="Switch branch: {branch}" data-testid="threads-header-branch" onclick={openBranches}>{branch}</button>{/if}
</span>

<style>
  .tw {
    display: flex;
    align-items: center;
    flex: 0 3 auto;
    min-inline-size: 0;
    color: var(--text-dim);
    font-size: var(--fs-s);
  }
  .tw > * { min-inline-size: 0; }
  .tw > [aria-hidden] { flex: none; }
  .tw-branch {
    padding: 2px;
    border: 0;
    border-radius: var(--radius-s);
    background: none;
    color: inherit;
    font: inherit;
    cursor: pointer;
  }
  @media (hover: hover) { .tw-branch:hover { background: var(--hover); color: var(--text); } }
</style>
