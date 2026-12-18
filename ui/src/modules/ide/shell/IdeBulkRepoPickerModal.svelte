<script lang="ts">
  import { isImeComposing } from '../../../lib/safeNum';
  // Multi-repo folder picker for creating Named Multi-Repo IDE Projects (e.g. 30+ Go or
  // Java microservices under `~`) or bulk-attaching sibling repositories in one step.
  import { onDestroy, untrack } from 'svelte';
  import { announceShown } from '../../../lib/announce.svelte';
  import { api } from '../../../lib/api/client';
  import Badge from '../../../lib/components/Badge.svelte';
  import Icon from '../../../lib/components/Icon.svelte';
  import LazyMount from '../../../lib/components/LazyMount.svelte';
  import LoadState from '../../../lib/components/LoadState.svelte';
  import Modal from '../../../lib/components/Modal.svelte';
  import { lazyComponent } from '../../../lib/lazy-component.svelte';
  import { loadErrorText } from '../../../lib/loadError';
  import { plural } from '../../../lib/plural';
  import { toasts } from '../../../lib/toast.svelte';
  import { scanFolderPages } from './scanFolderPages';
  import { ide, ideBasename, type IdeFsEntry, type IdeFsTreeResp } from '../ideStore.svelte';
  import { dedupeFsDirEntries, listingLanguages, repoLanguageLabels, type RepoTech } from './bulkRepoModel';

  const FolderPickerLazy = lazyComponent(() => import('../../../lib/components/FolderPicker.svelte'));

  interface Props {
    mode?: 'create' | 'attach';
    onclose?: () => void;
  }

  let { mode = 'attach', onclose = () => (ide.bulkRepoPickerMode = null) }: Props = $props();

  function closeModal(): void {
    if (ide.bulkRepoDraft !== draft) return;
    ide.bulkRepoPickerMode = null;
    onclose();
  }

  const draft = untrack(() => ide.bulkRepoDraft!);
  let resolvedParent = $state('');
  let parentOfParent = $state<string | null>(null);
  let childDirs = $state.raw<IdeFsEntry[]>([]);
  let techByPath = $state<Record<string, RepoTech[]>>({});
  let loading = $state(false);
  let loadErr = $state<string | null>(null);
  let parentField: HTMLInputElement;
  const directoryReady = $derived(!!resolvedParent && !draft.editingPath);
  // Keep rendering bounded even for a parent containing thousands of folders.
  const rowBatch = 200;
  let rowLimit = $state(rowBatch);
  const targetChanged = $derived(mode === 'attach' && (ide.target.kind !== 'local' ||
    ide.activeProjectId !== draft.projectId || ide.target.root !== draft.root));
  let browseOpen = $state(false);
  let scanAbort: AbortController | null = null;

  const selectedPaths = $derived(
    Object.entries(draft.selectedMap)
      .filter(([, on]) => on)
      .map(([p]) => p),
  );

  const filteredDirs = $derived.by(() => {
    const q = draft.filter.trim().toLowerCase();
    if (!q) return childDirs;
    return childDirs.filter((d) => {
      const techs = (techByPath[d.path] ?? []).join(' ');
      return d.name.toLowerCase().includes(q) || techs.includes(q);
    });
  });

  const goCount = $derived(childDirs.filter((d) => (techByPath[d.path] ?? []).includes('go')).length);
  const javaCount = $derived(childDirs.filter((d) => (techByPath[d.path] ?? []).includes('java')).length);

  $effect(() => {
    untrack(() => {
      if (!draft.editingPath) void loadDirectory(draft.parentInput, true);
    });
  });

  onDestroy(() => {
    scanAbort?.abort();
  });

  function computeParentDir(fullPath: string): string | null {
    const clean = fullPath.replace(/\/+$/, '');
    if (!clean || clean === '/' || clean === '~') return null;
    const slash = clean.lastIndexOf('/');
    if (slash < 0) return null;
    return slash === 0 ? '/' : clean.slice(0, slash);
  }

  async function loadDirectory(rawDir: string, initial = false): Promise<void> {
    const dir = rawDir.trim() || '~';
    draft.editingPath = false;
    if (!initial && dir !== resolvedParent) draft.filter = '';
    scanAbort?.abort();
    const ctl = new AbortController();
    resolvedParent = '';
    parentOfParent = null;
    scanAbort = ctl;
    loading = true;
    draft.parentInput = dir;
    rowLimit = rowBatch;
    childDirs = [];
    techByPath = {};
    loadErr = null;
    try {
      if (draft.allFolders) {
        await listFolders(dir, ctl.signal, true);
        return;
      }
      try {
        const apply = (result: { entries: IdeFsEntry[]; techByPath: Record<string, RepoTech[]> }) => {
          childDirs = result.entries;
          techByPath = result.techByPath;
        };
        const result = await scanFolderPages(dir, ctl.signal, setDirectory, apply);
        if (!ctl.signal.aborted && result) apply(result);
      } catch (scanErr) {
        const status = (scanErr as { status?: number } | null)?.status;
        if (ctl.signal.aborted || resolvedParent || (status !== 404 && status !== 405 && status !== 501)) throw scanErr;
        // Compatibility with daemons predating scan-repos.
        await listFolders(dir, ctl.signal, false);
      }
    } catch (e) {
      if (!ctl.signal.aborted) loadErr = loadErrorText(e);
    } finally {
      if (!ctl.signal.aborted) loading = false;
    }
  }

  function setDirectory(path: string): void {
    resolvedParent = path;
    // Resolving an alias such as /var can collapse a selection just before
    // paste. Use the real path for actions but leave the editor alone until blur.
    if (document.activeElement !== parentField) draft.parentInput = path;
    parentOfParent = computeParentDir(path);
  }

  // All folders uses the IDE filesystem directly, even if project discovery failed.
  async function listFolders(dir: string, signal: AbortSignal, includeHidden: boolean): Promise<void> {
    const entries: IdeFsEntry[] = [];
    let offset = 0;
    const q = new URLSearchParams({ kind: 'local', root: dir, show_hidden: String(includeHidden) });
    for (;;) {
      q.set('offset', String(offset));
      const page = await api.get<IdeFsTreeResp>(`/ide/fs/tree?${q}`, signal);
      if (signal.aborted) return;
      const path = page.path || page.root || dir;
      if (!offset) setDirectory(path);
      else if (resolvedParent !== path) throw new Error('The folder changed while listing. Try again.');
      offset += page.entries.length;
      // Skip ordinary files without losing their position in the raw listing.
      const dirs = page.entries.filter(e => e.kind === 'dir');
      if (!entries.length && dirs.length && (page.entries_truncated || page.truncated)) {
        childDirs = dedupeFsDirEntries(dirs, includeHidden);
      }
      entries.push(...dirs);
      if (!page.entries_truncated && !page.truncated) break;
      if (!page.entries.length) throw new Error('Folder listing stopped advancing. Try again.');
    }
    const dirs = dedupeFsDirEntries(entries, includeHidden);
    childDirs = dirs;
    if (!includeHidden) void detectChildRepoTechs(dirs.slice(0, 80), signal);
  }

  async function detectChildRepoTechs(dirs: IdeFsEntry[], signal: AbortSignal): Promise<void> {
    const queue = [...dirs];
    const concurrency = Math.min(6, queue.length);
    const workers = Array.from({ length: concurrency }, async () => {
      while (queue.length > 0 && !signal.aborted) {
        const entry = queue.shift();
        if (!entry) break;
        try {
          const q = new URLSearchParams({ kind: 'local', root: entry.path, show_hidden: 'false' }).toString();
          const sub = await api.get<IdeFsTreeResp>(`/ide/fs/tree?${q}`, signal);
          if (signal.aborted) return;
          const detected = listingLanguages(sub.entries);
          if (detected.length > 0) {
            techByPath = { ...techByPath, [entry.path]: detected };
          }
        } catch {
          // Unreadable child folder — skip silently.
        }
      }
    });
    await Promise.all(workers);
  }

  function onDirectoryInput() {
    draft.editingPath = true;
    // A pending response must never replace a path the user is still typing.
    scanAbort?.abort();
    loading = false;
    loadErr = null;
    resolvedParent = '';
    parentOfParent = null;
    childDirs = [];
    techByPath = {};
  }

  function toggleRepo(path: string, checked: boolean): void {
    const next = { ...draft.selectedMap };
    if (checked) next[path] = true;
    else delete next[path];
    draft.selectedMap = next;
    if (checked && !draft.primaryRoot) draft.primaryRoot = path;
    else if (!checked && draft.primaryRoot === path) {
      draft.primaryRoot = Object.keys(next)[0] ?? '';
    }
  }

  function selectByTech(tech: RepoTech): void {
    const next = { ...draft.selectedMap };
    let added = 0;
    for (let i = 0; i < childDirs.length; i++) {
      const p = childDirs[i].path;
      if ((techByPath[p] ?? []).includes(tech)) {
        if (!next[p]) added += 1;
        next[p] = true;
      }
    }
    draft.selectedMap = next;
    if (!draft.primaryRoot) draft.primaryRoot = Object.keys(next)[0] ?? '';
    if (mode === 'create' && !draft.projectName.trim()) {
      draft.projectName = tech === 'go' ? 'Go Microservices' : 'Java Services';
    }
    if (added === 0) toasts.info(`No ${tech === 'go' ? 'Go' : 'Maven / Gradle'} repos detected in this folder`);
  }

  function selectVisible(): void {
    const next = { ...draft.selectedMap };
    for (let i = 0; i < filteredDirs.length; i++) next[filteredDirs[i].path] = true;
    draft.selectedMap = next;
    if (!draft.primaryRoot) draft.primaryRoot = Object.keys(next)[0] ?? '';
  }

  function clearSelection(): void {
    draft.selectedMap = {};
    draft.primaryRoot = '';
  }

  async function handleConfirm(): Promise<void> {
    if (selectedPaths.length === 0) {
      toasts.info('Select at least one folder');
      return;
    }
    if (draft.saving || targetChanged) return;
    draft.saveIssue = '';
    draft.saving = true;
    try {
      if (mode === 'create') {
        const primary = draft.selectedMap[draft.primaryRoot] ? draft.primaryRoot : selectedPaths[0];
        const ordered = [primary, ...selectedPaths.filter((p) => p !== primary)];
        const fallbackName =
          ordered.length > 1
            ? `${ideBasename(primary)} + ${ordered.length - 1}`
            : ideBasename(primary) || 'IDE Project';
        const saved = await ide.saveNamedProject({
          name: draft.projectName.trim() || fallbackName,
          primary_root: primary,
          folders: ordered,
        });
        if (saved) {
          await ide.activateProject(saved.id);
          toasts.success(`Created project "${saved.name}"`, plural(ordered.length, 'folder'));
          closeModal();
        } else {
          draft.saveIssue = 'Couldn’t save this project. Check the selected folders and try again.';
        }
      } else {
        const added = await ide.attachProjectFolders(selectedPaths, { quiet: true });
        if (added === null) {
          draft.saveIssue = 'Couldn’t finish attaching folders. Check access and try again.';
          return;
        }
        toasts.success(added > 0 ? `Attached ${plural(added, 'repository', 'repositories')}` : 'Repositories already attached');
        closeModal();
      }
    } finally {
      draft.saving = false;
    }
  }
