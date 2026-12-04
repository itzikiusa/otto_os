<script lang="ts" generics="M extends { id: string; label?: string; icon?: IconName; group?: SidebarGroupId }">
  // The ONE "More" row under the sidebar's shown modules (lib/sidebarMore.ts):
  // in the Navigator it expands the rest in place (remembered per device in
  // stores/navUsage); in the collapsed Rail it opens a grouped, labelled menu
  // anchored to the More icon (no 15 mystery icons dumped inline).
  import { untrack, type Snippet } from 'svelte';
  import Icon, { type IconName } from '../lib/components/Icon.svelte';
  import { ctxMenu, type MenuItem } from '../lib/contextmenu.svelte';
  import { navBadge } from '../lib/navBadge';
  import { SIDEBAR_GROUPS, type SidebarGroupId } from '../lib/sidebar';
  import { navUsage } from '../lib/stores/navUsage.svelte';
  import { navClick } from '../lib/stores/sidePane.svelte';

  let { modules, row, active = '', rail = false }: { modules: M[]; row: Snippet<[M]>; active?: string; rail?: boolean } = $props();
  const open = $derived(navUsage.moreOpen);
  const hasActive = $derived(modules.some((m) => m.id === active));
  const moreBadge = $derived.by(() => {
    let needs = 0;
    let working = 0;
    for (const m of modules) {
      const b = navBadge(m.id);
      if (b?.tone === 'needs') needs += b.count;
      else if (b) working += b.count;
    }
    if (needs > 0) return { tone: 'needs' as const, count: needs };
    if (working > 0) return { tone: 'working' as const, count: working };
    return null;
  });

  // In the expanded Navigator, landing on a module inside More reveals it in place.
  $effect(() => {
    const id = active;
    if (!rail && untrack(() => modules.some((m) => m.id === id))) navUsage.revealMore();
  });

  const railStatus = $derived(
    moreBadge?.tone === 'needs'
      ? `, ${moreBadge.count} needing attention`
      : moreBadge?.tone === 'working'
        ? `, ${moreBadge.count} running`
        : '',
  );
  const label = $derived(
    rail
      ? `More modules (${modules.length}${railStatus})`
      : open
        ? 'Show fewer modules'
        : `Show ${modules.length} more modules`,
  );

  function openRailMenu(e: MouseEvent): void {
    const byGroup = new Map<string, M[]>();
    for (const m of modules) {
      const g = m.group ?? 'other';
      const arr = byGroup.get(g) ?? [];
      arr.push(m);
      byGroup.set(g, arr);
    }
    const orderedKeys: string[] = [
      ...SIDEBAR_GROUPS.map((g) => g.id).filter((id) => byGroup.has(id)),
      ...[...byGroup.keys()].filter((k) => !SIDEBAR_GROUPS.some((g) => g.id === k)),
    ];
    const items: MenuItem[] = [];
    for (const gId of orderedKeys) {
      const list = byGroup.get(gId) ?? [];
      if (!list.length) continue;
      if (items.length > 0) items.push({ separator: true });
      const gLabel = SIDEBAR_GROUPS.find((g) => g.id === gId)?.label;
      if (gLabel && orderedKeys.length > 1) {
        items.push({ label: gLabel, disabled: true });
      }
      for (const m of list) {
        const b = navBadge(m.id);
        const modLabel = m.label ?? m.id;
        items.push({
          label: modLabel,
          icon: m.icon,
          checked: active === m.id,
          hint: b?.title,
          action: () => navClick(e, m.id, modLabel),
        });
      }
    }
    ctxMenu.showAt(e.currentTarget as HTMLElement, items, {
      filter: modules.length >= 8,
      filterPlaceholder: 'Filter modules…',
    });
  }

  function onToggle(e: MouseEvent): void {
    if (rail) openRailMenu(e);
    else navUsage.toggleMore();
  }
</script>

{#if modules.length > 0}
  <div class="sm" class:rail data-testid="sidebar-more">
    <button
      type="button"
      class="sm-toggle"
      class:active={rail && hasActive}
      aria-expanded={rail ? undefined : open}
      aria-haspopup={rail ? 'menu' : undefined}
      aria-label={label}
      title={label}
      data-testid="sidebar-more-toggle"
      onclick={onToggle}
    >
      {#if rail}
        <Icon name="more" size={16} />
        {#if moreBadge?.tone === 'needs'}
          <span class="sm-badge" aria-hidden="true">{moreBadge.count}</span>
        {:else if moreBadge}
          <span class="sm-dot" aria-hidden="true"></span>
        {/if}
      {:else}
        <Icon name="more" size={16} />
        <span class="sm-label">More</span>
        <span class="sm-count">{modules.length}</span>
        <Icon name={open ? 'chevronDown' : 'chevronRight'} size={12} />
      {/if}
    </button>
    {#if !rail && open}
      {#each modules as m (m.id)}
        {@render row(m)}
      {/each}
    {/if}
  </div>
{/if}

<style>
  .sm {
    display: flex;
    flex-direction: column;
    margin-block-start: var(--sp-3);
    padding-block-start: var(--sp-2);
    border-block-start: 1px solid var(--separator);
  }
  .sm.rail {
    align-items: center;
    margin-block-start: var(--sp-2);
    padding-block-start: var(--sp-2);
    border-block-start: 1px solid var(--separator);
    inline-size: 34px;
  }
  .sm-toggle {
    position: relative;
    display: flex;
    align-items: center;
    gap: 10px;
    inline-size: 100%;
    block-size: 30px;
    padding-inline: 10px 8px;
    border: none;
    border-radius: var(--radius-m);
    background: transparent;
    color: var(--text-dim);
    font-size: var(--fs-m);
    font-weight: 500;
    text-align: start;
    cursor: pointer;
    transition: background var(--dur-fast) ease-out, color var(--dur-fast) ease-out;
  }
  .sm-toggle:hover {
    background: var(--hover);
    color: var(--text);
  }
  .sm-toggle:focus-visible {
    outline: 2px solid var(--accent-text);
    outline-offset: -2px;
  }
  .sm.rail .sm-toggle {
    justify-content: center;
    inline-size: 34px;
    block-size: 32px;
    padding: 0;
  }
  .sm.rail .sm-toggle.active {
    background: var(--sel-fill);
    box-shadow: var(--sel-edge);
    color: var(--text);
  }
  .sm-badge {
    position: absolute;
    inset-block-start: -2px;
    inset-inline-end: -2px;
    min-inline-size: 16px;
    block-size: 16px;
    padding-inline: 4px;
    border-radius: 999px;
    background: var(--badge-solid-needs);
    color: var(--badge-solid-text);
    box-shadow: 0 0 0 2px var(--bg-sidebar);
    font-size: var(--fs-xs);
    font-weight: 600;
    font-variant-numeric: tabular-nums;
    line-height: 1;
    display: grid;
    place-items: center;
  }
  .sm-dot {
    position: absolute;
    inset-block-start: 2px;
    inset-inline-end: 2px;
    inline-size: 8px;
    block-size: 8px;
    border-radius: 50%;
    background: var(--status-working);
    box-shadow: 0 0 0 2px var(--bg-sidebar);
  }
  .sm-label {
    flex: 1;
  }
  .sm-count {
    font-size: var(--fs-xs);
    font-variant-numeric: tabular-nums;
  }
  @media (pointer: coarse) {
    .sm-toggle {
      min-block-size: var(--hit-min);
    }
  }
</style>
