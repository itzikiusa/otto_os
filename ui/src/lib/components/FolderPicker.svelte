<script lang="ts">
  import { newId } from '../id';
  import { announceShown } from '../announce.svelte';
  // Daemon-side folder/file picker. Browses the directory tree on the machine that
  // runs ottod (the path the user picks is used as a session cwd / repo path,
  // so it must exist on the daemon host, not the client). Backed by GET
  // /fs/browse. `gitOnly` highlights git repos for the repo picker.
  // When `files` is true, files are shown and can be picked directly (for
  // identity-file selection etc.); directories still navigate on click.
  import { untrack, onDestroy, onMount, tick } from 'svelte';
  import Skeleton from './Skeleton.svelte';
  import Badge from './Badge.svelte';
  import { emptyHistory, settleFolder, historyTarget, folderCrumbs, emptyShortcuts, parseShortcuts, rememberFolder, toggleFavorite, parentFolder } from './folderNavigation';
  import { auth } from '../stores/auth.svelte';
  import { api, baseUrl } from '../api/client';
  import type { FsBrowse, FsEntry } from '../api/types';
  import Modal from './Modal.svelte';
  import Icon from './Icon.svelte';
  import VirtualList from './VirtualList.svelte';
  import { checkPath, pathProblem, typedPath, type PathCheck } from '../folderPath';
  import { shortenHomePath } from '../homePath';
  import { formatBrowseError, moveGrid, gridAction, type BrowseErrorMessage } from './folderGrid';

  interface Props {
    title?: string;
    start?: string;
    /** Only allow picking directories that are git repos (repo registration). */
    gitOnly?: boolean;
    /** When true, files are shown as selectable rows and the picker can return
     *  a file path. Directory navigation still works normally. Default false. */
    files?: boolean;
    /** `start` is what is chosen now: open the folder it lies in, with it selected. */
    selectStart?: boolean;
    /** What choosing a folder would mean, said beside "Use this folder". */
    inspect?: (path: string) => Promise<{ words: string; usable: boolean }>;
    onpick: (path: string) => void;
    onclose: () => void;
  }
  let { title = 'Choose Folder', start = '', gitOnly = false, files = false, selectStart = false, inspect, onpick, onclose }: Props = $props();

  let view: FsBrowse | null = $state.raw(null);
  let loading = $state(true);
  let error: BrowseErrorMessage | null = $state.raw(null);
  // Type-to-filter the current listing; "Show hidden" reveals dotfiles
  // (default off — dotfiles are hidden so the listing isn't cluttered).
  let filter = $state('');
  let filterElement: HTMLInputElement | undefined = $state();
  let retryElement: HTMLButtonElement | undefined = $state();
  let gridElement: HTMLDivElement | undefined = $state();
  let position = $state({ index: 0, action: 0 });
  let scrollVersion = $state(0);
  const gridId = `folder-grid-${newId()}`;
  let showHidden = $state(false);

  // A partial listing cannot answer "no matches". Keep the original page
  // for instant clearing and search that directory on the daemon instead.
  const search = $derived.by(() => view?.truncated && typedPath(filter, view.path) === null ? filter.trim() : '');
  let result = $state.raw<{ source: FsBrowse; search: string; listing?: FsBrowse; error?: BrowseErrorMessage } | null>(null);
  let retrySearch = $state(0);
  const current = $derived(result?.source === view && result?.search === search ? result : null);
  const listing = $derived(search ? current?.listing : view);
  $effect(() => {
    void retrySearch;
    const source = view;
    const query = search;
    const includeFiles = files;
    result = null;
    if (!source || !query || loading || error) return;
    const controller = new AbortController();
    const { signal } = controller;
    const timer = setTimeout(async () => {
      const params = new URLSearchParams({ path: source.path, name_filter: query });
      if (includeFiles) params.set('files', 'true');
      try {
        const listing = await api.get<FsBrowse>(`/fs/browse?${params}`, signal);
        if (!signal.aborted) result = { source, search: query, listing };
      } catch (e) {
        if (!signal.aborted) result = { source, search: query, error: formatBrowseError(e, false) };
      }
    }, 180);
    return () => { clearTimeout(timer); controller.abort(); };
  });

  // The entries actually rendered: dotfiles hidden unless `showHidden`, and
  // name-filtered (case-insensitive) by the filter box. The `..` up row is
  // rendered separately and always shown.
  const shown = $derived.by((): FsEntry[] => {
    const entries: FsEntry[] = listing?.entries ?? [];
    const q = filter.trim().toLowerCase();
    return entries.filter((e) => {
      if (!showHidden && e.name.startsWith('.')) return false;
      return q === '' || e.name.toLowerCase().includes(q);
    });
  });

  let history = $state(emptyHistory());
  let shortcuts = $state(emptyShortcuts());
  let storageKey = '';
  let crumbsElement: HTMLElement | undefined = $state();
  let requestSeq = 0;
  let requestController: AbortController | null = null;
  let lastAttempt = $state<{ path: string; index?: number }>({ path: '' });
  const backIndex = $derived(historyTarget(history, -1));
  const forwardIndex = $derived(historyTarget(history, 1));

  // ── A typed or pasted path ────────────────────────────────────────────
  // It is the target itself, listed here or not. Until it is known to be a
  // folder nothing is: never the folder that happened to be open before.
  const typed = $derived.by(() => typedPath(filter, view?.path));
  let checked = $state.raw<{ path: string; at: PathCheck } | null>(null);
  let recheck = $state(0);
  const found = $derived(typed !== null && checked?.path === typed ? checked.at : null);
  $effect(() => {
    void recheck;
    const path = typed;
    checked = null;
    if (path === null) return;
    let stale = false;
    const timer = setTimeout(() => void checkPath(path, (url) => api.get(url)).then((at) => { if (!stale) checked = { path, at }; }), 150);
    return () => { stale = true; clearTimeout(timer); };
  });
  const foundProblem = $derived(found ? (pathProblem(found) ?? (gitOnly && found.state === 'folder' && !found.git ? 'This folder is not a Git repository.' : null)) : null);

  /** The folder `start` named, selected in its parent's listing. */
  let chosen = $state<string | null>(null);
  const chosenHere = $derived(chosen !== null && shown.some((e) => e.path === chosen) ? chosen : null);
  /** What "Use this folder" takes, or null when there is nothing to take. */
  const target = $derived.by((): string | null => {
    if (typed !== null) return found?.state === 'folder' && !foundProblem ? found.path : null;
    if (!view || loading || error) return null;
    if (chosenHere) return chosenHere;
    return filter.trim() && !shown.length ? null : view.path;
  });
  const offers = $derived.by(() => !files && (!gitOnly || typed !== null || !!view?.is_git_repo));
  let verdict = $state.raw<{ path: string; words: string; usable: boolean } | null>(null);
  const said = $derived(target !== null && verdict?.path === target ? verdict : null);
  $effect(() => {
    const path = target;
    const ask = inspect;
    if (!ask || path === null) return;
    let stale = false;
    const timer = setTimeout(() => void ask(path).then((v) => { if (!stale) verdict = { path, ...v }; }, () => {}), 150);
    return () => { stale = true; clearTimeout(timer); };
  });
  function openTyped(): void {
    if (found?.state === 'folder') void load(found.path);
    else if (files && found?.state === 'file') pick(found.path);
  }
  /** Open `path`'s parent with it selected; `path` itself when that can't be done. */
  async function loadSelected(path: string): Promise<void> {
    const parent = parentFolder(path);
    if (parent === null) return load(path);
    await load(parent);
    if (lastAttempt.path !== parent) return;
    const name = folderName(path);
    const entry = view?.entries.find((e) => e.path === path) ?? view?.entries.find((e) => e.name === name);
    if (error || !entry) return load(path);
    if (name.startsWith('.')) showHidden = true;
    chosen = entry.path;
    await tick();
    position = { index: Math.max(0, shown.findIndex((e) => e.path === entry.path)), action: 0 };
    scrollVersion++;
  }

  async function load(path: string, index?: number): Promise<void> {
    chosen = null;
    const previousFilter = filter;
    const restoreFocus = !!gridElement && (document.activeElement === gridElement || gridElement.contains(document.activeElement));
    const parkedOn = restoreFocus ? (filterElement ?? null) : null;
    let userMovedFocus = false;
    const onFocusIn = (): void => { userMovedFocus = true; };
    const onFilterInput = (): void => { userMovedFocus = true; };
    if (restoreFocus) {
      filterElement?.focus();
      document.addEventListener('focusin', onFocusIn, true);
      filterElement?.addEventListener('input', onFilterInput);
    }
    requestController?.abort();
    const controller = new AbortController();
    requestController = controller;
    let timedOut = false;
    const timeout = setTimeout(() => { timedOut = true; controller.abort(); }, 12000);
    const seq = ++requestSeq;
    lastAttempt = { path, index };
    loading = true;
    error = null;
    try {
      let q = path ? `?path=${encodeURIComponent(path)}` : '';
      if (files) q = q ? `${q}&files=true` : '?files=true';
      const next = await api.get<FsBrowse>(`/fs/browse${q}`, controller.signal);
      if (seq !== requestSeq) return;
      view = next;
      updateShortcuts(current => rememberFolder(current, next.path));
      // The filter stays editable while browsing, including the initial load.
      if (filter === previousFilter) filter = '';
      history = settleFolder(history, next.path, index);
      await tick();
      if (seq === requestSeq && crumbsElement) crumbsElement.scrollLeft = crumbsElement.scrollWidth;
    } catch (e) {
      if (seq === requestSeq) error = formatBrowseError(e, timedOut);
    } finally {
      clearTimeout(timeout);
      if (restoreFocus) {
        document.removeEventListener('focusin', onFocusIn, true);
        filterElement?.removeEventListener('input', onFilterInput);
      }
      if (seq === requestSeq) {
        loading = false;
        if (requestController === controller) requestController = null;
        if (restoreFocus && !userMovedFocus) {
          await tick();
          const active = document.activeElement;
          const stillParked = active === parkedOn || active === document.body || active === null;
          if (seq === requestSeq && stillParked) (error ? retryElement : gridElement)?.focus();
        }
      }
    }
  }

  function disposeRequest() { requestSeq++; requestController?.abort(); requestController = null; }
  function closePicker() { disposeRequest(); onclose(); }
  function pick(path: string) { disposeRequest(); onpick(path); }
  function cellId(index: number, action: number) { return `${gridId}-${encodeURIComponent(shown[index]?.path ?? '')}-${action}`; }
  function activate(index: number, action: number) {
    const entry = shown[index]; if (!entry) return;
    const intent = gridAction(entry, action, gitOnly);
    if (intent === 'open') void load(entry.path);
    else if (intent === 'pick') pick(entry.path);
  }
  function gridKey(event: KeyboardEvent) {
    if (event.altKey || event.ctrlKey || event.metaKey || shown.length === 0) return;
    if (event.key === 'Enter' || event.key === ' ') { event.preventDefault(); event.stopPropagation(); activate(position.index, position.action); return; }
    const rtl = typeof document !== 'undefined' && document.documentElement.dir === 'rtl';
    const next = moveGrid(position, event.key, shown.length, Math.max(1, Math.floor((gridElement?.clientHeight ?? 288) / 32)), rtl);
    if (!next) return;
    event.preventDefault(); event.stopPropagation();
    if (!gridAction(shown[next.index], next.action, gitOnly)) next.action = 0;
    position = next; scrollVersion++;
    if (chosen) chosen = shown[next.index].is_dir ? shown[next.index].path : null;
  }
  $effect(() => {
    void filter; void showHidden; void view?.path;
    untrack(() => { position = { index: 0, action: 0 }; scrollVersion++; });
  });

  function updateShortcuts(update: (current: ReturnType<typeof emptyShortcuts>) => ReturnType<typeof emptyShortcuts>) {
    // Merge against storage at mutation time: another window may have pinned a
    // folder since this picker opened. Navigating must never overwrite that pin.
    let latest = shortcuts;
    try { latest = parseShortcuts(localStorage.getItem(storageKey)); } catch { /* Memory-only fallback. */ }
    shortcuts = update(latest);
    try {
      localStorage.setItem(storageKey, JSON.stringify(shortcuts));
      window.dispatchEvent(new CustomEvent('otto:folder-shortcuts', { detail: storageKey }));
    } catch { /* Private browsing may disable storage. */ }
  }

  function setFavorite(path: string, wanted: boolean) {
    // The button expresses an intent from this window. A concurrent update
    // may have already applied it by the time we read the shared list.
    updateShortcuts(current => current.favorites.includes(path) === wanted ? current : toggleFavorite(current, path));
  }

  function favoriteCurrent() {
    if (!view || loading || error) return;
    const path = view.path;
    setFavorite(path, !shortcuts.favorites.includes(path));
  }

  onMount(() => {
    const refresh = () => {
      try { shortcuts = parseShortcuts(localStorage.getItem(storageKey)); } catch { /* Keep in-memory choices. */ }
    };
    const stored = (event: StorageEvent) => { if (event.key === storageKey || event.key === null) refresh(); };
    const local = (event: Event) => { if ((event as CustomEvent).detail === storageKey) refresh(); };
    window.addEventListener('storage', stored);
    window.addEventListener('otto:folder-shortcuts', local);
    return () => {
      window.removeEventListener('storage', stored);
      window.removeEventListener('otto:folder-shortcuts', local);
    };
  });

  // WebKit fires pointerenter when virtual rows scroll under a stationary
  // mouse. Only intentional movement should replace the keyboard selection.
  let lastX = -1, lastY = -1;
  function hoverFolder(event: PointerEvent, index: number) {
    if (event.pointerType !== 'mouse' || (event.clientX === lastX && event.clientY === lastY)) return;
    lastX = event.clientX;
    lastY = event.clientY;
    if (position.index !== index || position.action !== 0) position = { index, action: 0 };
  }

  function folderName(path: string) { return path.split('/').filter(Boolean).at(-1) ?? '/'; }

  function traverse(index: number | null) {
    if (index !== null) void load(history.paths[index], index);
  }

  $effect(() => {
    const initial = start;
    const key = `otto_folder_shortcuts:${baseUrl()}:${auth.me?.id ?? 'anonymous'}`;
    void files;
    untrack(() => {
      storageKey = key;
      try { shortcuts = parseShortcuts(localStorage.getItem(key)); } catch { shortcuts = emptyShortcuts(); }
      history = emptyHistory();
      view = null;
      void (selectStart && initial ? loadSelected(initial) : load(initial));
    });
  });
  onDestroy(disposeRequest);
