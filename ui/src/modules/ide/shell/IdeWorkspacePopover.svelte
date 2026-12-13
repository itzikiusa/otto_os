<script lang="ts">
  import { shortenHomePath } from '../../../lib/homePath';
  // Lazy-loaded Workspace & Named Multi-Repo Project switcher popover.
  import { tick } from 'svelte';
  import { placeAnchored, type AnchorPlacement } from '../../../lib/anchorPlace';
  import Badge from '../../../lib/components/Badge.svelte';
  import Icon from '../../../lib/components/Icon.svelte';
  import { plural } from '../../../lib/plural';
  import { rowMenu } from '../../../lib/rowMenu';
  import { git } from '../../../lib/stores/git.svelte';
  import { SCRATCH_WORKSPACE_ID, ws } from '../../../lib/stores/workspace.svelte';
  import { ctxMenu } from '../../../lib/contextmenu.svelte';
  import { ideGit } from '../git/ideGitController.svelte';
  import { ide, ideBasename, type IdeNamedProject } from '../ideStore.svelte';
  import { projectListEntries, scratchesMenuItems, SCRATCHES_LOCKED } from './ideProjectList';
  import { onScratches, openScratches } from './ideScratches.svelte';
  import { ideProjectRecents, ideSwitcherFolders, realWorkspaceId, RECENT_ID_PREFIX } from './ideProjectRecents.svelte';

  interface Props {
    triggerEl: HTMLButtonElement | undefined;
    onclose: () => void;
    onpickfolder: (mode: 'open' | 'attach') => void;
    onprojectcontextmenu: (e: MouseEvent, proj: IdeNamedProject) => void;
  }

  let { triggerEl, onclose, onpickfolder, onprojectcontextmenu }: Props = $props();

  let query = $state('');
  let popEl = $state<HTMLDivElement | undefined>(undefined);
  let scrollEl = $state<HTMLDivElement | undefined>(undefined);
  let searchEl = $state<HTMLInputElement | undefined>(undefined);
  let width = $state(500);
  let pos = $state<AnchorPlacement>({ left: 12, top: 48, maxH: 460 });
  let kbIndex = $state(0);

  const projectEntries = $derived(projectListEntries(ide.namedProjects, query));

  const filteredWorkspaces = $derived.by(() => {
    const q = query.trim().toLowerCase();
    const list = ideSwitcherFolders(ws.workspaces.filter((w) => w.id !== SCRATCH_WORKSPACE_ID && w.root_path));
    if (!q) return list;
    return list.filter(
      (w) => (w.name || '').toLowerCase().includes(q) || w.root_path.toLowerCase().includes(q),
    );
  });

  type FlatPickItem =
    | { kind: 'scratches' }
    | { kind: 'project'; project: IdeNamedProject }
    | { kind: 'workspace'; id: string; root_path: string };

  const flatPickItems = $derived.by((): FlatPickItem[] => {
    const out: FlatPickItem[] = [];
    for (const e of projectEntries) {
      if (e.kind === 'scratches') out.push({ kind: 'scratches' });
      else out.push({ kind: 'project', project: e.project });
    }
    for (const w of filteredWorkspaces) {
      out.push({ kind: 'workspace', id: w.id, root_path: w.root_path });
    }
    return out;
  });

  $effect(() => {
    void query;
    kbIndex = 0;
  });

  function branchForRoot(rootPath: string): string | null {
    const repo = ideGit.findKnownRepoForPath(rootPath);
    return repo ? (git.statusById[repo.id]?.branch ?? null) : null;
  }

  function togglePinProject(proj: IdeNamedProject): void {
    void ide.saveNamedProject({
      id: proj.id,
      name: proj.name,
      primary_root: proj.primary_root,
      folders: proj.folders,
      pinned: !proj.pinned,
    });
  }

  function removeRecentFolder(rootPath: string): void {
    ideProjectRecents.remove({ kind: 'local', root: rootPath });
  }

  function activateFlatIndex(idx: number): void {
    const item = flatPickItems[idx];
    if (!item) return;
    if (item.kind === 'scratches') {
      closePopover(true);
      void openScratches();
    } else if (item.kind === 'project') {
      void pickNamedProject(item.project);
    } else {
      void pickWorkspace(item.root_path, item.id);
    }
  }

  function onSearchKeyDown(e: KeyboardEvent): void {
    const total = flatPickItems.length;
    if (e.key === 'ArrowDown' && total > 0) {
      e.preventDefault();
      kbIndex = (kbIndex + 1) % total;
      queueMicrotask(() => scrollEl?.querySelector<HTMLElement>(`[data-ws-idx="${kbIndex}"]`)?.scrollIntoView({ block: 'nearest' }));
    } else if (e.key === 'ArrowUp' && total > 0) {
      e.preventDefault();
      kbIndex = (kbIndex - 1 + total) % total;
      queueMicrotask(() => scrollEl?.querySelector<HTMLElement>(`[data-ws-idx="${kbIndex}"]`)?.scrollIntoView({ block: 'nearest' }));
    } else if (e.key === 'Enter' && total > 0) {
      e.preventDefault();
      activateFlatIndex(kbIndex);
    }
  }

  function closePopover(restoreFocus = true): void {
    onclose();
    if (restoreFocus) triggerEl?.focus();
  }

  function clampPosition(): void {
    if (typeof window === 'undefined' || !triggerEl) return;
    width = Math.max(260, Math.min(540, window.innerWidth - 16));
    if (popEl) {
      pos = placeAnchored(triggerEl, popEl, { prefer: 'below', align: 'start' });
    }
  }

  $effect(() => {
    clampPosition();
    void tick().then(() => {
      clampPosition();
      searchEl?.focus();
    });
  });

  $effect(() => {
    void filteredWorkspaces.length;
    void projectEntries.length;
    void tick().then(clampPosition);
  });

  $effect(() => {
    const onKey = (e: KeyboardEvent): void => {
      if (e.key === 'Escape') {
        e.stopPropagation();
        closePopover(true);
      }
    };
    const onResize = (): void => clampPosition();
    window.addEventListener('keydown', onKey, true);
    window.addEventListener('resize', onResize);
    return () => {
      window.removeEventListener('keydown', onKey, true);
      window.removeEventListener('resize', onResize);
    };
  });

  // Close BEFORE switching: the unsaved-changes confirm must not open under the popover (I3-01).
  async function pickWorkspace(rootPath: string, id: string): Promise<void> {
    closePopover(true);
    await ide.setLocalTarget(rootPath, realWorkspaceId(id));
  }

  async function pickNamedProject(proj: IdeNamedProject): Promise<void> {
    closePopover(true);
    await ide.activateProject(proj.id);
  }
