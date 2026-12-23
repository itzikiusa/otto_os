<script lang="ts">
  import { createRafCoalescer } from '../lib/rafCoalesce';
  // The workspace switcher at the top of the Navigator: the current workspace
  // as a deterministic color tile + smart 2-letter monogram, its name and its
  // folder. Click = the switcher menu (recents first, filterable once long),
  // manage, add, removed; right-click / long press = current workspace menu.
  // An attention count pill surfaces other workspaces needing you.
  import Icon from '../lib/components/Icon.svelte';
  import LazyMount from '../lib/components/LazyMount.svelte';
  import { ctxMenu, type MenuItem } from '../lib/contextmenu.svelte';
  import { rowMenu } from '../lib/rowMenu';
  import { lsGet } from '../lib/storage';
  import { ui } from '../lib/stores/ui.svelte';
  import { ws } from '../lib/stores/workspace.svelte';
  import { RemovedWorkspacesChunk } from './lazyDialogs';
  import { workspaceMenuItems } from './workspaceActions';
  import { runtimeWorking } from '../lib/stores/runtimeWorking.svelte';
  import { LS_WS_RECENT, parseRecent, switcherItems, workspaceActivity } from './workspaceSwitch';

  /** `compact`: the collapsed Rail's tile alone (the same menus). */
  let { compact = false }: { compact?: boolean } = $props();
  const WS_FILTER_MIN = 5;
  const TILE_TOKENS = ['var(--cat-1)', 'var(--cat-2)', 'var(--cat-3)', 'var(--cat-4)', 'var(--cat-5)', 'var(--cat-6)'] as const;

  let removedOpen = $state(false);
  const activity = $derived(workspaceActivity(
    [...ws.foregroundActive, ...ws.otherWsSessions, ...runtimeWorking.list(ws.needsYou).map((r) => ({ ...r, status: 'working' as const }))],
    ws.statusMap,
    ws.needsYou,
  ));
  const cur = $derived((ws.currentId ? ws.workspaceById.get(ws.currentId) : null) ?? null);

  const elsewhereList = $derived.by(() => {
    const out: { name: string; needs: number }[] = [];
    for (const [id, a] of activity) {
      if (id === ws.currentId || a.needs <= 0) continue;
      const w = ws.workspaceById.get(id);
      out.push({ name: w?.name ?? 'Workspace', needs: a.needs });
    }
    return out;
  });
  const elsewhereCount = $derived(elsewhereList.reduce((sum, x) => sum + x.needs, 0));
  const elsewhereTip = $derived(
    elsewhereCount > 0
      ? `Needs you elsewhere: ${elsewhereList.map((x) => `${x.name} (${x.needs})`).join(', ')}`
      : '',
  );

  /** Deterministic category token per workspace id. */
  function tileColor(id: string | undefined): string {
    if (!id) return 'var(--accent-solid)';
    let h = 2166136261;
    for (let i = 0; i < id.length; i++) {
      h ^= id.charCodeAt(i);
      h = Math.imul(h, 16777619);
    }
    return TILE_TOKENS[(h >>> 0) % TILE_TOKENS.length];
  }

  /** Smart 2-letter monogram: `claude_ade` → `CA`, `otto-app` → `OA`, `harbor` → `HA`. */
  function monogram(name: string | undefined): string {
    const clean = (name ?? '').trim();
    if (!clean) return '?';
    const parts = clean
      .replace(/([a-z0-9])([A-Z])/g, '$1 $2')
      .split(/[-_.\s/]+/)
      .filter(Boolean);
    if (parts.length >= 2) return `${parts[0][0]}${parts[1][0]}`.toUpperCase();
    return clean.slice(0, 2).toUpperCase();
  }

  const tileTint = $derived(tileColor(cur?.id ?? cur?.name));
  const tileText = $derived(monogram(cur?.name));

  /** The folder, home as ~. Activity lives only in the Now block (one source, one number). */
  const folder = $derived(cur ? cur.root_path.replace(/^\/(Users|home)\/[^/]+/, '~') : 'Pick a workspace');
  const ADDS = new Set(['Add workspace…', 'Removed workspaces…']);
  const curItems = (): MenuItem[] => (cur ? workspaceMenuItems(cur, () => (removedOpen = true)) : []);

  // Off-DOM canvas text measurer so fitPath picks the shortest fitting prefix
  // in a SINGLE DOM write (no scrollWidth reflow loop).
  let measureCtx: CanvasRenderingContext2D | null | undefined;
  function textMeasurer(): CanvasRenderingContext2D | null {
    if (measureCtx === undefined) {
      measureCtx = typeof document !== 'undefined' ? document.createElement('canvas').getContext('2d') : null;
    }
    return measureCtx;
  }

  /** Fit the path by dropping WHOLE leading segments ("…/code/harbor"), so it
   *  never cuts mid-name; the last segment ellipsizes by CSS if still too wide. */
  function fitPath(el: HTMLElement, path: string) {
    let lastW = -1;
    let lastPath = '';
    const fit = (p: string, force = false): void => {
      const avail = el.clientWidth;
      if (!force && avail === lastW && p === lastPath) return;
      lastW = avail;
      lastPath = p;
      const segs = p.split('/');
      if (avail <= 0 || segs.length <= 2) {
        if (el.textContent !== p) el.textContent = p;
        return;
      }
      const ctx = textMeasurer();
      if (ctx) {
        const cs = getComputedStyle(el);
        ctx.font = `${cs.fontWeight} ${cs.fontSize} ${cs.fontFamily}`;
        let best = p;
        if (ctx.measureText(p).width > avail) {
          let lo = 1;
          let hi = segs.length - 1;
          let chosen = hi;
          while (lo <= hi) {
            const mid = (lo + hi) >> 1;
            const cand = `…/${segs.slice(mid).join('/')}`;
            if (ctx.measureText(cand).width <= avail) {
              chosen = mid;
              hi = mid - 1;
            } else {
              lo = mid + 1;
            }
          }
          best = `…/${segs.slice(chosen).join('/')}`;
        }
        if (el.textContent !== best) el.textContent = best;
        return;
      }
      el.textContent = p;
    };
    fit(path, true);
    const scheduleFit = createRafCoalescer(() => fit(path));
    const ro = new ResizeObserver(scheduleFit);
    ro.observe(el);
    void document.fonts?.ready.then(() => fit(path, true));
    return {
      update(p: string): void {
        path = p;
        fit(p, true);
      },
      destroy: () => { scheduleFit.cancel(); ro.disconnect(); },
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
  type="button"
  use:rowMenu
  class="ws-switch active-ws"
  class:compact
  data-testid="nav-ws-switcher"
  aria-haspopup="menu"
  title={[cur ? `${cur.root_path} — switch, add or manage workspaces` : 'Switch, add or manage workspaces', elsewhereTip].filter(Boolean).join(' · ')}
  onclick={open}
  oncontextmenu={(e) => (cur ? ctxMenu.show(e, curItems()) : open(e))}
>
  <span class="ws-tile" style:--ws-tile={tileTint} aria-hidden="true">{tileText}</span>
  {#if compact}
    <span class="sr-only">{cur?.name ?? 'No workspace'}</span>
  {:else}
    <span class="ws-text">
      <span class="ws-name">{cur?.name ?? 'No workspace'}</span>
      <span class="ws-sub" aria-hidden="true" use:fitPath={folder}></span>
    </span>
  {/if}
  <span class="sr-only">, {folder}{elsewhereCount > 0 ? `, ${elsewhereCount} waiting in other workspaces` : ''} — switch workspace</span>
  {#if elsewhereCount > 0}
    <span class="ws-else" title={elsewhereTip} aria-hidden="true">{elsewhereCount}</span>
  {/if}
  {#if !compact}<span class="ws-chev" aria-hidden="true"><Icon name="chevronUp" size={12} /><Icon name="chevronDown" size={12} /></span>{/if}
</button>

{#if removedOpen}<LazyMount lazy={RemovedWorkspacesChunk} what="removed workspaces" quiet onerror={() => (removedOpen = false)} props={{ onclose: () => (removedOpen = false) }} />{/if}

<style>
  .ws-switch {
    --ws-tile: var(--accent-solid);
    display: flex;
    align-items: center;
    gap: 10px;
    flex-shrink: 0;
    inline-size: calc(100% - 16px);
    block-size: 46px;
    margin-block: 0 6px;
    margin-inline: 8px;
    padding-inline: 6px 8px;
    border: none;
    border-radius: var(--radius-m);
    background: color-mix(in srgb, var(--surface) 42%, transparent);
    box-shadow: 0 0 0 0.5px var(--separator);
    color: var(--text);
    font: inherit;
    text-align: start;
    cursor: pointer;
    transition: background var(--dur-fast) ease-out, box-shadow var(--dur-fast) ease-out;
  }
  .ws-switch:hover {
    background: var(--hover);
    box-shadow: 0 0 0 0.5px var(--border);
  }
  .ws-switch:focus-visible {
    outline: 2px solid var(--accent-text);
    outline-offset: -2px;
  }
  .ws-tile {
    display: grid;
    place-items: center;
    flex-shrink: 0;
    inline-size: 28px;
    block-size: 28px;
    border-radius: var(--radius-m);
    background: linear-gradient(145deg, var(--ws-tile), color-mix(in srgb, var(--ws-tile) 76%, var(--bg-sidebar)));
    box-shadow: var(--shadow-xs);
    color: var(--badge-solid-text);
    font-size: var(--fs-xs);
    font-weight: 600;
    letter-spacing: -0.01em;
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
  .ws-else {
    display: inline-grid;
    place-items: center;
    flex-shrink: 0;
    min-inline-size: 16px;
    block-size: 16px;
    padding-inline: 4px;
    border-radius: 999px;
    background: var(--badge-solid-needs);
    color: var(--badge-solid-text);
    font-size: var(--fs-xs);
    font-weight: 600;
    font-variant-numeric: tabular-nums;
    line-height: 1;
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
  /* The collapsed Rail: unified 34x32 tile button, attention count on corner. */
  .ws-switch.compact {
    position: relative;
    justify-content: center;
    inline-size: 34px;
    block-size: 32px;
    margin: 0;
    padding: 0;
    background: transparent;
    box-shadow: none;
  }
  .ws-switch.compact:hover {
    background: var(--hover);
    box-shadow: none;
  }
  .ws-switch.compact .ws-tile {
    inline-size: 26px;
    block-size: 26px;
  }
  .ws-switch.compact .ws-else {
    position: absolute;
    inset-block-start: -2px;
    inset-inline-end: -2px;
    box-shadow: 0 0 0 2px var(--bg-sidebar);
  }
  @media (pointer: coarse), (max-width: 640px) {
    .ws-switch:not(.compact) {
      block-size: 52px;
    }
  }
</style>
