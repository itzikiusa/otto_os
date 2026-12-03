<script lang="ts">
  // Folder picker bar shown above the Git side-panel tab outside an agent session.
  import Icon from '../lib/components/Icon.svelte';
  import FolderPicker from '../lib/components/LazyFolderPicker.svelte';
  import { SIDE_PANEL } from '../lib/rightTabs';
  import { rightPanel } from '../lib/stores/rightPanel.svelte';
  import { api } from '../lib/api/client';
  import type { FsStat } from '../lib/api/types';
  import { ws } from '../lib/stores/workspace.svelte';
  import { git } from '../lib/stores/git.svelte';
  import { ctxMenu } from '../lib/contextmenu.svelte';
  import { announce } from '../lib/announce.svelte';
  import { buildFolderMenuItems } from './rightPanelMenus';

  const folder = $derived(rightPanel.folder);
  const folderName = $derived(folder.split('/').filter(Boolean).at(-1) ?? folder);
  let pickerOpen = $state(false);
  let pickMissing = $state(false);

  $effect(() => {
    const path = rightPanel.picked ? folder : '';
    pickMissing = false;
    if (!path) return;
    let live = true;
    api
      .get<FsStat>(`/fs/stat?path=${encodeURIComponent(path)}`)
      .then((st) => { if (live) pickMissing = !st.is_dir; })
      .catch((e: unknown) => { if (live) pickMissing = (e as { status?: number })?.status === 404; })
      .finally(() => { if (live && pickMissing) announce('The picked folder was not found.'); });
    return () => { live = false; };
  });

  function folderMenu(e: MouseEvent): void {
    const anchor = e.currentTarget as HTMLElement;
    const root = ws.current?.root_path ?? '';
    const repos = git.repos.filter((r) => r.path && r.path !== root);
    const otherWorkspaces = ws.workspaces.filter((w) => w.id !== ws.currentId && w.root_path);
    const { items, filter } = buildFolderMenuItems({
      root,
      folder,
      picked: rightPanel.picked,
      repos,
      otherWorkspaces,
      pickFolder: (p) => rightPanel.pickFolder(p),
      openPicker: () => (pickerOpen = true),
    });
    ctxMenu.showAt(anchor, items, { filter, filterPlaceholder: 'Find a repository or workspace' });
  }
</script>

{#if pickerOpen}
  <FolderPicker
    title="Folder for the {SIDE_PANEL}"
    start={folder}
    onpick={(p) => {
      pickerOpen = false;
      rightPanel.pickFolder(p);
    }}
    onclose={() => (pickerOpen = false)}
  />
{/if}

<div class="rpanel-folder">
  <button type="button" class="folder-btn" title={folder ? `${folder} · change the folder` : 'Choose a folder'} aria-haspopup="menu" aria-label="Folder: {folderName || 'none'}. Change folder" onclick={folderMenu}>
    <Icon name="folder" size={12} />
    <span class="folder-name">{folderName || 'Choose a folder'}</span>
    {#if folder}<span class="dim folder-kind">{rightPanel.picked ? 'picked' : 'workspace'}</span>{/if}
    <Icon name="chevronDown" size={12} />
  </button>
  {#if pickMissing}
    <span class="folder-missing">
      <Icon name="warning" size={12} /> Not found
      <button type="button" class="btn small" onclick={() => rightPanel.pickFolder(null)}>Use workspace folder</button>
    </span>
  {/if}
</div>

<style>
  .rpanel-folder { display: flex; align-items: center; flex-wrap: wrap; gap: 4px; min-inline-size: 0; padding-block: 4px; padding-inline: 8px; border-block-end: 1px solid var(--separator); }
  .folder-btn { display: inline-flex; align-items: center; gap: 6px; min-inline-size: 0; max-inline-size: 100%; padding-block: 2px; padding-inline: 6px; border: none; border-radius: var(--radius-s); background: transparent; color: var(--text); font-size: var(--fs-s); text-align: start; cursor: pointer; }
  .folder-btn:hover { background: var(--hover); }
  .folder-btn:focus-visible { outline: 2px solid var(--accent-text); outline-offset: -2px; }
  .folder-name { min-inline-size: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; font-family: var(--font-mono); }
  .folder-kind { flex-shrink: 0; font-size: var(--fs-xs); }
  .folder-missing { display: inline-flex; align-items: center; gap: 6px; color: var(--warning); font-size: var(--fs-xs); }
</style>