</script>

<div class="ws-backdrop" role="presentation" onclick={() => closePopover(true)}></div>
<div
  bind:this={popEl}
  class="ws-popover"
  role="dialog"
  aria-label="Switch workspace or project folder"
  style:left="{pos.left}px"
  style:top="{pos.top}px"
  style:inline-size="{width}px"
  style:max-block-size="{pos.maxH}px"
  data-testid="ide-workspace-popover"
>
  <div class="ws-search-bar">
    <Icon name="search" size={13} />
    <input
      bind:this={searchEl}
      class="ws-search-in"
      type="search"
      dir="ltr"
      aria-label="Filter projects, workspaces, and folders"
      placeholder="Search projects, workspaces, or paths…"
      bind:value={query}
      onkeydown={onSearchKeyDown}
      data-testid="ide-workspace-search"
    />
  </div>

  <div class="ws-scroll" bind:this={scrollEl}>
    <div class="ws-sec-head">
      <span class="ws-sec-label">Projects ({projectEntries.length})</span>
      <button
        type="button"
        class="btn small ghost"
        onclick={() => { onclose(); ide.bulkRepoPickerMode = 'create'; }}
        data-testid="ide-popover-top-new-project"
      >
        <Icon name="plus" size={12} />
        New project…
      </button>
    </div>
    {#if projectEntries.length === 0}
      <div class="ws-empty">No projects match this filter.</div>
    {/if}
    {#each projectEntries as entry, pIdx (entry.kind === 'scratches' ? '' : entry.project.id)}
      {#if entry.kind === 'scratches'}
        <!-- The default project: the same scratch folder in every workspace. -->
        {@const active = onScratches()}
        <div class="ws-attached-row" class:is-active={active} class:is-kb={kbIndex === pIdx} data-ws-idx={pIdx}>
          <button
            type="button"
            class="ws-proj-select"
            title={SCRATCHES_LOCKED}
            onmouseenter={() => (kbIndex = pIdx)}
            onclick={() => { closePopover(true); void openScratches(); }}
            oncontextmenu={(e) => { e.preventDefault(); onclose(); ctxMenu.show(e, scratchesMenuItems()); }}
            use:rowMenu
            data-testid="ide-scratches-option"
          >
            <span class="ws-item-icon"><Icon name="workbench" size={14} /></span>
            <span class="ws-item-copy">
              <span class="ws-item-title">
                Scratches
                <Badge tone="neutral" variant="outline" label="Default" />
              </span>
              <span class="ws-item-desc">Your scratch files — the same in every workspace</span>
            </span>
          </button>
          {#if active}<Badge tone="ok" dot label="Active" />{/if}
        </div>
      {:else}
        {@const proj = entry.project}
        {@const active = ide.activeProjectId === proj.id}
        {@const projBranch = branchForRoot(proj.primary_root)}
        <div class="ws-attached-row reveal-host" class:is-active={active} class:is-kb={kbIndex === pIdx} data-ws-idx={pIdx}>
          <button
            type="button"
            class="ws-proj-select"
            onmouseenter={() => (kbIndex = pIdx)}
            onclick={() => void pickNamedProject(proj)}
            oncontextmenu={(e) => onprojectcontextmenu(e, proj)}
            use:rowMenu
            data-testid="ide-named-project-option"
          >
            <span class="ws-item-icon"><Icon name="layers" size={14} /></span>
            <span class="ws-item-copy">
              <span class="ws-item-title" dir="auto">
                {proj.name}
                <Badge tone="neutral" variant="outline" label={plural(proj.folders.length, 'repo')} />
                {#if projBranch}<span class="ws-branch-chip mono"><Icon name="branch" size={12} />{projBranch}</span>{/if}
              </span>
              <span class="ws-item-sub" dir="ltr">{shortenHomePath(proj.primary_root)}</span>
            </span>
          </button>
          <button
            type="button"
            class="icon-btn ws-pin-btn"
            class:is-pinned={proj.pinned}
            class:reveal-on-hover={!proj.pinned}
            aria-label={proj.pinned ? `Unpin ${proj.name}` : `Pin ${proj.name} to favorites`}
            title={proj.pinned ? 'Unpin favorite' : 'Pin favorite'}
            onclick={() => togglePinProject(proj)}
          >
            <Icon name="star" size={12} />
          </button>
          {#if active}<Badge tone="ok" dot label="Active" />{/if}
        </div>
      {/if}
    {/each}
    {#if !query.trim() && ide.namedProjects.length === 0}
      <div class="ws-empty">Group multiple repositories (e.g. Go or Java services) into one switchable project.</div>
    {/if}

    {#if ide.hasTarget && ide.projectRoots.length > 1}
      <div class="ws-sec-label">Folders in current project ({ide.projectRoots.length})</div>
      {#each ide.projectFolders as root (root.path)}
        <div class="ws-attached-row">
          <Icon name="folder" size={13} />
          <div class="ws-item-copy">
            <span class="ws-item-title" dir="ltr">
              {root.name}
              {#if root.isPrimary}<Badge tone="neutral" variant="outline" label="Primary" />{/if}
            </span>
            <span class="ws-item-sub" dir="ltr">{shortenHomePath(root.path)}</span>
          </div>
          {#if !root.isPrimary}
            <button type="button" class="btn small ghost" onclick={() => void ide.removeProjectFolder(root.path)}>
              Remove
            </button>
          {/if}
        </div>
      {/each}
    {/if}

    <div class="ws-sec-label">Workspaces ({filteredWorkspaces.length})</div>
    {#if filteredWorkspaces.length === 0}
      <div class="ws-empty">
        {query.trim() ? 'No workspaces match this filter.' : 'No registered workspaces yet — open a folder or create a multi-repo project below.'}
      </div>
    {:else}
      {#each filteredWorkspaces as w, wIdx (w.id)}
        {@const flatIdx = projectEntries.length + wIdx}
        {@const active = !ide.activeProjectId && ide.target.kind === 'local' && ide.target.root === w.root_path}
        {@const isRecent = w.id.startsWith(RECENT_ID_PREFIX)}
        {@const wsBranch = branchForRoot(w.root_path)}
        <div class="ws-attached-row reveal-host" class:is-active={active} class:is-kb={kbIndex === flatIdx} data-ws-idx={flatIdx}>
          <button
            type="button"
            class="ws-proj-select"
            onmouseenter={() => (kbIndex = flatIdx)}
            onclick={() => void pickWorkspace(w.root_path, w.id)}
            data-testid="ide-workspace-option"
          >
            <span class="ws-item-icon"><Icon name="folder" size={14} /></span>
            <span class="ws-item-copy">
              <span class="ws-item-title" dir="ltr">
                {w.name || ideBasename(w.root_path)}
                {#if wsBranch}<span class="ws-branch-chip mono"><Icon name="branch" size={12} />{wsBranch}</span>{/if}
              </span>
              <span class="ws-item-sub" dir="ltr">{shortenHomePath(w.root_path)}</span>
            </span>
          </button>
          {#if isRecent && !active}
            <button
              type="button"
              class="icon-btn reveal-on-hover"
              aria-label="Remove {w.name || ideBasename(w.root_path)} from recents"
              title="Remove from recent folders"
              onclick={() => removeRecentFolder(w.root_path)}
            >
              <Icon name="x" size={12} />
            </button>
          {/if}
          {#if active}<Badge tone="ok" dot label="Active" />{/if}
        </div>
      {/each}
    {/if}
  </div>

  <div class="ws-actions-footer">
    {#if ide.hasTarget && ide.target.kind === 'local'}
      <button
        type="button"
        class="btn small"
        onclick={() => { onclose(); ide.bulkRepoPickerMode = 'attach'; }}
        data-testid="ide-switcher-bulk-attach"
      >
        <Icon name="plus" size={13} />
        <span>Add repos…</span>
      </button>
    {/if}
    <button type="button" class="btn small" onclick={() => onpickfolder('open')} data-testid="ide-open-local-folder-btn">
      <Icon name="folder" size={13} />
      <span>Open local folder…</span>
    </button>
    {#if ide.hasTarget && ide.target.kind === 'local'}
      <button type="button" class="btn small" onclick={() => onpickfolder('attach')} data-testid="ide-switcher-add-folder">
        <Icon name="plus" size={13} />
        <span>Add folder…</span>
      </button>
    {/if}
    <button type="button" class="btn small" onclick={() => { onclose(); ide.openSettings('build.ssh'); }} data-testid="ide-switcher-ssh">
      <Icon name="server" size={13} />
      <span>Remote SSH…</span>
    </button>
  </div>
</div>

<style>
  .ws-backdrop { position: fixed; inset: 0; z-index: var(--z-popover-backdrop); }
  .ws-popover {
    position: fixed; z-index: var(--z-popover); display: flex; flex-direction: column;
    background: var(--surface); border: 1px solid var(--border-strong); border-radius: var(--radius-l); box-shadow: var(--glass-shadow); overflow: hidden;
  }
  .ws-search-bar { display: flex; align-items: center; gap: 8px; padding-block: 8px; padding-inline: 12px; border-block-end: 1px solid var(--border); background: var(--surface-2); color: var(--text-dim); flex-shrink: 0; }
  .ws-search-bar:focus-within { border-color: var(--accent); box-shadow: inset 0 -1px 0 var(--accent); }
  .ws-search-in { flex: 1; min-inline-size: 0; border: 0; background: transparent; color: var(--text); font-size: var(--fs-s); outline: none; }
  .ws-scroll { flex: 1; min-block-size: 0; overflow-y: auto; padding: 6px; display: flex; flex-direction: column; gap: 2px; }
  .ws-sec-head { display: flex; align-items: center; justify-content: space-between; gap: 8px; padding-inline-end: 4px; }
  .ws-sec-label { padding-block: 6px 2px; padding-inline: 8px; font-size: var(--fs-xs); font-weight: 600; color: var(--text-dim); }
  .ws-empty { padding: 12px 8px; font-size: var(--fs-s); color: var(--text-dim); }
  .ws-attached-row {
    display: flex; align-items: center; gap: 10px; inline-size: 100%; padding-block: 6px; padding-inline: 8px;
    border: 1px solid transparent; border-radius: var(--radius-s); background: transparent; color: var(--text); text-align: start;
  }
  .ws-proj-select { display: flex; align-items: center; gap: 10px; flex: 1; min-inline-size: 0; border: 0; background: transparent; color: inherit; text-align: start; padding: 0; cursor: pointer; }
  .ws-attached-row:hover { background: var(--hover); }
  .ws-attached-row.is-kb { background: var(--hover); outline: 1px solid var(--accent-line); outline-offset: -1px; }
  .ws-attached-row.is-active { background: var(--accent-soft); border-color: var(--accent-line); }
  .ws-branch-chip {
    display: inline-flex; align-items: center; gap: 4px; padding: 0 6px;
    border: 1px solid var(--border); border-radius: var(--radius-s);
    background: var(--surface-2); color: var(--text-dim); font-size: var(--fs-xs); font-weight: 500;
  }
  .ws-pin-btn.is-pinned { color: var(--warning); }
  .ws-pin-btn.is-pinned :global(svg path) { fill: currentColor; }
  .ws-item-icon { display: inline-flex; color: var(--accent-text); flex-shrink: 0; }
  .ws-item-copy { flex: 1; min-inline-size: 0; display: flex; flex-direction: column; gap: 2px; }
  .ws-item-title { display: flex; align-items: center; gap: 6px; font-size: var(--fs-s); font-weight: 600; color: var(--text); word-break: break-word; }
  .ws-item-sub { font-family: var(--font-mono); font-size: var(--fs-xs); color: var(--text-dim); overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .ws-item-desc { font-size: var(--fs-xs); color: var(--text-dim); }
  .ws-actions-footer { display: flex; flex-wrap: wrap; align-items: center; gap: 6px; padding: 8px; border-block-start: 1px solid var(--border); background: var(--surface-2); flex-shrink: 0; }
</style>
