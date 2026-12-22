<script lang="ts">
  // The Git landing (no repository open): one list of repositories as inbox
  // rows (lib InboxRow) — the open ones first, each saying where it stands in
  // words ("Clean", "3 files changed · ↑2 not pushed"), the rest after. Only
  // the rows on screen ask for their status, and those stay live. A row opens the
  // repository; its ⋯ (and long-press) holds Pull requests, the hosting
  // account, Copy path and Remove (repoMenu.ts, shared with the tabs).
  import type { Repo } from '../../lib/api/types';
  import { ctxMenu } from '../../lib/contextmenu.svelte';
  import { changeCount, changeNoun, forgeLabel, stateWords } from '../../lib/gitNextStep';
  import { git } from '../../lib/stores/git.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import InboxRow from '../../lib/components/InboxRow.svelte';
  import InboxFold from '../../lib/components/InboxFold.svelte';
  import ProjectBadge from '../../lib/components/ProjectBadge.svelte';
  import { openRepoMenu } from './repoMenu';
  import { useRepoStatuses } from '../../lib/stores/repoStatuses.svelte';

  interface Props {
    onopen: (repoId: string, sub?: string) => void;
  }
  let { onopen }: Props = $props();

  let filter = $state('');
  const matches = (r: Repo, q: string): boolean =>
    r.name.toLowerCase().includes(q) || r.path.toLowerCase().includes(q) || (r.remote_url ?? '').toLowerCase().includes(q);
  const shown = $derived.by(() => {
    const q = filter.trim().toLowerCase();
    return q ? git.allRepos.filter((r) => matches(r, q)) : git.allRepos;
  });
  const openSet = $derived(new Set(git.openRepoIds));
  const openRows = $derived(shown.filter((r) => openSet.has(r.id)));
  const restRows = $derived(shown.filter((r) => !openSet.has(r.id)));

  let onScreen = $state.raw<ReadonlySet<string>>(new Set());
  const seen = new IntersectionObserver((entries) => {
    const next = new Set(onScreen);
    for (const e of entries) {
      const id = (e.target.parentElement as HTMLElement | null)?.dataset.repo;
      if (id) next[e.isIntersecting ? 'add' : 'delete'](id);
    }
    onScreen = next;
  });
  /** Watch the row inside this (box-less) wrapper. */
  function watchRow(node: HTMLElement): { destroy(): void } {
    const el = node.firstElementChild;
    if (el) seen.observe(el);
    return {
      destroy() {
        if (el) seen.unobserve(el);
        const id = node.dataset.repo;
        if (id && onScreen.has(id)) onScreen = new Set([...onScreen].filter((x) => x !== id));
      },
    };
  }
  $effect(() => () => seen.disconnect());
  // Open repositories first: they are what the page is about.
  useRepoStatuses(() => [...openRows, ...restRows].filter((r) => onScreen.has(r.id)).map((r) => r.id));

  /** The row's word, once its status is known (else none). */
  function wordOf(r: Repo): string | null {
    const s = git.statusById[r.id];
    if (!s) return null;
    const branch = s.branch === '(detached)' ? null : s.branch;
    return stateWords({ changes: changeCount(s), noun: changeNoun(s), ahead: s.ahead, behind: s.behind, upstream: s.upstream, branch });
  }

  function rowMenu(e: MouseEvent, r: Repo): void {
    e.preventDefault();
    const target = e.currentTarget as HTMLElement;
    openRepoMenu(r, onopen, (items) => {
      if (target?.isConnected) ctxMenu.showAt(target, items, { align: 'end' });
      else ctxMenu.show(e, items);
    });
  }
</script>

{#snippet row(r: Repo)}
  <div class="gl-row" data-repo={r.id} use:watchRow>
  <InboxRow
    title={r.name}
    word={wordOf(r)}
    onPage
    testid="git-repo-row"
    tip="Open {r.name}"
    onclick={() => onopen(r.id)}
    oncontextmenu={(e) => void rowMenu(e, r)}
  >
    {#snippet context()}
      <ProjectBadge name={r.name} />
      <span>{forgeLabel(r) ?? (r.remote_url ? 'Remote' : 'Local')}</span>
      {#if r.provider && !r.git_account_id}<span class="gl-warn" title="Pull requests need a linked account">· no account</span>{/if}
    {/snippet}
    {#snippet line3()}
      <span class="ellipsis mono" dir="ltr" title={r.path}>{r.path}</span>
    {/snippet}
    {#snippet actions()}
      <button type="button" class="icon-btn" aria-label="More for {r.name}" title="Pull requests, account, copy path, remove" onclick={(e) => void rowMenu(e, r)}>
        <Icon name="more" size={14} />
      </button>
    {/snippet}
  </InboxRow>
  </div>
{/snippet}

<div class="gl list-col">
  <div class="gl-search">
    <Icon name="search" size={13} />
    <input dir="ltr" class="gl-input" type="search" bind:value={filter} placeholder="Filter repositories by name, path or remote…" aria-label="Filter repositories" spellcheck="false"
      onkeydown={(e) => { if (e.key === 'Escape' && filter !== '') { e.stopPropagation(); filter = ''; } }} />
    {#if filter.trim() !== ''}<span class="gl-count dim">{shown.length} / {git.allRepos.length}</span>{/if}
  </div>
  {#if shown.length === 0}
    <p class="gl-empty dim">No repositories match “{filter.trim()}”.</p>
  {/if}
  {#if openRows.length > 0}
    <InboxFold label="Open">
      {#each openRows as r (r.id)}{@render row(r)}{/each}
    </InboxFold>
  {/if}
  {#if restRows.length > 0}
    <InboxFold label={openRows.length ? 'All repositories' : `Repositories · ${git.allRepos.length}`}>
      {#each restRows as r (r.id)}{@render row(r)}{/each}
    </InboxFold>
  {/if}
</div>

<style>
  .gl {
    display: flex;
    flex-direction: column;
    gap: var(--sp-3);
  }
  .gl-row {
    display: contents;
  }
  .gl-search {
    display: flex;
    align-items: center;
    gap: 8px;
    padding: 0 10px;
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    background: var(--surface-2);
    color: var(--text-dim);
  }
  .gl-search:focus-within {
    border-color: var(--accent-text);
  }
  .gl-input {
    flex: 1;
    min-width: 0;
    height: 36px;
    border: none;
    background: transparent;
    color: var(--text);
    font-size: var(--fs-m);
    outline: none;
  }
  .gl-count {
    font-size: var(--fs-s);
    white-space: nowrap;
  }
  .gl-empty {
    margin: 0;
    padding: 18px 4px;
    text-align: center;
    font-size: var(--fs-m);
  }
  .gl-warn {
    color: var(--warning);
  }
  @media (max-width: 1024px) {
    .gl-input {
      min-height: 44px;
      font-size: 16px; /* ui-guards: allow — 16px stops iOS zoom-on-focus */
    }
  }
</style>
