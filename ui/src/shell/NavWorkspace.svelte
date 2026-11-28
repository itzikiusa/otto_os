<script lang="ts">
  // The workspace switcher at the top of the Navigator (it replaced the
  // Workspaces section at the bottom): the current workspace as a tile, its
  // name and its folder. Click = the
  // switcher menu — switch (recents first, filterable once the list is
  // long), manage the current one, add, removed ones; right-click / long
  // press = the current workspace's own menu. A dot says ANOTHER workspace
  // has something waiting on the person.
  import Icon from '../lib/components/Icon.svelte';
  import LazyMount from '../lib/components/LazyMount.svelte';
  import { ctxMenu, type MenuItem } from '../lib/contextmenu.svelte';
  import { rowMenu } from '../lib/rowMenu';
  import { lsGet } from '../lib/storage';
  import { ui } from '../lib/stores/ui.svelte';
  import { ws } from '../lib/stores/workspace.svelte';
  import { RemovedWorkspacesChunk } from './lazyDialogs';
  import { workspaceMenuItems } from './workspaceActions';
  import { LS_WS_RECENT, parseRecent, switcherItems, workspaceActivity } from './workspaceSwitch';

  /** `compact`: the collapsed Rail's tile alone (the same menus). */
  let { compact = false }: { compact?: boolean } = $props();
  const WS_FILTER_MIN = 5;
  let removedOpen = $state(false);
  const activity = $derived(workspaceActivity([...ws.foregroundActive, ...ws.otherWsSessions], ws.statusMap, ws.needsYou));
  const cur = $derived(ws.workspaces.find((w) => w.id === ws.currentId) ?? null);
  const elsewhere = $derived([...activity].some(([id, a]) => id !== ws.currentId && a.needs > 0));
  /** The folder, home as ~. Activity lives only in the Now block (one source,
   *  one number). */
  const folder = $derived(cur ? cur.root_path.replace(/^\/(Users|home)\/[^/]+/, '~') : 'Pick a workspace');
  const ADDS = new Set(['Add workspace…', 'Removed workspaces…']);
  const curItems = (): MenuItem[] => (cur ? workspaceMenuItems(cur, () => (removedOpen = true)) : []);

  /** Fit the path by dropping WHOLE leading segments ("…/code/harbor"), so it
   *  never cuts mid-name; the last segment is never cut from the start (a
   *  longer one ellipsizes at its end, by CSS). Re-fits on resize. */
  function fitPath(el: HTMLElement, path: string) {
    const fit = (p: string): void => {
      const segs = p.split('/');
      el.textContent = p;
      for (let i = 1; i < segs.length - 1 && el.scrollWidth > el.clientWidth; i++) el.textContent = `…/${segs.slice(i).join('/')}`;
    };
    fit(path);
    const ro = new ResizeObserver(() => fit(path));
    ro.observe(el);
    // A web font landing after the first fit changes the width, not the box.
    void document.fonts?.ready.then(() => fit(path));
    return {
      update(p: string): void {
        path = p;
        fit(p);
      },
      destroy: () => ro.disconnect(),
    };
  }

  function open(e: MouseEvent | KeyboardEvent): void {
    const items = switcherItems(ws.workspaces, parseRecent(lsGet(LS_WS_RECENT)), activity, ws.currentId, (id) => void ws.select(id));
    if (items.length > 0) items.push({ separator: true });
    if (cur) items.push({ label: `Manage “${cur.name}”`, icon: 'gear', pinned: true, children: curItems().filter((i) => !ADDS.has(i.label ?? '')) });
    items.push({ label: 'Add workspace…', icon: 'plus', pinned: true, action: () => (ui.newWorkspaceOpen = true) });
    items.push({ label: 'Removed workspaces…', icon: 'archive', pinned: true, action: () => (removedOpen = true) });
    ctxMenu.showAt(
      e.currentTarget as HTMLElement,
      items,
      ws.workspaces.length >= WS_FILTER_MIN ? { filter: true, filterPlaceholder: 'Switch workspace…', maxVisible: 12 } : undefined,
    );
  }
