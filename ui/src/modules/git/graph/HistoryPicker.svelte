<script lang="ts">
  // History's jump: another branch's history, a worktree or another repository.
  // It never checks out here (the branch button above the views does that).
  // Search the graph snapshot on demand. Never fetch status or
  // enumerate files across all the user's repositories to populate a picker.
  import { tick } from 'svelte';
  import type { RefBranch, RefsResp, WorktreeInfo } from '../../../lib/api/types';
  import Icon from '../../../lib/components/Icon.svelte';
  import Modal from '../../../lib/components/Modal.svelte';
  import { git } from '../../../lib/stores/git.svelte';
  import { router } from '../../../lib/router.svelte';
  import { worktreeName } from '../gitopsPlan';
  import { normPath } from '../ref-menus';

  let { branch, head, onhead, busy, refs, worktrees, currentPath, onbranch, onworktree }: {
    branch: string;
    head: string | null;
    onhead: (sha: string) => void;
    busy: boolean;
    refs: RefsResp | null;
    worktrees: WorktreeInfo[];
    currentPath: string;
    onbranch: (b: RefBranch) => void;
    onworktree: (w: WorktreeInfo) => void;
  } = $props();

  let switching = $state(false);
  function onclose(): void {
    switching = false;
    query = '';
    active = 0;
    limit = 60;
    kind = 'All';
  }
  const kinds = ['All', 'Worktrees', 'Branches', 'Repositories'] as const;
  type Kind = typeof kinds[number];
  interface Choice {
    kind: Exclude<Kind, 'All'>;
    title: string;
    detail: string;
    path?: string;
    verb: string;
    run: () => void;
  }
  let query = $state('');
  let kind = $state<Kind>('All');
  let active = $state(0);
  let limit = $state(60);
  let rows = $state<HTMLDivElement>();
  let search = $state<HTMLInputElement>();
  const hits = $derived.by(() => {
    if (!switching) return [];
    const words = query.toLowerCase().trim().split(/\s+/).filter(Boolean);
    const found: Choice[] = [];
    function matches(text: string): boolean {
      if (!words.length) return true;
      const lower = text.toLowerCase();
      return words.every((word) => lower.includes(word));
    }
    if (kind === 'All' || kind === 'Worktrees') {
      for (const w of worktrees) {
        if (w.prunable || normPath(w.path) === currentPath || !matches(`${w.path} ${w.branch ?? ''} ${w.head}`)) continue;
        found.push({ kind: 'Worktrees', title: worktreeName(w), detail: w.branch || 'Detached HEAD', path: w.path,
          verb: 'Open worktree', run: () => onworktree(w) });
      }
    }
    if (kind === 'All' || kind === 'Repositories') {
      for (const repo of git.allRepos) {
        const branch = git.statusById[repo.id]?.branch ?? '';
        if (repo.id === git.activeRepoId || !matches(`${repo.name} ${repo.path} ${branch}`)) continue;
        found.push({ kind: 'Repositories', title: repo.name, detail: branch, path: repo.path, verb: 'Open repo', run: () => {
          git.openRepoTab(repo.id, 'graph');
          if (router.parts.length > 1) router.go('git');
        } });
      }
    }
    if (refs && (kind === 'All' || kind === 'Branches')) {
      for (const group of [refs.local, refs.remote]) {
        for (const b of group) {
          if (!matches(`${b.name} ${b.sha}`)) continue;
          found.push({ kind: 'Branches', title: b.name, detail: `${group === refs.local ? 'Local' : 'Remote'} · ${b.sha?.slice(0, 8) ?? ''}`,
            verb: 'Show history', run: () => onbranch(b) });
        }
      }
    }
    return found;
  });
  const visible = $derived(hits.slice(0, limit));
  function reset(): void {
    active = 0;
    limit = 60;
    if (rows) rows.scrollTop = 0;
    search?.focus();
  }
  function choose(item: Choice): void {
    onclose();
    item.run();
  }
  function key(e: KeyboardEvent): void {
    if (e.isComposing || !visible.length) return;
    if (e.key === 'Enter' && visible[active]) {
      e.preventDefault();
      choose(visible[active]);
    } else if (e.key === 'ArrowDown' || e.key === 'ArrowUp') {
      e.preventDefault();
      if (active === visible.length - 1 && e.key === 'ArrowDown' && hits.length > limit) limit += 60;
      active = (active + (e.key === 'ArrowDown' ? 1 : -1) + visible.length) % visible.length;
      void tick().then(() => rows?.children[active]?.scrollIntoView({ block: 'nearest' }));
    }
  }
</script>

