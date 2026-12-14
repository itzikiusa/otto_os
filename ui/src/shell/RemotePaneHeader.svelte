<script lang="ts">
  import { auth } from '../lib/stores/auth.svelte';
  import { ws } from '../lib/stores/workspace.svelte';
  import { ctxMenu } from '../lib/contextmenu.svelte';
  import Icon from '../lib/components/Icon.svelte';
  import { router } from '../lib/router.svelte';
  import { paneModule } from '../lib/desktop';
  import { workspaceFolders } from './remoteWorkspaceLabels';

  const computer = window.location.host;
  const folders = $derived(workspaceFolders(ws.workspaces));
  const folder = $derived(ws.current && folders.get(ws.current.id));
  let busy = $state(false);
  async function select(id: string) {
    if (busy || ws.currentId === id) return;
    busy = true;
    try {
      if (await ws.select(id) && paneModule && ws.currentId === id) router.replace(paneModule);
    } finally { busy = false; }
  }

  function workspaces(event: MouseEvent) {
    ctxMenu.showAt(event.currentTarget as HTMLElement, ws.workspaces.map(w => ({
      label: folders.has(w.id) ? `${w.name} · ${folders.get(w.id)}` : w.name,
      title: w.root_path, searchText: w.root_path,
      icon: 'folder', checked: w.id === ws.currentId,
      action: () => void select(w.id),
    })), { wide: !!folders.size, filter: ws.workspaces.length >= 5, filterPlaceholder: 'Switch workspace…', maxVisible: 12 });
  }

  async function signOut() {
    if (busy || !(await router.canLeave())) return;
    busy = true;
    try {
      if (paneModule) router.replace(paneModule);
      await auth.logout();
    } finally { busy = false; }
  }
</script>

<div class="remote" class:qualified={!!folder} role="group" aria-label="Remote computer">
  <bdi dir="ltr" class="ellipsis" title={computer}>{computer}</bdi>
  <button type="button" class="btn ghost small" disabled={busy || !ws.workspaces.length}
    onclick={workspaces} aria-haspopup="menu" data-testid="remote-workspace"
    title={`Switch workspace on ${computer}${ws.current ? '\n' + ws.current.root_path : ''}`}>
    <Icon name="folder" size={14} />
    <span class="ellipsis">{ws.current?.name || 'Workspace'}</span>
    {#if folder}<bdi dir="ltr" class="ellipsis">· {folder}</bdi>{/if}
    <Icon name="chevronDown" size={12} />
  </button>
  <button type="button" class="btn ghost small" disabled={busy} onclick={signOut}
    title="Sign out {auth.me?.username ?? ''} on {computer}">Sign out</button>
</div>

<style>
  .remote { display: flex; flex: none; align-items: center; gap: 8px; padding: 4px 10px; border-block-end: 1px solid var(--separator); font-size: var(--fs-s); }
  .remote bdi { color: var(--text-dim); min-inline-size: 0; }
  .remote > bdi { max-inline-size: 38%; }
  .remote button span { min-inline-size: 0; }
  .remote button { min-inline-size: 0; }
  .remote button:last-child { flex: none; margin-inline-start: auto; }
  .remote :global(svg) { flex: none; }
  @media (max-width: 640px) {
    .remote.qualified { display: grid; grid-template-columns: minmax(0, 1fr) auto; gap: 2px 8px; }
    .qualified > bdi { max-inline-size: 100%; }
    .qualified button:first-of-type { grid-row: 2; justify-self: start; max-inline-size: 100%; }
    .qualified button:last-child { grid-row: 1 / 3; grid-column: 2; }
  }
  @media (pointer: coarse) { .remote button { min-block-size: 44px; } }
</style>