</script>

<button
  use:rowMenu
  class="ws-switch active-ws"
  class:compact
  data-testid="nav-ws-switcher"
  aria-haspopup="menu"
  aria-label={`${cur?.name ?? 'No workspace'}, ${folder}${elsewhere ? ', another workspace needs you' : ''} — switch workspace`}
  title={cur ? `${cur.root_path} — switch, add or manage workspaces` : 'Switch, add or manage workspaces'}
  onclick={open}
  oncontextmenu={(e) => (cur ? ctxMenu.show(e, curItems()) : open(e))}
>
  <span class="ws-tile" aria-hidden="true">{(cur?.name ?? '?').slice(0, 1).toUpperCase()}</span>
  {#if !compact}
    <span class="ws-text">
      <span class="ws-name">{cur?.name ?? 'No workspace'}</span>
      <span class="ws-sub" use:fitPath={folder}></span>
    </span>
  {/if}
  {#if elsewhere}<span class="ws-dot" aria-hidden="true"></span>{/if}
  {#if !compact}<span class="ws-chev" aria-hidden="true"><Icon name="chevronUp" size={12} /><Icon name="chevronDown" size={12} /></span>{/if}
</button>

{#if removedOpen}<LazyMount lazy={RemovedWorkspacesChunk} what="removed workspaces" quiet onerror={() => (removedOpen = false)} props={{ onclose: () => (removedOpen = false) }} />{/if}

<style>
  .ws-switch {
    display: flex;
    align-items: center;
    gap: 10px;
    flex-shrink: 0;
    inline-size: calc(100% - 16px);
    block-size: 44px;
    margin-block: 0 6px;
    margin-inline: 8px;
    padding-inline: 6px 8px;
    border: none;
    border-radius: var(--radius-m);
    background: transparent;
    color: var(--text);
    font: inherit;
    text-align: start;
    cursor: pointer;
  }
  .ws-switch:hover {
    background: var(--hover);
  }
  .ws-switch:focus-visible {
    outline: 2px solid var(--accent-text);
    outline-offset: -2px;
  }
  .ws-tile {
    display: grid;
    place-items: center;
    flex-shrink: 0;
    inline-size: 30px;
    block-size: 30px;
    border-radius: var(--radius-m);
    background: linear-gradient(145deg, var(--accent-solid), color-mix(in srgb, var(--accent-solid) 55%, var(--tint-automate)));
    box-shadow: 0 1px 2px rgba(0, 0, 0, 0.15);
    color: var(--accent-contrast);
    font-size: var(--fs-m);
    font-weight: 600;
  }
  .ws-text {
    display: flex;
    flex: 1;
    flex-direction: column;
    min-inline-size: 0;
    line-height: 1.25;
  }
  .ws-name,
  .ws-sub {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .ws-name {
    font-size: var(--fs-m);
    font-weight: 600;
  }
  .ws-sub {
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .ws-dot {
    flex-shrink: 0;
    inline-size: 7px;
    block-size: 7px;
    border-radius: 50%;
    background: var(--badge-solid-needs);
  }
  .ws-chev {
    display: flex;
    flex-direction: column;
    flex-shrink: 0;
    color: var(--text-dim);
    line-height: 0;
  }
  .ws-chev :global(svg + svg) {
    margin-block-start: -6px;
  }
  /* The collapsed Rail: the tile alone, the dot on its corner. */
  .ws-switch.compact {
    position: relative;
    justify-content: center;
    inline-size: 34px;
    block-size: 34px;
    margin: 0;
    padding: 0;
  }
  .ws-switch.compact .ws-dot {
    position: absolute;
    inset-block-start: 0;
    inset-inline-end: 0;
    box-shadow: 0 0 0 2px var(--bg-sidebar);
  }
  @media (pointer: coarse), (max-width: 640px) {
    .ws-switch:not(.compact) {
      block-size: 52px;
    }
  }
</style>
