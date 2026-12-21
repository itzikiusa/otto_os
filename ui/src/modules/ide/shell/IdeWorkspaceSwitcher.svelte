<script lang="ts">
  import { shortenHomePath } from '../../../lib/homePath';
  // macOS-style Named Multi-Repo Project & Workspace Switcher for the IDE header.
  import Badge from '../../../lib/components/Badge.svelte';
  import Icon from '../../../lib/components/Icon.svelte';
  import LazyMount from '../../../lib/components/LazyMount.svelte';
  import { lazyComponent } from '../../../lib/lazy-component.svelte';
  import { SCRATCH_WORKSPACE_ID, ws } from '../../../lib/stores/workspace.svelte';
  import { ide, ideBasename } from '../ideStore.svelte';
  import { onScratches } from './ideScratches.svelte';
  import { ideFolderLabel } from './ideProjectRecents.svelte';

  const IdeProjectTabsLazy = lazyComponent(() => import('./IdeProjectTabs.svelte'));
  const IdeWorkspacePopoverLazy = lazyComponent(() => import('./IdeWorkspacePopover.svelte'));

  // `switcher`: one button opening the popover. `tabs` (Settings › Appearance ›
  // "Show projects as tabs", wide layouts only): every project is a tab in the
  // header row, Scratches first, and a trailing ▾ opens the same popover for
  // workspaces, folders, search and New project.
  interface Props {
    mode?: 'switcher' | 'tabs';
    onpickfolder?: (mode: 'open' | 'attach') => void;
  }

  let { mode = 'switcher', onpickfolder }: Props = $props();

  let menuOpen = $state(false);
  let triggerEl = $state<HTMLButtonElement | undefined>(undefined);


  const primaryLabel = $derived.by((): string => {
    if (!ide.hasTarget) return 'Select project';
    if (ide.target.kind === 'ssh') {
      const host = ide.target.connection_name || 'SSH';
      return `${host}:${ideBasename(ide.target.root)}`;
    }
    if (onScratches()) return 'Scratches';
    if (ide.activeProject) return ide.activeProject.name;
    return ideFolderLabel(ide.target.root, ws.workspaces.filter((w) => w.id !== SCRATCH_WORKSPACE_ID));
  });

  // A plain folder or SSH target is no tab: the ▾ names it instead.
  const offTabs = $derived(mode === 'tabs' && ide.hasTarget && !onScratches() &&
    !ide.namedProjects.some((p) => p.id === ide.activeProjectId));
  const subtitlePath = $derived(ide.hasTarget ? shortenHomePath(ide.target.root) : '');

  function startFolderPick(pickMode: 'open' | 'attach'): void {
    menuOpen = false;
    onpickfolder?.(pickMode);
  }
</script>

{#if mode === 'tabs'}
  <div class="ws-tabs-cluster" data-testid="ide-project-tabs">
    <LazyMount lazy={IdeProjectTabsLazy} what="project tabs" variant="compact"
      props={{ closePopover: () => (menuOpen = false) }} />
    <button
      bind:this={triggerEl}
      type="button"
      class="ws-switcher-btn"
      class:ws-more={!offTabs}
      aria-haspopup="dialog"
      aria-expanded={menuOpen}
      aria-label={offTabs ? `Workspaces and projects — ${primaryLabel}` : 'Workspaces, folders and new project'}
      title={offTabs ? `${ide.target.kind === 'ssh' ? 'SSH' : 'Folder'}: ${ide.target.root}` : 'Workspaces, folders and new project'}
      onclick={() => (menuOpen = !menuOpen)}
      onpointerenter={() => IdeWorkspacePopoverLazy.prefetch()}
      data-testid="ide-target-switcher"
    >
      {#if offTabs}
        <span class="ws-icon" aria-hidden="true"><Icon name={ide.target.kind === 'ssh' ? 'server' : 'folder'} size={13} /></span>
        <span class="ws-name" dir="ltr">{primaryLabel}</span>
      {/if}
      <Icon name="chevronDown" size={12} />
    </button>
  </div>
{:else}
  <div class="ws-bar-cluster" role="group" aria-label="IDE project switcher">
    <button
      bind:this={triggerEl}
      type="button"
      class="ws-switcher-btn"
      aria-haspopup="dialog"
      aria-expanded={menuOpen}
      title={ide.hasTarget ? `${ide.target.kind === 'ssh' ? 'SSH' : 'Project'}: ${ide.target.root}` : 'Select workspace or project folder'}
      onclick={() => (menuOpen = !menuOpen)}
      onpointerenter={() => IdeWorkspacePopoverLazy.prefetch()}
      data-testid="ide-target-switcher"
    >
      <span class="ws-icon" aria-hidden="true">
        <Icon name={ide.target.kind === 'ssh' ? 'server' : onScratches() ? 'workbench' : 'folder'} size={13} />
      </span>
      <span class="ws-name" dir="ltr">{primaryLabel}</span>
      {#if ide.projectRoots.length > 1}
        <Badge tone="accent" variant="outline" label={`${ide.projectRoots.length} repos`} />
      {:else if subtitlePath}
        <span class="ws-path" dir="ltr">{subtitlePath}</span>
      {/if}
      <Icon name="chevronDown" size={12} />
    </button>
  </div>

{/if}
{#if menuOpen}
  <LazyMount
    lazy={IdeWorkspacePopoverLazy}
    what="project switcher"
    quiet
    props={{
      triggerEl,
      onclose: () => (menuOpen = false),
      onpickfolder: startFolderPick,
    }}
    onerror={() => (menuOpen = false)}
  />
{/if}

<style>
  .ws-bar-cluster { display: inline-flex; align-items: center; gap: 6px; min-inline-size: 0; max-inline-size: 100%; block-size: 28px; }
  .ws-switcher-btn {
    display: inline-flex; align-items: center; gap: 6px; max-inline-size: min(230px, 22vw); min-inline-size: 0;
    block-size: 28px; padding-inline: 10px; background: var(--surface-2); color: var(--text);
    border: 1px solid var(--border); border-radius: var(--radius-s); font-size: var(--fs-s); cursor: pointer;
  }
  /* Tabs mode: the strip scrolls; the ▾ after it stays put. */
  .ws-tabs-cluster { display: flex; align-items: center; gap: 6px; min-inline-size: 0; max-inline-size: 100%; }
  .ws-tabs-cluster > .ws-switcher-btn { flex-shrink: 0; }
  .ws-switcher-btn.ws-more { padding-inline: 6px; }
  .ws-switcher-btn:hover { border-color: var(--border-strong); background: var(--hover); }
  .ws-icon { display: inline-flex; color: var(--accent-text); flex-shrink: 0; }
  .ws-name { font-weight: 600; color: var(--text); overflow: hidden; text-overflow: ellipsis; white-space: nowrap; min-inline-size: 0; }
  .ws-path { font-family: var(--font-mono); font-size: var(--fs-xs); color: var(--text-dim); overflow: hidden; text-overflow: ellipsis; white-space: nowrap; max-inline-size: 90px; }
  @media (max-width: 1024px) { .ws-path { display: none; } .ws-switcher-btn { max-inline-size: 175px; } }
  @media (max-width: 640px) { .ws-switcher-btn :global(.badge) { display: none; } .ws-switcher-btn { max-inline-size: min(145px, 34vw); block-size: 26px; padding-inline: 8px; font-size: var(--fs-xs); } }
</style>
