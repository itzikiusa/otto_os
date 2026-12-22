<script lang="ts" module>
  import type { FactoryReposResp } from '../../../lib/api/types';
  /** The last whole list per workspace: on screen at once while it is read again. */
  const held = new Map<string, FactoryReposResp>();
</script>

<script lang="ts">
  // Any repository: the ones of this workspace, of the person's other
  // workspaces, and every Git folder found on this Mac. The daemon searches
  // (name and path), so 200 repositories or 2,000 answer alike. Browse… takes
  // any folder, in Git or not. Nothing found: it says where it looked, and
  // another folder can be added to the search right here.
  import { onDestroy } from 'svelte';
  import FolderPicker from '../../../lib/components/LazyFolderPicker.svelte';
  import { api } from '../../../lib/api/client';
  import { listFactoryRepos, previewFactoryItem } from '../../../lib/api/factory';
  import type { FactoryRepo } from '../../../lib/api/types';
  import { typedPath } from '../../../lib/folderPath';
  import { shortenHomePath } from '../../../lib/homePath';
  import { latestOnly } from '../../../lib/latest';
  import { loadErrorText } from '../../../lib/loadError';
  import { toasts } from '../../../lib/toast.svelte';
  import { factorySettings } from '../factorySettings.svelte';
  import PickerButton from './PickerButton.svelte';
  import PickerPopover from './PickerPopover.svelte';
  import { choiceFor } from './newItem.svelte';
  import { folderName, guarded, reposMatching, repoRows, searchedIn, type PickerRow, type RepoChoice } from './pickerModel';
  import { checkPlace, type PlaceCheck } from './placeCheck';

  interface Props {
    workspaceId: string;
    value: RepoChoice | null;
    /** Where Browse… opens. */
    start?: string;
    disabled?: boolean;
    /** The id of what is wrong with the chosen one, shown under it. */
    describedby?: string;
    onchange: (v: RepoChoice) => void;
  }
  let { workspaceId, value, start = '', disabled = false, describedby, onchange }: Props = $props();

  let open = $state(false);
  let browsing = $state(false);
  let q = $state('');
  /** The daemon's last answer and what it was asked. */
  let resp = $state.raw<(FactoryReposResp & { q: string }) | null>(null);
  /** Choosing another folder to search. */
  let adding = $state(false);
  let loading = $state(false);
  let error = $state<string | null>(null);
  let button = $state<HTMLButtonElement>();
  /** The folder a typed path names, once it was looked at. */
  let place = $state.raw<PlaceCheck | null>(null);
  const loads = latestOnly();
  let timer: ReturnType<typeof setTimeout> | undefined;
  let again: ReturnType<typeof setTimeout> | undefined;
  onDestroy(() => {
    clearTimeout(timer);
    clearTimeout(again);
    loads.cancel();
  });

  const look = (path: string): Promise<PlaceCheck> => checkPlace(path, { get: (url) => api.get(url), preview: (req) => previewFactoryItem(workspaceId, req) });
  async function load(): Promise<void> {
    const t = loads.begin();
    clearTimeout(again);
    loading = true;
    error = null;
    try {
      const path = typedPath(q);
      if (path !== null) {
        const p = await look(path);
        // Its row in the list, when it is a repository the search knows.
        const r = p.usable ? await listFactoryRepos(workspaceId, { q: p.path, limit: 50 }, t.signal) : null;
        if (!t.current) return;
        place = p;
        if (r) resp = { ...r, q };
        return;
      }
      const words = q.trim();
      const r = await listFactoryRepos(workspaceId, { q: words }, t.signal);
      if (!t.current) return;
      resp = { ...r, q: words };
      if (!words) held.set(workspaceId, r);
      // Answered from what an earlier search found: the new one is still on its way.
      if (r.scanning && open) again = setTimeout(() => void load(), 1_000);
    } catch (e) {
      if (t.current) error = `Couldn’t load the repositories. ${loadErrorText(e)}`;
    } finally {
      if (t.current) loading = false;
    }
  }
  function toggle(): void {
    open = !open;
    if (!open) {
      clearTimeout(again);
      return;
    }
    q = '';
    place = null;
    void load();
  }
  /** Search `folder` too, then ask again for what was typed. */
  async function addFolder(folder: string): Promise<void> {
    adding = false;
    open = true;
    loading = true;
    try {
      await factorySettings.addRoot(workspaceId, folder);
      toasts.success(`Searching ${shortenHomePath(folder)} too`, 'Factory › Settings lists the folders that are searched.');
      held.delete(workspaceId);
      resp = null;
      await load();
    } catch (e) {
      loading = false;
      error = `Couldn’t add ${shortenHomePath(folder)} to the search. ${loadErrorText(e)}`;
    }
  }
  function search(next: string): void {
    q = next;
    place = null;
    loading = true;
    clearTimeout(timer);
    timer = setTimeout(() => void load(), 150);
  }
  function pick(r: FactoryRepo): void {
    open = false;
    onchange({ id: r.id, name: r.name, path: r.path, here: r.source === 'workspace' });
  }
  function use(path: string): void {
    open = false;
    browsing = false;
    onchange({ id: null, name: folderName(path), path, here: false });
    // A folder the search knows goes by its repository, so its branches can be listed.
    void choiceFor(workspaceId, path).then((r) => { if (r.id && value?.path === path && !value.id) onchange(r); });
  }
  function browse(): void {
    open = false;
    browsing = true;
  }
  const isPath = $derived(typedPath(q) !== null);
  /** The answer to these words, else what the last list holds of them. */
  const repos = $derived(resp && resp.q === q.trim() ? resp.repos : reposMatching((held.get(workspaceId) ?? resp)?.repos ?? [], q));
  const looking = $derived(loading || !!resp?.scanning);
  const rows = $derived.by((): PickerRow<FactoryRepo | string>[] => {
    if (!isPath) return repoRows(repos);
    if (!place?.usable) return [];
    const p = place;
    return [{ id: p.path, group: 'Use this folder', title: folderName(p.path), detail: shortenHomePath(p.path), path: true, icon: p.kind === 'git' || p.kind === 'inside' ? 'branch' : 'folder', value: p.path }];
  });
  const emptyText = $derived(
    place && !place.usable ? place.words
      : isPath ? 'Looking at this folder…'
      : `${q.trim() ? `No repository matches “${q.trim()}”.` : 'No repositories found.'}`,
  );
  const searched = $derived(searchedIn(resp?.roots ?? []));
  const unread = $derived(guarded(resp?.not_searched));
  const note = $derived(
    isPath ? (place?.usable ? place.words : null)
      : looking ? (rows.length || resp ? 'Still looking…' : null)
      : !resp || !rows.length ? null
      : resp.truncated ? `Showing the first ${resp.repos.length}. Type to narrow the list.`
      : resp.roots.length ? `Searched ${resp.roots.length === 1 ? shortenHomePath(resp.roots[0]) : `${resp.roots.length} folders on this Mac`}` : null,
  );
