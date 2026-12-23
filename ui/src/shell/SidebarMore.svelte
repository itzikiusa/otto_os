<script lang="ts" generics="M extends { id: string; label?: string; icon?: IconName; group?: SidebarGroupId }">
  // The Rail's ONE "More" (lib/sidebarMore.ts): the pages not used lately, in a
  // grouped, labelled menu anchored to its icon (no 15 mystery icons dumped
  // inline). The expanded Navigator folds them inside their sections instead.
  import Icon, { type IconName } from '../lib/components/Icon.svelte';
  import { ctxMenu, type MenuItem } from '../lib/contextmenu.svelte';
  import { foldedFact, navFact } from '../lib/navFact';
  import { SIDEBAR_GROUPS, type SidebarGroupId } from '../lib/sidebar';
  import { navClick } from '../lib/stores/sidePane.svelte';

  let { modules, active = '' }: { modules: M[]; active?: string } = $props();
  const hasActive = $derived(modules.some((m) => m.id === active));
  const fact = $derived(foldedFact(modules.map((m) => m.id)));
  const label = $derived(`More modules (${modules.length}${fact?.spoken ?? ''})`);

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
        const modLabel = m.label ?? m.id;
        items.push({
          label: modLabel,
          icon: m.icon,
          checked: active === m.id,
          hint: navFact(m.id)?.title,
          action: () => navClick(e, m.id, modLabel),
        });
      }
    }
    ctxMenu.showAt(e.currentTarget as HTMLElement, items, {
      filter: modules.length >= 8,
      filterPlaceholder: 'Filter modules…',
    });
  }
</script>

{#if modules.length > 0}
  <div class="sm" data-testid="sidebar-more">
    <button
      type="button"
      class="sm-toggle"
      class:active={hasActive}
      aria-haspopup="menu"
      aria-label={label}
      title={label}
      data-testid="sidebar-more-toggle"
      onclick={openRailMenu}
    >
      <Icon name="more" size={16} />
      {#if fact?.tone === 'needs' && fact.count > 0}
        <span class="sm-badge" aria-hidden="true">{fact.count}</span>
      {:else if fact}
        <span class="sm-dot" class:warn={fact.tone === 'needs'} aria-hidden="true"></span>
      {/if}
    </button>
  </div>
{/if}

<style>
  .sm {
    display: flex;
    flex-direction: column;
    align-items: center;
    inline-size: 34px;
    margin-block-start: var(--sp-2);
    padding-block-start: var(--sp-2);
    border-block-start: 1px solid var(--separator);
  }
  .sm-toggle {
    position: relative;
    display: flex;
    align-items: center;
    justify-content: center;
    inline-size: 34px;
    block-size: 32px;
    padding: 0;
    border: none;
    border-radius: var(--radius-m);
    background: transparent;
    color: var(--text-dim);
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
  .sm-toggle.active {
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
  .sm-dot.warn { background: var(--badge-solid-needs); }
  @media (pointer: coarse) {
    .sm-toggle {
      min-block-size: var(--hit-min);
    }
  }
</style>
