<script lang="ts">
  // Any repository: the ones of this workspace, of the person's other
  // workspaces, and every Git folder found on this Mac. The daemon searches
  // (name and path), so 200 repositories or 2,000 answer alike. Browse… takes
  // any folder, in Git or not.
  import { onDestroy } from 'svelte';
  import FolderPicker from '../../../lib/components/LazyFolderPicker.svelte';
  import { listFactoryRepos } from '../../../lib/api/factory';
  import type { FactoryRepo, FactoryReposResp } from '../../../lib/api/types';
  import { shortenHomePath } from '../../../lib/homePath';
  import { latestOnly } from '../../../lib/latest';
  import { loadErrorText } from '../../../lib/loadError';
  import PickerButton from './PickerButton.svelte';
  import PickerPopover from './PickerPopover.svelte';
  import { folderName, repoRows, type RepoChoice } from './pickerModel';

  interface Props {
    workspaceId: string;
    value: RepoChoice | null;
    /** Where Browse… opens. */
    start?: string;
    disabled?: boolean;
    onchange: (v: RepoChoice) => void;
  }
  let { workspaceId, value, start = '', disabled = false, onchange }: Props = $props();

  let open = $state(false);
  let browsing = $state(false);
  let q = $state('');
  let resp = $state.raw<FactoryReposResp | null>(null);
  let loading = $state(false);
  let error = $state<string | null>(null);
  let button = $state<HTMLButtonElement>();
  const loads = latestOnly();
  let timer: ReturnType<typeof setTimeout> | undefined;
  onDestroy(() => {
    clearTimeout(timer);
    loads.cancel();
  });

  async function load(): Promise<void> {
    const t = loads.begin();
    loading = true;
    error = null;
    try {
      const r = await listFactoryRepos(workspaceId, { q: q.trim() }, t.signal);
      if (t.current) resp = r;
    } catch (e) {
      if (t.current) error = `Couldn’t load the repositories. ${loadErrorText(e)}`;
    } finally {
      if (t.current) loading = false;
    }
  }
  function toggle(): void {
    open = !open;
    if (!open) return;
    q = '';
    void load();
  }
  function search(next: string): void {
    q = next;
    loading = true;
    clearTimeout(timer);
    timer = setTimeout(() => void load(), 150);
  }
  function pick(r: FactoryRepo): void {
    open = false;
    onchange({ id: r.id, name: r.name, path: r.path, here: r.source === 'workspace' });
  }
  function browse(): void {
    open = false;
    browsing = true;
  }
  const rows = $derived(repoRows(resp?.repos ?? []));
  const note = $derived(
    !resp ? null
      : resp.truncated ? `Showing the first ${resp.repos.length}. Type to narrow the list.`
      : resp.scanning ? 'Still looking on this Mac…'
      : resp.roots.length ? `Searched ${resp.roots.length === 1 ? shortenHomePath(resp.roots[0]) : `${resp.roots.length} folders on this Mac`}` : null,
  );
</script>

<div class="rp">
  <PickerButton bind:el={button} label="Repository" title={value?.name ?? 'Choose a repository'} detail={value ? shortenHomePath(value.path) : null} path icon="folder" placeholder={!value} {open} {disabled} testid="factory-repo" onclick={toggle} />
  <button type="button" class="btn" {disabled} title="Choose any folder" data-testid="factory-repo-browse" onclick={browse}>Browse…</button>
</div>
{#if open && button}
  <PickerPopover
    anchor={button}
    label="Repositories"
    placeholder="Search repositories by name or folder"
    {rows}
    query={q}
    selectedId={value?.path}
    {loading}
    {error}
    onretry={() => void load()}
    emptyText={q.trim() ? `No repository matches “${q.trim()}”. Browse… can open any folder.` : 'No repositories found. Browse… can open any folder.'}
    {note}
    onquery={search}
    onpick={(r) => pick(r.value)}
    onclose={() => (open = false)}
    testid="factory-repo-list"
  >
    {#snippet footer()}
      <button type="button" class="btn small" onclick={browse}>Browse…</button>
    {/snippet}
  </PickerPopover>
{/if}
{#if browsing}
  <FolderPicker
    title="Choose a repository or folder"
    start={value?.path ?? start}
    onpick={(path: string) => { browsing = false; const known = resp?.repos.find((r) => r.path === path); onchange({ id: known?.id ?? null, name: known?.name ?? folderName(path), path, here: known?.source === 'workspace' }); }}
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