</script>

<Modal
  title={mode === 'create' ? 'New IDE project' : 'Add folders to project'}
  width={680}
  onclose={closeModal}
  dismissable={!draft.saving}
>
  <div class="bulk-body" data-testid="ide-bulk-repo-modal">
    {#if mode === 'create'}
      <div class="bulk-meta-grid">
        <div class="bulk-field">
          <label class="bulk-label" for="bulk-proj-name">Project name</label>
          <input
            id="bulk-proj-name"
            class="input"
            type="text"
            dir="auto"
            placeholder="Optional · defaults to the primary folder name"
            bind:value={draft.projectName}
            data-autofocus
            data-testid="ide-bulk-project-name"
          />
        </div>
      </div>
    {/if}

    <div class="bulk-parent-bar">
      <label class="bulk-label" for="bulk-parent-dir">Project folder or parent directory</label>
      <div class="bulk-parent-controls">
        <input
          id="bulk-parent-dir"
          class="input bulk-mono"
          type="text"
          dir="ltr"
          bind:this={parentField}
          bind:value={draft.parentInput}
          oninput={onDirectoryInput}
          onblur={() => { if (resolvedParent) draft.parentInput = resolvedParent; }}
          onkeydown={(e) => { if (e.key === 'Enter' && !isImeComposing(e)) { e.preventDefault(); void loadDirectory(draft.parentInput); } }}
          data-testid="ide-bulk-parent-input"
        />
        {#if parentOfParent}
          <button
            type="button"
            class="btn small ghost"
            title="Go to parent folder"
            onclick={() => parentOfParent && void loadDirectory(parentOfParent)}
          >
            <Icon name="arrowUp" size={12} />
            Up
          </button>
        {/if}
        <button type="button" class="btn small ghost" onclick={() => (browseOpen = true)}>
          <Icon name="folder" size={12} />
          Browse…
        </button>
        <button type="button" class="btn small" onclick={() => void loadDirectory(draft.parentInput)}>
          {draft.allFolders ? 'Refresh' : 'Scan'}
        </button>
      </div>
      <label class="bulk-check-lbl">
        <input type="checkbox" checked={draft.allFolders}
          onchange={(e) => { draft.allFolders = e.currentTarget.checked; void loadDirectory(draft.parentInput); }} />
        All folders (include hidden folders and skip detection)
      </label>
    </div>

    {#if directoryReady}
      <div class="bulk-row" class:is-checked={!!draft.selectedMap[resolvedParent]}>
        <label class="bulk-check-lbl" title={resolvedParent}>
          <input type="checkbox" data-testid="ide-bulk-current-folder" checked={!!draft.selectedMap[resolvedParent]}
            onchange={(e) => toggleRepo(resolvedParent, e.currentTarget.checked)} />
          <span class="bulk-repo-name">Use this folder · <bdi>{ideBasename(resolvedParent)}</bdi></span>
        </label>
        {#if mode === 'create' && draft.selectedMap[resolvedParent]}
          <button type="button" class="btn small ghost" aria-pressed={draft.primaryRoot === resolvedParent}
            onclick={() => (draft.primaryRoot = resolvedParent)}>{draft.primaryRoot === resolvedParent ? 'Primary' : 'Set primary'}</button>
        {/if}
      </div>
    {/if}

    <div class="bulk-Quick-bar" hidden={childDirs.length === 0}>
      <div class="bulk-search">
        <Icon name="search" size={13} />
        <input
          type="search"
          class="bulk-search-in"
          dir="ltr"
          aria-label="Filter child folders"
          placeholder="Filter subfolders…"
          bind:value={draft.filter}
          oninput={() => (rowLimit = rowBatch)}
          data-testid="ide-bulk-repo-filter"
        />
      </div>
      <div class="bulk-quick-btns">
        {#if goCount > 0 && !loading && !loadErr}
          <button
            type="button"
            class="btn small ghost"
            onclick={() => selectByTech('go')}
            data-testid="ide-bulk-select-go"
          >
            Select all Go repos ({goCount})
          </button>
        {/if}
        {#if javaCount > 0 && !loading && !loadErr}
          <button
            type="button"
            class="btn small ghost"
            onclick={() => selectByTech('java')}
            data-testid="ide-bulk-select-java"
          >
            Select all Maven/Gradle ({javaCount})
          </button>
        {/if}
        <button type="button" class="btn small ghost" disabled={loading || !!loadErr || !filteredDirs.length} onclick={selectVisible} data-testid="ide-bulk-select-visible">
          {loading ? 'Loading more folders…' : loadErr ? 'Incomplete list' : `Select all matches (${filteredDirs.length})`}
        </button>
        <button type="button" class="btn small ghost" onclick={clearSelection}>Clear</button>
      </div>
    </div>

    <div class="sr-only" aria-live="polite">
      {directoryReady && !loading && !loadErr ? `${plural(filteredDirs.length, 'subfolder')} found` : ''}
    </div>

    <div class="bulk-list" class:compact={!childDirs.length} role="group" aria-label="Subfolders" data-testid="ide-bulk-repo-list">
      <LoadState
        what="subfolders"
        variant="compact"
        {loading}
        error={loadErr}
        empty={childDirs.length === 0}
        onretry={() => void loadDirectory(draft.parentInput)}
      >
        {#snippet emptyView()}
          <div class="bulk-empty-msg">{directoryReady ? 'This folder has no subfolders.' : 'Choose a folder or enter a path and press Return.'}</div>
        {/snippet}
        {#if filteredDirs.length === 0}
          <div class="bulk-empty-msg">{loading ? 'Searching the remaining folders…' : loadErr ? 'No matches in the folders loaded so far.' : `No subfolders match “${draft.filter.trim()}”.`}</div>
        {:else}
          {#each filteredDirs.slice(0, rowLimit) as entry (entry.path)}
            {@const checked = Boolean(draft.selectedMap[entry.path])}
            {@const techs = techByPath[entry.path] ?? []}
            {@const isPrimary = mode === 'create' && checked && (draft.primaryRoot === entry.path || (!draft.selectedMap[draft.primaryRoot] && selectedPaths[0] === entry.path))}
            <div class="bulk-row" class:is-checked={checked} data-testid="ide-bulk-repo-row">
              <label class="bulk-check-lbl">
                <input
                  type="checkbox"
                  {checked}
                  onchange={(e) => toggleRepo(entry.path, (e.currentTarget as HTMLInputElement).checked)}
                />
                <Icon name="folder" size={14} />
                <span class="bulk-repo-name" dir="ltr">{entry.name}</span>
              </label>
              <div class="bulk-badges">
                {#each techs as tech (tech)}
                  <Badge tone="neutral" variant="outline"
                    label={tech === 'java' ? 'Maven/Gradle' : tech === 'node' ? 'Node/TS' : repoLanguageLabels[tech]} />
                {/each}
                {#if mode === 'create' && checked}
                  <button
                    type="button"
                    class="btn small ghost"
                    aria-pressed={isPrimary}
                    onclick={() => (draft.primaryRoot = entry.path)}
                    title="Use as primary project root"
                  >
                    {isPrimary ? 'Primary' : 'Set primary'}
                  </button>
                {/if}
              </div>
            </div>
          {/each}
          {#if filteredDirs.length > rowLimit}
            <button type="button" class="btn small ghost" onclick={() => (rowLimit += rowBatch)}>
              Show more ({rowLimit} of {filteredDirs.length})
            </button>
          {/if}
        {/if}
      </LoadState>
    </div>
    {#if targetChanged || draft.saveIssue}
      {@const text = targetChanged ? 'The active project changed. Reopen the picker in the intended project.' : draft.saveIssue}
      <div class="bulk-error" use:announceShown={{ text, assertive: true }}>{text}</div>
    {/if}
  </div>

  {#snippet footer()}
    <span class="bulk-summary">{plural(selectedPaths.length, 'folder')} selected</span>
    <div class="bulk-foot-btns">
      <button type="button" class="btn ghost" onclick={closeModal} disabled={draft.saving}>Cancel</button>
      <button
        type="button"
        class="btn primary"
        onclick={() => void handleConfirm()}
        disabled={draft.saving || targetChanged || selectedPaths.length === 0}
        data-testid="ide-bulk-confirm-btn"
      >
        {draft.saving
          ? 'Applying…'
          : mode === 'create'
            ? `Create project (${selectedPaths.length})`
            : `Attach ${plural(selectedPaths.length, 'folder')}`}
      </button>
    </div>
  {/snippet}
</Modal>

{#if browseOpen}
  <LazyMount
    lazy={FolderPickerLazy}
    what="folder picker"
    quiet
    props={{
      title: 'Choose a project folder or parent directory',
      start: resolvedParent || draft.parentInput,
      onpick: (p: string) => { browseOpen = false; if (p) void loadDirectory(p); },
      onclose: () => (browseOpen = false),
    }}
    onerror={() => (browseOpen = false)}
  />
{/if}

<style>
  .bulk-body { display: flex; flex-direction: column; gap: 12px; min-block-size: 0; }
  .bulk-meta-grid { display: flex; align-items: flex-end; gap: 16px; flex-wrap: wrap; }
  .bulk-field { flex: 1; min-inline-size: 220px; display: flex; flex-direction: column; gap: 4px; }
  .bulk-label { font-size: var(--fs-xs); font-weight: 600; color: var(--text-dim); }
  .bulk-parent-bar { display: flex; flex-direction: column; gap: 4px; }
  .bulk-parent-controls { display: flex; align-items: center; gap: 6px; flex-wrap: wrap; }
  .bulk-mono { flex: 1; min-inline-size: 200px; font-family: var(--font-mono); font-size: var(--fs-xs); }
  .bulk-Quick-bar[hidden] { display: none; }
  .bulk-Quick-bar { display: flex; flex-direction: column; gap: 6px; }
  .bulk-search {
    display: flex; align-items: center; gap: 8px; padding-block: 6px; padding-inline: 10px;
    border: 1px solid var(--control-border); border-radius: var(--radius-s); background: var(--surface-2); color: var(--text-dim);
  }
  .bulk-search:focus-within { border-color: var(--accent); box-shadow: 0 0 0 2px var(--accent-soft); }
  .bulk-search-in { flex: 1; min-inline-size: 0; border: 0; background: transparent; color: var(--text); font-size: var(--fs-s); outline: none; }
  .bulk-quick-btns { display: flex; align-items: center; gap: 6px; flex-wrap: wrap; }
  .bulk-list {
    flex: 1 1 240px; min-block-size: 220px; max-block-size: min(460px, 55dvh);
    overflow-y: auto; border: 1px solid var(--border);
    border-radius: var(--radius-s); background: var(--surface); padding: 4px;
  }
  .bulk-list.compact { flex: none; min-block-size: 0; }
  .sr-only {
    position: absolute; inline-size: 1px; block-size: 1px; padding: 0; margin: -1px;
    overflow: hidden; clip: rect(0, 0, 0, 0); white-space: nowrap; border: 0;
  }
  .bulk-error { font-size: var(--fs-s); color: var(--danger); }
  .bulk-empty-msg { padding: 14px 10px; font-size: var(--fs-xs); color: var(--text-dim); }
  .bulk-row {
    display: flex; align-items: center; justify-content: space-between; gap: 8px;
    min-block-size: 34px; margin-block-end: 2px;
    padding-block: 6px; padding-inline: 8px; border-radius: var(--radius-s); border: 1px solid transparent;
  }
  .bulk-row:hover { background: var(--hover); }
  .bulk-row.is-checked { background: var(--accent-faint); border-color: var(--accent-line); }
  .bulk-check-lbl { display: flex; align-items: center; gap: 8px; flex: 1; min-inline-size: 0; cursor: pointer; font-size: var(--fs-s); color: var(--text); }
  .bulk-repo-name { font-weight: 500; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .bulk-badges { display: flex; align-items: center; gap: 6px; flex-wrap: wrap; max-inline-size: 65%; justify-content: flex-end; }
  .bulk-summary { font-size: var(--fs-xs); color: var(--text-dim); margin-inline-end: auto; }
  .bulk-foot-btns { display: flex; align-items: center; gap: 8px; }
  @media (max-width: 640px) {
    .bulk-summary { display: none; }
    .bulk-row, .bulk-badges { flex-wrap: wrap; }
    .bulk-check-lbl { min-inline-size: min(140px, 100%); }
  }
</style>