</script>

<div class="rp">
  <PickerButton bind:el={button} label="Repository" title={value?.name ?? 'Choose a repository'} detail={value ? shortenHomePath(value.path) : null} path icon="folder" placeholder={!value} {open} {disabled} {describedby} testid="factory-repo" onclick={toggle} />
  <button type="button" class="btn" {disabled} title="Choose any folder" data-testid="factory-repo-browse" onclick={browse}>Browse…</button>
</div>
{#if open && button}
  <PickerPopover
    anchor={button}
    label="Repositories"
    placeholder="Search by name, or paste a path"
    {rows}
    query={q}
    selectedId={value?.path}
    loading={looking}
    {error}
    onretry={() => void load()}
    {emptyText}
    {note}
    onquery={search}
    onpick={(r) => (typeof r.value === 'string' ? use(r.value) : pick(r.value))}
    onclose={() => { open = false; clearTimeout(again); }}
    testid="factory-repo-list"
  >
    {#snippet emptyMore()}
      {#if !isPath}
        {#if searched}<span data-testid="factory-repo-searched">{searched}</span>{/if}
        {#if unread}<span data-testid="factory-repo-guarded">{unread}</span>{/if}
        <button type="button" class="btn small" data-testid="factory-repo-add-folder" onclick={() => { open = false; adding = true; }}>Add a folder to search…</button>
        <span>You can also paste a repository’s path, or use Browse….</span>
      {/if}
    {/snippet}
    {#snippet footer()}
      <button type="button" class="btn small" onclick={browse}>Browse…</button>
    {/snippet}
  </PickerPopover>
{/if}
{#if adding}
  <FolderPicker title="Look for repositories in" {start} onpick={(p: string) => void addFolder(p)} onclose={() => (adding = false)} />
{/if}
{#if browsing}
  <FolderPicker
    title="Choose a repository or folder"
    start={value?.path ?? start}
    selectStart={!!value}
    inspect={look}
    onpick={use}
    onclose={() => (browsing = false)}
  />
{/if}

<style>
  .rp {
    display: flex;
    align-items: stretch;
    gap: var(--sp-4);
    min-inline-size: 0;
  }
  .rp :global(.btn) {
    flex: none;
    block-size: auto;
  }
</style>
