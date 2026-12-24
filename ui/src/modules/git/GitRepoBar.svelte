<script lang="ts">
  // The open repository's own controls on the Git page's second row, on either
  // side of the view tabs (GitPage keeps those mounted): the branch button
  // before them, New branch and Stash after them. GitToolbar owns every action
  // with its guards and confirmations; this asks it to run them.
  import type { RepoStatusResp } from '../../lib/api/types';
  import Icon from '../../lib/components/Icon.svelte';
  import type { GitToolbarHandle } from './gitToolbarHandle';

  interface Props {
    part: 'branch' | 'verbs';
    status: RepoStatusResp;
    toolbar: GitToolbarHandle;
    /** Which of New branch / Stash / Pop stay on the row (Customize view). */
    pinned?: readonly string[];
    /** Icons alone: a narrow pane. */
    compact?: boolean;
    onmanageremotes?: () => void;
  }
  let { part, status, toolbar, pinned = [], compact = false, onmanageremotes }: Props = $props();

  const bar = $derived(toolbar.barState());
  const detached = $derived(status.branch === '(detached)');
  const clean = $derived(status.changes.length === 0);
  const quiet = $derived(compact ? 'icon-btn' : 'btn small ghost');
</script>

{#snippet verb(id: 'branch' | 'stash' | 'pop', icon: 'plus' | 'gitStash' | 'gitPop', text: string, title: string, disabled: boolean, run: () => void)}
  <button type="button" class="{quiet} rb-verb" data-verb={id} aria-busy={bar.running === id} aria-label={compact ? text : undefined} {title} {disabled} onclick={run}>
    {#if bar.running === id}<span class="spinner" style="--spinner-size: 12px" aria-hidden="true"></span>{:else}<Icon name={icon} size={14} />{/if}
    {#if !compact}<span>{text}</span>{/if}
  </button>
{/snippet}

{#if part === 'branch'}
  {#if detached}
    <button
      type="button"
      class="btn small rb-hint"
      data-testid="git-detached-hint"
      aria-haspopup="menu"
      disabled={bar.busy}
      onclick={(e) => toolbar.switchBranch(e.currentTarget, false)}
      title="HEAD is detached — choose or create a branch to enable Pull and Push"
    ><Icon name="branch" size={14} /><span>Detached HEAD · Choose branch…</span></button>
  {:else}
    <button
      type="button"
      class="btn small switch-branch"
      data-verb="switch"
      aria-haspopup="menu"
      aria-label="Switch branch, current branch {status.branch}"
      title="{status.branch}{status.upstream ? ` → ${status.upstream}` : ''}{bar.words ? ` · ${bar.words}` : ''}"
      disabled={bar.busy}
      onclick={(e) => toolbar.switchBranch(e.currentTarget, true)}
    ><Icon name="branch" size={14} /><bdi class="rb-branch">{status.branch}</bdi><Icon name="chevronDown" size={12} /></button>
  {/if}
  {#if !detached && bar.noRemote && onmanageremotes}
    <button
      type="button"
      class="btn small ghost rb-hint"
      data-testid="git-no-remote-hint"
      onclick={onmanageremotes}
      title="No remote configured — add a remote to enable Fetch, Pull and Push"
    >No remote · Manage remotes…</button>
  {/if}
{:else}
  {#if pinned.includes('branch')}
    {@render verb('branch', 'plus', 'New branch', `Create a branch from ${status.branch} and switch to it`, bar.busy, toolbar.newBranch)}
  {/if}
  {#if pinned.includes('stash')}
    {@render verb('stash', 'gitStash', bar.running === 'stash' ? 'Stashing…' : 'Stash',
      clean ? 'Nothing to stash — the working tree is clean' : 'Stash working changes (including untracked files)', bar.busy || clean, toolbar.stash)}
  {/if}
  {#if pinned.includes('pop')}
    {@render verb('pop', 'gitPop', bar.running === 'pop' ? 'Popping…' : 'Pop',
      bar.stashes ? 'Apply the newest stash and drop it' : 'There are no stashes', bar.busy || !bar.stashes, toolbar.pop)}
  {/if}
  {#if bar.stashes && (pinned.includes('stash') || pinned.includes('pop'))}
    <button type="button" class="{quiet} rb-stashes" aria-haspopup="menu" aria-label="Stashes" title="Pop, apply or drop a stash" disabled={bar.busy} onclick={toolbar.stashMenu}
    >{#if !compact}<span class="num">{bar.stashes}</span>{/if}<Icon name="chevronDown" size={12} /></button>
  {/if}
{/if}

<style>
  .switch-branch, .rb-hint { min-inline-size: 0; gap: 6px; }
  .switch-branch :global(svg:first-child) { flex: none; color: var(--accent-text); }
  .switch-branch :global(svg:last-child) { flex: none; color: var(--text-dim); }
  .rb-branch {
    min-inline-size: 0;
    max-inline-size: 240px;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    font-weight: 500;
  }
  .rb-hint { color: var(--warning); white-space: nowrap; }
  .rb-verb { flex: none; gap: 6px; white-space: nowrap; }
  .rb-stashes { flex: none; gap: 2px; padding-inline: 4px; }
  .num { font-variant-numeric: tabular-nums; }
  @media (pointer: coarse) {
    .switch-branch, .rb-hint, .rb-verb, .rb-stashes { min-block-size: 44px; min-inline-size: 44px; }
  }
</style>
