<script lang="ts">
  // The workspace switcher: the workspace's name, or (`compact`) a chevron at
  // the end of the switch that already names it. Right-click for its menu.
  import Icon from '../../lib/components/Icon.svelte';
  import { ctxMenu } from '../../lib/contextmenu.svelte';
  import { ui } from '../../lib/stores/ui.svelte';
  import { ws } from '../../lib/stores/workspace.svelte';
  import { rowMenu as longPress } from '../../lib/rowMenu';
  import { lsGet } from '../../lib/storage';
  import { LS_WS_RECENT, parseRecent, switcherItems, workspaceActivity } from '../../shell/workspaceSwitch';
  import { workspaceMenuItems } from '../../shell/workspaceActions';

  let { onremoved, compact = false }: { onremoved: () => void; compact?: boolean } = $props();

  function wsSwitcher(e: MouseEvent): void {
    const activity = workspaceActivity([...ws.foregroundActive, ...ws.otherWsSessions], ws.statusMap, ws.needsYou);
    const items = switcherItems(ws.workspaces, parseRecent(lsGet(LS_WS_RECENT)), activity, ws.currentId, (id) => void ws.select(id));
    if (items.length > 0) items.push({ separator: true });
    items.push({ label: 'Add workspace…', icon: 'plus', pinned: true, action: () => (ui.newWorkspaceOpen = true) });
    items.push({ label: 'Removed workspaces…', icon: 'archive', pinned: true, action: onremoved });
    ctxMenu.showAt(e.currentTarget as HTMLElement, items, ws.workspaces.length >= 5 ? { filter: true, filterPlaceholder: 'Switch workspace…', maxVisible: 12 } : undefined);
  }
</script>

<div class="ai-filters" class:compact>
  {#if ws.current}
    <button type="button" class="ai-ws" use:longPress aria-haspopup="menu" title="{ws.current.name}\n{ws.current.root_path}\nClick to switch workspace" aria-label="Current workspace: {ws.current.name}. Switch workspace" data-testid="agents-current-ws" onclick={wsSwitcher} oncontextmenu={(e) => { e.preventDefault(); if (ws.current) ctxMenu.show(e, workspaceMenuItems(ws.current, onremoved)); }}>
      {#if !compact}
        <Icon name="folder" size={13} />
        <span class="ellipsis">{ws.current.name}</span>
      {/if}
      <Icon name="chevronDown" size={12} />
    </button>
  {/if}
</div>

<style>
  .ai-filters {
    display: flex;
    align-items: center;
    gap: var(--sp-2);
    white-space: nowrap;
  }
  .ai-filters:not(.compact) { flex: 1; min-inline-size: 0; }
  .ai-ws {
    display: flex;
    align-items: center;
    gap: var(--sp-3);
    inline-size: 100%;
    min-inline-size: 0;
    padding: var(--sp-2) var(--sp-3);
    min-block-size: 28px;
    border: 0;
    border-radius: var(--radius-s);
    background: transparent;
    color: var(--text-dim);
    font: inherit;
    font-size: var(--fs-s);
    text-align: start;
    cursor: pointer;
  }
  .compact .ai-ws { inline-size: 24px; justify-content: center; padding-inline: 0; }
  .ai-ws:hover {
    background: var(--hover);
    color: var(--text);
  }
  @media (pointer: coarse) {
    .ai-ws { min-block-size: 44px; }
    .compact .ai-ws { inline-size: 44px; }
  }
</style>
