<script lang="ts">
  import type { ScratchMockup, ScratchComment } from '../../../lib/api/types';
  import Icon from '../../../lib/components/Icon.svelte';
  import { html, imageFile, leaf } from '../../../lib/scratches/mockupFiles';
  import { contents, parentFolder } from './mockupPaths';

  interface Props {
    item: ScratchMockup;
    entry: string;
    notes: ScratchComment[];
    onopen: (path: string) => void;
    onclose: () => void;
  }
  let { item, entry, notes, onopen, onclose }: Props = $props();

  let files = $state(false);
  let folder = $state('');
  let query = $state('');
  let search: HTMLInputElement;
  let results: HTMLElement;
  const hintId = $props.id();
  const searchHint = 'Enter opens the first match. Use the arrow keys to browse results.';
  const all = $derived([...item.pages, ...item.assets]);
  const listing = $derived(contents(all, folder, query));
  const perPage = $derived.by(() => {
    const counts: Record<string, number> = Object.create(null);
    for (const c of notes) if (!c.resolved) counts[c.entry] = (counts[c.entry] ?? 0) + 1;
    return counts;
  });
  const pages = $derived(item.pages.filter(p => p.toLowerCase().includes(query.trim().toLowerCase())));
  function switchMode(value: boolean) {
    query = '';
    files = value;
    folder = '';
  }

  // WebKit can skip buttons during Tab navigation. Let the search field
  // open the first match directly or move focus through a long result list.
  function navigate(e: KeyboardEvent) {
    if (e.isComposing || e.altKey || e.metaKey || e.ctrlKey || e.shiftKey) return;
    const from = e.currentTarget as HTMLElement;
    if (from === search && e.key === 'Enter' && query.trim()) {
      e.preventDefault();
      if (!e.repeat) results.querySelector('button')?.click();
      return;
    }
    if (e.key !== 'ArrowDown' && e.key !== 'ArrowUp') return;
    if (from === search && e.key === 'ArrowUp') return;
    e.preventDefault();
    const next = from === search ? results.firstElementChild
      : e.key === 'ArrowDown' ? from.nextElementSibling : from.previousElementSibling ?? search;
    if (next instanceof HTMLButtonElement || next instanceof HTMLInputElement) next.focus();
  }
</script>

<aside aria-label="Inside the ZIP" data-testid="mockup-outline">
  <div class="review-row">
    <Icon name="archive" size={16} />
    <strong title={item.path}>{leaf(item.path)}</strong>
    <button class="icon-btn" type="button" title="Hide files" aria-label="Hide files" onclick={onclose}><Icon name="x" size={14} /></button>
  </div>
  <div class="segmented">
    <button type="button" aria-pressed={!files} onclick={() => switchMode(false)}>Pages {item.pages.length}</button>
    <button type="button" aria-pressed={files} onclick={() => switchMode(true)}>Files {all.length}</button>
  </div>
  <input dir="auto" class="input" type="search" bind:this={search} bind:value={query} onkeydown={navigate}
    enterkeyhint="go" placeholder={files ? 'Search the ZIP…' : 'Find a page…'} aria-label="Find in mockup"
    aria-describedby={hintId} title={searchHint} />
  <span class="sr-only" id={hintId}>{searchHint}</span>
  {#if files && folder && !query.trim()}
    <button class="up" type="button" title={'Up from ' + folder} onclick={() => (folder = parentFolder(folder.slice(0, -1)))}>
      <Icon name="arrowUp" size={13} /><span dir="ltr">{folder}</span>
    </button>
  {/if}
  <nav bind:this={results} aria-label={files ? 'Files in this folder' : 'HTML pages'}>
    {#if files}
      {#each listing.folders as child (child)}
        <button type="button" class="entry" onkeydown={navigate} onclick={() => (folder = child)}>
          <Icon name="folder" size={16} /><span>{leaf(child.slice(0, -1))}</span><Icon name="chevronRight" size={12} />
        </button>
      {/each}
    {/if}
    {#each (files ? listing.items : pages) as path (path)}
      <button type="button" class="entry" aria-current={path === entry ? 'page' : undefined} title={path} onkeydown={navigate} onclick={() => onopen(path)}>
        <Icon name={html(path) ? 'code' : imageFile(path) ? 'image' : 'file'} size={16} />
        <span>
          <bdi>{leaf(path)}</bdi>
          {#if path.includes('/') && (!files || query.trim())}<small dir="ltr">{parentFolder(path)}</small>{/if}
        </span>
        {#if perPage[path]}<small aria-label={perPage[path] + ' open comments'}>{perPage[path]}</small>{/if}
      </button>
    {:else}
      {#if !files || !listing.folders.length}<p>No matching files.</p>{/if}
    {/each}
  </nav>
  <footer>One ZIP in Scratches{item.skipped ? ` · ${item.skipped} hidden or unsupported` : ''}</footer>
</aside>

<style>
  aside { display: flex; flex-direction: column; block-size: 100%; min-inline-size: 0; background: var(--surface); border-inline-end: 1px solid var(--border); padding: var(--sp-4); gap: var(--sp-4); }
  .review-row, .entry, .up { display: flex; gap: var(--sp-3); align-items: center; }
  .review-row { padding: var(--sp-2); }
  .segmented { display: flex; }
  .segmented button { flex: 1; }
  strong, .entry span, .up span { flex: 1; min-inline-size: 0; }
  strong, small, bdi { display: block; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  nav { min-block-size: 0; flex: 1; overflow: auto; }
  .entry, .up { color: var(--text); background: transparent; text-align: start; min-block-size: 34px; inline-size: 100%; border-radius: var(--radius-s); border: none; padding: var(--sp-3); }
  .up { color: var(--accent-text); overflow-wrap: anywhere; }
  .entry:hover, .up:hover { background: var(--hover); }
  .entry[aria-current] { background: var(--accent-soft); color: var(--accent-text); font-weight: 550; }
  small, footer, p { color: var(--text-dim); font-size: var(--fs-xs); }
  footer { padding: var(--sp-2); border-block-start: 1px solid var(--border); }
  @media (pointer: coarse) { .entry, .up, .segmented button, .review-row button { min-block-size: 42px; } }
</style>
