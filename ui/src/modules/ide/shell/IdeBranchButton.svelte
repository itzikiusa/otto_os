<script lang="ts">
  // The branch of the open file's repository, after the project: how far it is from its
  // upstream, a mark for uncommitted changes, and the branch menu (check out, create).
  import Icon from '../../../lib/components/Icon.svelte';
  import { plural } from '../../../lib/plural';
  import { git } from '../../../lib/stores/git.svelte';
  import { ideGit } from '../git/ideGitController.svelte';
  import { ide } from '../ideStore.svelte';

  const path = $derived(ide.activePath ?? ide.target.root);
  const status = $derived.by(() => {
    const repo = path ? ideGit.findKnownRepoForPath(path) : null;
    return repo ? (git.statusById[repo.id] ?? null) : null;
  });
  const dirty = $derived(status?.changes?.length ?? 0);
  const ahead = $derived(status?.ahead ?? 0);
  const behind = $derived(status?.behind ?? 0);
  const title = $derived(
    [
      `Branch ${status?.branch ?? ''}`,
      dirty ? plural(dirty, 'uncommitted change') : '',
      ahead || behind ? `${ahead} ahead, ${behind} behind` : '',
    ].filter(Boolean).join(' · ') + ' — check out or create',
  );

  function openBranches(e: MouseEvent): void {
    const anchor = e.currentTarget as HTMLElement;
    void import('../git/ideGitQuickMenu').then((m) => m.gitOpenBranchesMenu(path, anchor));
  }
</script>

{#if status?.branch}
  <button type="button" class="branch-btn" {title} aria-haspopup="menu" onclick={openBranches} data-testid="ide-status-branch">
    <Icon name="branch" size={13} />
    <span class="branch-name" dir="ltr">{status.branch}</span>
    {#if dirty > 0}<span class="branch-dirty" aria-hidden="true">*</span>{/if}
    {#if ahead > 0 || behind > 0}
      <span class="branch-sync" aria-hidden="true">{#if ahead > 0}↑{ahead}{/if}{#if behind > 0}↓{behind}{/if}</span>
    {/if}
    <Icon name="chevronDown" size={12} />
  </button>
{/if}

<style>
  .branch-btn {
    display: inline-flex; align-items: center; gap: var(--sp-2); min-inline-size: 0; max-inline-size: 200px;
    block-size: var(--chrome-control-h); padding-inline: var(--sp-4); border: 0; border-radius: var(--radius-s);
    background: transparent; color: var(--text-dim); font-size: var(--fs-s); cursor: pointer;
  }
  .branch-btn:hover { background: var(--hover); color: var(--text); }
  .branch-name { min-inline-size: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .branch-dirty { flex: none; color: var(--warning); font-weight: 600; }
  .branch-sync { flex: none; font-size: var(--fs-xs); font-variant-numeric: tabular-nums; }
  @media (max-width: 1024px) { .branch-btn { max-inline-size: 140px; } }
  @media (pointer: coarse) { .branch-btn { min-block-size: var(--hit-min); } }
</style>