</script>

<Modal {title} onclose={closePicker} width={620}>
  <div class="navigation" aria-label="Folder navigation">
    <button type="button" class="btn" disabled={loading || backIndex === null} onclick={() => traverse(backIndex)}>Back</button>
    <button type="button" class="btn" disabled={loading || forwardIndex === null} onclick={() => traverse(forwardIndex)}>Forward</button>
    <button type="button" class="btn" disabled={loading || !view?.parent} onclick={() => view?.parent && load(view.parent)}>Up</button>
    <button type="button" class="btn favorite-action" disabled={!view || loading || !!error} onclick={favoriteCurrent}>
      {view && shortcuts.favorites.includes(view.path) ? 'Remove favorite' : 'Add favorite'}
    </button>
  </div>
  {#if view}
    {#if error || loading}<div class="dim last-opened">Last opened folder</div>{/if}
    <nav bind:this={crumbsElement} class="crumb mono" dir="ltr" aria-label="Folder path" data-path={view.path}>
      {#each folderCrumbs(view.path) as part, i (part.path)}
        {#if i > 1}<span aria-hidden="true">/</span>{/if}
        <button type="button" title={part.path} aria-current={part.path === view.path ? 'location' : undefined}
          disabled={loading} onclick={() => load(part.path)}>{part.label}</button>
      {/each}
    </nav>
  {/if}

  <div class="pick-tools">
    <input dir="ltr" class="input filter-input" placeholder="Filter, or paste a path" aria-label="Filter folders" bind:this={filterElement} bind:value={filter} onkeydown={(e) => { if (e.key === 'Enter' && !e.isComposing && e.keyCode !== 229) { e.preventDefault(); if (typed !== null) openTyped(); } }} data-autofocus />
    <label class="hidden-toggle" title="Show dotfiles (names starting with .)">
      <input type="checkbox" bind:checked={showHidden} />
      Show hidden
    </label>
  </div>

  <div class="pick-content">
    <aside class="shortcuts" aria-label="Quick navigation">
      <section aria-label="Favorites">
        <h4>Favorites</h4>
        <div class="shortcut-list">
          {#each shortcuts.favorites as path (path)}
            <div class="favorite-row">
              <button type="button" title={path} disabled={loading} class:current={path === view?.path} onclick={() => load(path)}>{folderName(path)}</button>
              <button type="button" class="remove-favorite" aria-label={`Remove ${folderName(path)} from favorites`} title="Remove favorite"
                onclick={() => setFavorite(path, false)}><Icon name="x" size={12} /></button>
            </div>
          {:else}<p class="dim">Save a folder with Add favorite.</p>{/each}
        </div>
      </section>
      <section aria-label="Recents">
        <h4>Recents</h4>
        <div class="shortcut-list">
          {#each shortcuts.recents as path (path)}
            <button type="button" title={path} disabled={loading} class:current={path === view?.path} onclick={() => load(path)}>{folderName(path)}</button>
          {:else}<p class="dim">Folders you open appear here.</p>{/each}
        </div>
      </section>
    </aside>
  <div class="browser">
    {#if typed !== null}
      <div class="typed" data-testid="folder-typed">
        <div class="typed-path mono" dir="ltr"><Icon name={found?.state === 'folder' && found.git ? 'branch' : found?.state === 'file' ? 'file' : 'folder'} size={14} /><span>{shortenHomePath(found?.state === 'folder' ? found.path : typed)}</span></div>
        {#if !found}
          <p class="dim">Checking…</p>
        {:else if foundProblem && !(files && found.state === 'file')}
          <p class="err" use:announceShown={{ text: foundProblem, assertive: true }}>{foundProblem}</p>
          {#if found.state === 'failed'}<button type="button" class="btn" onclick={() => recheck++}>Retry</button>{/if}
        {:else}
          <button type="button" class="btn" onclick={openTyped}>{found.state === 'file' ? 'Use this file' : 'Show what is in it'}</button>
        {/if}
      </div>
    {:else if loading}
      <div class="pad"><Skeleton rows={4} height={28} label="folders" /></div>
    {:else if error}
      <div class="err-pane">
        <div class="err-scroll pad" role="alert">
          <div class="err">Couldn’t open <code data-testid="attempted-folder">{lastAttempt.path || '~'}</code></div>
          <div class="err-summary">{error.summary}</div>
          {#if error.detail}
            <details class="err-raw">
              <summary>Technical details</summary>
              <code class="err-code">{error.detail}</code>
            </details>
          {/if}
        </div>
        <div class="err-actions">
          {#if view}<button type="button" class="btn" onclick={() => view && load(view.path)}>Return to last opened folder</button>{/if}
          <button type="button" class="btn" bind:this={retryElement} onclick={() => load(lastAttempt.path, lastAttempt.index)}>Retry</button>
        </div>
      </div>
    {:else if view}
      {#if listing?.truncated}
        {@const notice = `Showing the first ${listing.entries.length.toLocaleString()} results. Type a more specific name to search the whole folder.`}
        <div class="dim pad" use:announceShown={notice}>{notice}</div>
      {:else if listing && listing.truncated === undefined && listing.entries.length === 5000}
        {@const notice = 'This folder may be incomplete. The filter only searches the listed items.'}
        <div class="dim pad" use:announceShown={notice}>{notice}</div>
      {/if}
      {#if view.parent !== null}
        <button type="button" class="row" onclick={() => load(view!.parent!)}>
          <Icon name="folder" size={14} />
          <span class="grow">..</span>
          <span class="dim">up</span>
        </button>
      {/if}
      {#if shown.length > 0}
        <div class="folder-grid" bind:this={gridElement} role="grid" tabindex="0"
          aria-label="Folder entries. Arrow keys choose a row and Open or Use; Enter activates."
          aria-rowcount={shown.length} aria-colcount={2}
          aria-activedescendant={cellId(position.index, position.action)} onkeydown={gridKey}>
          <VirtualList items={shown} estimateHeight={32} pinnedIndex={position.index}
            scrollIndex={position.index} {scrollVersion} tabindex={-1} key={entry => entry.path} class="picker-rows">
            {#snippet row(e: FsEntry, index: number)}
              <div class="row-wrap" class:chosen={e.path === chosenHere} role="row" aria-rowindex={index + 1}>
                <div class="entry-cell" role="gridcell" id={cellId(index, 0)} aria-colindex={1} aria-selected={position.index === index && position.action === 0}>
                  <button type="button" class="row" class:file-row={!e.is_dir} tabindex="-1" title={e.path}
                    onpointermove={(event) => hoverFolder(event, index)}
                    onclick={() => activate(index, 0)}>
                    <Icon name={e.is_dir ? (e.is_git_repo ? 'branch' : 'folder') : 'file'} size={14} />
                    <span class="grow ellipsis">{e.name}</span>
                    {#if e.is_git_repo}<Badge tone="accent" label="Git" />{/if}
                    {#if !e.is_dir}<span class="dim use-file">select</span>{/if}
                  </button>
                </div>
                {#if gridAction(e, 1, gitOnly)}
                  <div role="gridcell" id={cellId(index, 1)} aria-colindex={2} aria-selected={position.index === index && position.action === 1}>
                    <button type="button" class="use" tabindex="-1" title={`Use ${e.name}`} onclick={() => activate(index, 1)}>Use</button>
                  </div>
                {/if}
              </div>
            {/snippet}
          </VirtualList>
        </div>
        {#if shown[position.index]}
          <div class="selected-name mono" title={shown[position.index].path}>
            {shown[position.index].name}
          </div>
        {/if}
      {/if}
      {#if current?.error}
        <div class="pad" use:announceShown={{ text: current.error.summary, assertive: true }}>
          <span class="err">{current.error.summary}</span>
          <button type="button" class="btn" onclick={() => retrySearch++}>Retry</button>
        </div>
      {:else if search && !listing}
        <div class="dim pad" use:announceShown={'Searching folder…'}>Searching folder…</div>
      {:else if shown.length === 0}
        <div class="dim pad">
          {#if !search && view.entries.length === 0}
            {files ? 'No items here.' : 'No subfolders here.'}
          {:else}
            No matches.
          {/if}
        </div>
      {/if}
    {/if}
  </div>

  </div>
  {#if said?.words}<p class="verdict" class:refused={!said.usable} use:announceShown={said.words} data-testid="folder-verdict">{said.words}</p>{/if}

  {#snippet footer()}
    {#if offers && target}<span class="target mono" dir="rtl" title={target} data-testid="folder-target"><bdi dir="ltr">{shortenHomePath(target)}</bdi></span>{/if}
    <button type="button" class="btn" onclick={closePicker}>Cancel</button>
    <!-- Always selectable when picking a plain folder; in gitOnly mode, selectable
         once you've navigated INTO a git repo (so you're not forced to pick it
         from the parent listing). -->
    {#if offers}
      <button type="button" class="btn primary" disabled={target === null || said?.usable === false} onclick={() => target !== null && pick(target)}>
        {gitOnly ? 'Use this repository' : 'Use this folder'}
      </button>
    {/if}
  {/snippet}
</Modal>

<style>
  .navigation {
    display: flex;
    gap: 6px;
    flex-wrap: wrap;
    margin-bottom: 8px;
  }
  .favorite-action { margin-inline-start: auto; }
  .pick-content { display: flex; gap: 10px; min-width: 0; }
  .shortcuts { flex: 0 0 145px; min-width: 0; }
  .shortcuts h4 { font-size: var(--fs-xs); color: var(--text-dim); margin: 6px; }
  .shortcuts section + section { margin-top: 10px; }
  .shortcut-list { max-height: 130px; overflow-y: auto; }
  .shortcut-list p { font-size: var(--fs-xs); margin: 6px; }
  .shortcut-list button {
    display: block; width: 100%; padding: 4px 6px; border: 0;
    border-radius: var(--radius-s); background: transparent; color: var(--text);
    text-align: start; font-size: var(--fs-s); cursor: pointer;
    overflow: hidden; text-overflow: ellipsis; white-space: nowrap;
  }
  .favorite-row { display: flex; align-items: center; min-width: 0; }
  .favorite-row > button:first-child { flex: 1; min-width: 0; }
  .shortcut-list .remove-favorite { width: 24px; flex: 0 0 24px; display: grid; place-items: center; color: var(--text-dim); }
  .shortcut-list button:hover, .shortcut-list button.current { background: var(--hover); }
  @media (max-width: 640px) {
    .pick-content { flex-direction: column; }
    .shortcuts { flex: none; display: grid; grid-template-columns: 1fr 1fr; gap: 10px; }
    .shortcuts section { min-width: 0; }
    .shortcuts section + section { margin-top: 0; }
    .shortcut-list { max-height: 85px; }
    .pick-content .browser { flex: none; height: 240px; }
  }
  .navigation .btn { padding: 4px 10px; }
  .crumb {
    display: flex;
    align-items: center;
    gap: 4px;
    font-size: var(--fs-s);
    color: var(--text-dim);
    padding: 2px 2px 12px;
    overflow-x: auto;
    white-space: nowrap;
  }
  .crumb button {
    flex-shrink: 0;
    font: inherit;
    color: inherit;
    border: none;
    border-radius: var(--radius-s);
    background: transparent;
    padding: 4px;
    cursor: pointer;
  }
  .crumb button:hover { background: var(--hover); color: var(--text); }
  .crumb button[aria-current] { color: var(--text); }
  .pick-tools {
    display: flex;
    align-items: center;
    gap: 12px;
    margin-bottom: 8px;
  }
  .filter-input {
    flex: 1;
    min-width: 0;
  }
  .hidden-toggle {
    display: flex;
    align-items: center;
    gap: 6px;
    flex-shrink: 0;
    font-size: var(--fs-s);
    color: var(--text-dim);
    cursor: pointer;
    white-space: nowrap;
  }
  .hidden-toggle input {
    cursor: pointer;
  }
  .browser {
    flex: 1;
    min-width: 0;
    height: 320px;
    display: flex;
    flex-direction: column;
    overflow: hidden;
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    background: var(--surface-2);
  }
  .folder-grid { flex: 1; min-height: 0; outline-offset: -2px; }
  .folder-grid :global(.picker-rows) { height: 100%; }
  .entry-cell { flex: 1; min-width: 0; }
  .entry-cell .row { width: 100%; height: 32px; }
  .folder-grid:focus-within [aria-selected="true"] { background: var(--surface); outline: 1px solid var(--accent-text); outline-offset: -1px; }
  .browser > .row { flex: none; height: 32px; }
  .row-wrap {
    height: 32px;
    display: flex;
    align-items: center;
  }
  .row {
    flex: 1;
    display: flex;
    align-items: center;
    gap: 8px;
    padding: 8px 12px;
    border: none;
    background: transparent;
    color: var(--text);
    font-size: var(--fs-m);
    cursor: pointer;
    text-align: start;
    min-width: 0;
  }
  .row-wrap:not(.chosen) .row:hover {
    background: var(--surface);
  }
  .file-row {
    color: var(--text-dim);
  }
  .file-row:hover {
    color: var(--text);
    background: var(--accent-faint);
  }
  .use-file {
    font-size: var(--fs-xs);
    flex-shrink: 0;
    margin-inline-end: 4px;
  }
  .use {
    flex-shrink: 0;
    margin-inline-end: 8px;
    padding: 4px 12px;
    font-size: var(--fs-xs);
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    background: var(--surface);
    color: var(--text);
    cursor: pointer;
  }
  .use:hover {
    border-color: var(--accent);
    color: var(--accent-text);
  }
  .row-wrap.chosen {
    background: var(--accent-soft);
  }
  .typed {
    display: flex;
    flex-direction: column;
    align-items: flex-start;
    gap: var(--sp-4);
    padding: var(--sp-6);
    overflow-y: auto;
    font-size: var(--fs-m);
  }
  .typed p {
    margin: 0;
  }
  .typed-path {
    display: flex;
    align-items: baseline;
    gap: var(--sp-4);
    overflow-wrap: anywhere;
  }
  .typed-path :global(svg) {
    flex: none;
    align-self: center;
  }
  .verdict {
    margin: var(--sp-4) 0 0;
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  .verdict.refused {
    color: var(--danger);
  }
  /* The end of a long path tells folders apart: the … falls on its start. */
  .target {
    flex: 1 1 0;
    align-self: center;
    min-inline-size: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    text-align: end;
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  .pad {
    padding: 16px;
    font-size: var(--fs-s);
  }
  .last-opened { font-size: var(--fs-xs); margin-bottom: 4px; }
  .err-pane { display: flex; flex-direction: column; flex: 1; min-height: 0; }
  .err-scroll { flex: 1; min-height: 0; overflow-y: auto; display: flex; flex-direction: column; gap: 6px; }
  .err { overflow-wrap: anywhere; color: var(--danger); }
  .err-summary { overflow-wrap: anywhere; color: var(--text); }
  .err-raw { font-size: var(--fs-xs); color: var(--text-dim); }
  .err-raw summary { cursor: pointer; }
  .err-code { display: block; margin-top: 4px; overflow-wrap: anywhere; color: var(--text-dim); }
  .err-actions { flex: none; display: flex; flex-wrap: wrap; gap: 8px; padding: 10px 14px; border-block-start: 1px solid var(--border); background: var(--surface); }
  .selected-name { flex: none; padding: 4px 10px; border-block-start: 1px solid var(--border); background: var(--surface); font-size: var(--fs-xs); color: var(--text-dim); overflow-wrap: anywhere; }
</style>