<div class="history-toolbar">
<button type="button" class="history-target" title="Go to a branch, worktree or repository" aria-haspopup="dialog"
    disabled={busy} onclick={() => (switching = true)}>
  <Icon name="branch" size={14} />
  <bdi>{branch || 'Detached HEAD'}</bdi>
  <Icon name="search" size={12} />
</button>
{#if head}
  <button type="button" class="btn small ghost jump-head" title="Jump to the checked-out commit" aria-label="Jump to HEAD" onclick={() => head && onhead(head)}>
    <Icon name="commit" size={14} /> HEAD
  </button>
{/if}
</div>
{#if switching}
<Modal title="Go to a branch, worktree or repository" width={600} {onclose}>
  <div class="switcher">
    <input dir="auto" class="input" type="search" data-autofocus bind:this={search} bind:value={query} oninput={reset} onkeydown={key}
      role="combobox" aria-autocomplete="list" aria-expanded="true" aria-controls="git-jumps"
      aria-activedescendant={visible[active] ? `git-jump-${active}` : undefined}
      placeholder="Name, folder, branch or SHA" aria-label="Find a worktree, branch or repository" />
    <div class="kinds" role="group" aria-label="Show">
      {#each kinds as k}
        <button type="button" class="btn small ghost" aria-pressed={kind === k} onclick={() => { kind = k; reset(); }}>{k}</button>
      {/each}
    </div>
    <div class="matches" bind:this={rows} id="git-jumps" role="listbox" aria-label="Git destinations">
      {#each visible as item, i}
        <button type="button" role="option" tabindex="-1" id="git-jump-{i}" aria-selected={i === active} onclick={() => choose(item)}>
          <Icon name={item.kind === 'Branches' ? 'branch' : item.kind === 'Worktrees' ? 'worktree' : 'folder'} size={16} />
          <span class="copy">
            <span class="verb">{item.verb}</span>
            <bdi>{item.title}</bdi>
            {#if item.detail}<bdi class="detail">{item.detail}</bdi>{/if}
            {#if item.path}<bdi class="detail">{item.path}</bdi>{/if}
          </span>
        </button>
      {/each}
    </div>
    <span role="status" class:sr-only={visible.length > 0}>{visible.length ? `${hits.length} matches` : 'No matching destinations.'}</span>
    {#if hits.length > limit}
      <button type="button" class="btn small" onclick={() => (limit += 60)}>Show more ({hits.length - limit} remaining)</button>
    {/if}
  </div>
</Modal>
{/if}

<style>
  .history-toolbar {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: var(--sp-2);
    min-inline-size: 0;
    min-block-size: 44px;
    padding-inline: var(--sp-2);
    border-block-end: 1px solid var(--separator);
    background: var(--surface);
  }
  .jump-head { flex: none; font-variant-numeric: tabular-nums; }
  .history-target {
    display: flex;
    align-items: safe center;
    gap: 8px;
    max-inline-size: 100%;
    max-block-size: 20dvh;
    overflow-y: auto;
    min-inline-size: 0;
    border-radius: var(--radius-m);
    padding: 6px 8px;
    font-size: var(--fs-m);
    font-weight: 600;
    text-align: start;
    line-height: 1.4;
    background: transparent;
    color: var(--text);
    border: 0;
    cursor: pointer;
  }
  .history-target bdi { min-inline-size: 0; overflow-wrap: anywhere; white-space: normal; }
  .history-target:hover { background: var(--hover); }
  .history-target :global(svg) { color: var(--accent-text); flex-shrink: 0; }
  @media (pointer: coarse) { .jump-head, .history-target { min-block-size: 44px; } }

  .switcher, .copy { display: flex; flex-direction: column; min-inline-size: 0; gap: 8px; }
  .switcher { max-block-size: 68dvh; }
  .kinds { display: flex; gap: 4px; flex-wrap: wrap; }
  .matches { overflow-y: auto; min-block-size: 0; }
  .matches button {
    width: 100%; display: flex; gap: 10px; align-items: center; text-align: start;
    padding: 10px; background: transparent; border: none; border-radius: var(--radius-m);
    font: inherit; color: var(--text); cursor: pointer;
  }
  .matches button:hover { background: var(--hover); }
  .matches [aria-selected="true"], .kinds [aria-pressed="true"] { background: var(--sel-fill); box-shadow: var(--sel-edge); font-weight: 600; }
  .copy { gap: 2px; overflow-wrap: anywhere; font-weight: 600; white-space: normal; }
  .detail, .verb { color: var(--text-dim); font-size: var(--fs-s); font-weight: 400; }
  .verb { color: var(--accent-text); font-size: var(--fs-xs); font-weight: 500; }
  @media (pointer: coarse) { input, .kinds button { min-block-size: 44px; } input { font-size: 16px; } /* ui-guards: allow — iOS focus zoom */ }
</style>
