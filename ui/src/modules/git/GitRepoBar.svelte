<script lang="ts">
  // The open repository's own controls on the Git page's second row, on either
  // side of the view tabs (GitPage keeps those mounted): the branch button
  // before them, every verb as its own button after them. GitToolbar owns the
  // actions with their guards and confirmations; this asks it to run them.
  import type { RepoStatusResp } from '../../lib/api/types';
  import Icon from '../../lib/components/Icon.svelte';
  import type { GitNetVerb, GitToolbarHandle } from './gitToolbarHandle';

  interface Props {
    part: 'branch' | 'verbs';
    status: RepoStatusResp;
    toolbar: GitToolbarHandle;
    /** The verbs that stay on the row (Customize view). */
    pinned?: readonly string[];
    /** Icons alone: a narrow pane. */
    compact?: boolean;
    /** Fetch, Pull and Push keep their words; New branch, Stash and Pop don't. */
    tight?: boolean;
    onmanageremotes?: () => void;
  }
  let { part, status, toolbar, pinned = [], compact = false, tight = false, onmanageremotes }: Props = $props();

  const bar = $derived(toolbar.barState());
  const detached = $derived(status.branch === '(detached)');
  const clean = $derived(status.changes.length === 0);
  const iconsOnly = $derived(compact || tight);
  const quiet = $derived(iconsOnly ? 'icon-btn' : 'btn small ghost');
</script>

{#snippet verb(id: 'branch' | 'stash' | 'pop', icon: 'plus' | 'gitStash' | 'gitPop', text: string, name: string, title: string, disabled: boolean, run: () => void)}
  <button type="button" class="{quiet} rb-verb" data-verb={id} aria-busy={bar.running === id} aria-label={name} {title} {disabled} onclick={run}>
    {#if bar.running === id}<span class="spinner" style="--spinner-size: 12px" aria-hidden="true"></span>{:else}<Icon name={icon} size={14} />{/if}
    {#if !iconsOnly}<span>{text}</span>{/if}
  </button>
{/snippet}

{#snippet net(id: 'fetch' | 'pull' | 'push', icon: 'refresh' | 'gitPull' | 'gitPush', v: GitNetVerb, run: () => void, peek?: () => void)}
  <button
    type="button"
    class="btn small {id === 'push' && bar.pushFirst ? 'primary' : 'ghost'} rb-verb"
    class:auth-refused={id === 'fetch' && bar.refused}
    data-verb={id}
    aria-busy={bar.net === id}
    aria-label={compact ? `${v.label}${v.count ? ` ${v.count}` : ''}` : undefined}
    title={v.title}
    disabled={v.disabled}
    onclick={run}
    onpointerenter={peek}
    onfocus={peek}
  >
    {#if bar.net === id}<span class="spinner" style="--spinner-size: 12px" aria-hidden="true"></span>{:else}<Icon name={icon} size={14} />{/if}
    {#if !compact}<span>{v.label}</span>{/if}
    {#if v.count}<span class="num">{v.count}</span>{/if}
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
  {#if pinned.includes('fetch')}{@render net('fetch', 'refresh', bar.fetch, toolbar.fetch)}{/if}
  {#if pinned.includes('pull')}
    <span class="rb-split">
      {@render net('pull', 'gitPull', bar.pull, toolbar.pull)}
      <button type="button" class="icon-btn rb-caret" aria-haspopup="menu" aria-label="Pull options" title="Pull with merge, rebase or fast-forward only" disabled={bar.pull.disabled} onclick={toolbar.pullMenu}><Icon name="chevronDown" size={12} /></button>
    </span>
  {/if}
  {#if pinned.includes('push')}{@render net('push', 'gitPush', bar.push, toolbar.push, toolbar.peekPush)}{/if}
  {#if bar.net}
    <button type="button" class="{compact ? 'icon-btn' : 'btn small ghost'} rb-verb" data-testid="git-cancel-network" aria-label={compact ? 'Cancel' : undefined} title="Stop the running {bar.net}" onclick={toolbar.cancel}>{#if compact}<Icon name="x" size={14} />{:else}Cancel{/if}</button>
  {/if}
  {#if ['fetch', 'pull', 'push'].some((v) => pinned.includes(v)) && ['branch', 'stash', 'pop'].some((v) => pinned.includes(v))}<span class="rb-sep" aria-hidden="true"></span>{/if}
  {#if pinned.includes('branch')}
    {@render verb('branch', 'plus', 'Branch', 'New branch', `Create a branch from ${status.branch} and switch to it`, bar.busy, toolbar.newBranch)}
  {/if}
  {#if pinned.includes('stash')}
    {@render verb('stash', 'gitStash', bar.running === 'stash' ? 'Stashing…' : 'Stash', 'Stash',
      clean ? 'Nothing to stash — the working tree is clean' : 'Stash working changes (including untracked files)', bar.busy || clean, toolbar.stash)}
  {/if}
  {#if pinned.includes('pop')}
    {@render verb('pop', 'gitPop', bar.running === 'pop' ? 'Popping…' : 'Pop', 'Pop',
      bar.stashes ? 'Apply the newest stash and drop it' : 'There are no stashes', bar.busy || !bar.stashes, toolbar.pop)}
  {/if}
  {#if bar.stashes && (pinned.includes('stash') || pinned.includes('pop'))}
    <button type="button" class="{quiet} rb-stashes" aria-haspopup="menu" aria-label="Stashes" title="Pop, apply or drop a stash" disabled={bar.busy} onclick={toolbar.stashMenu}
    >{#if !iconsOnly}<span class="num">{bar.stashes}</span>{/if}<Icon name="chevronDown" size={12} /></button>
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
  .rb-verb.auth-refused { color: var(--warning); }
  .rb-split { display: inline-flex; flex: none; align-items: center; }
  .rb-caret { inline-size: 18px; min-inline-size: 18px; padding: 0; }
  .rb-sep { flex: none; inline-size: 1px; block-size: 16px; margin-inline: 4px; background: var(--separator); }
  .rb-stashes { flex: none; gap: 2px; padding-inline: 4px; }
  .num { font-variant-numeric: tabular-nums; }
  @media (pointer: coarse) {
    .switch-branch, .rb-hint, .rb-verb, .rb-caret, .rb-stashes { min-block-size: 44px; min-inline-size: 44px; }
  }
</style>
