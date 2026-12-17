<script lang="ts" module>
  import { ctxMenu, type MenuItem } from '../contextmenu.svelte';
  import { pagePrefs, type ViewCustomization } from '../stores/pagePrefs.svelte';

  export type { ViewCustomization, ViewActionDef, ViewOptionDef } from '../stores/pagePrefs.svelte';

  /** Shared with headers that put customization in their overflow menu. */
  export function customizeViewItems({ pageId, actions = [], defaultActions, views = [], fallbackView = views[0]?.id ?? '' }: ViewCustomization): MenuItem[] {
    const items: MenuItem[] = [];
    if (actions.length) {
      const pinnedSet = new Set(pagePrefs.pinnedActions(pageId, defaultActions));
      items.push(
        { label: 'Toolbar actions', disabled: true },
        ...actions.map(({ id, label }) => ({ label, checked: pinnedSet.has(id), action: () => pagePrefs.toggleAction(pageId, id, defaultActions) })),
      );
    }
    if (views.length) {
      const selected = pagePrefs.defaultView(pageId, fallbackView, views);
      if (items.length) items.push({ separator: true });
      items.push(
        { label: 'Default view on open', disabled: true },
        ...views.map(({ id, label }) => ({ label, checked: selected === id, action: () => pagePrefs.setDefaultView(pageId, id) })),
      );
    }
    if (items.length) {
      items.push(
        { separator: true },
        { label: 'Reset to defaults', icon: 'undo', action: () => pagePrefs.resetPage(pageId) },
      );
    }
    return items;
  }
</script>

<script lang="ts">
  import Icon from './Icon.svelte';

  const options: ViewCustomization = $props();
  let menuSequence = $state(-1);
  const expanded = $derived(ctxMenu.open && menuSequence === ctxMenu.seq);
  $effect(() => {
    if (!expanded) return;
    document.body.classList.add('customize-menu-open');
    return () => document.body.classList.remove('customize-menu-open');
  });

  function openMenu(event: MouseEvent): void {
    const items = customizeViewItems(options);
    ctxMenu.showAt(event.currentTarget as HTMLElement, items, {
      align: 'end',
      filter: items.length > 10,
      filterPlaceholder: 'Filter choices…',
    });
    menuSequence = ctxMenu.seq;
  }
</script>

{#if options.actions?.length || options.views?.length}
  <button
    type="button"
    class="btn ghost sm customize-btn"
    aria-label="Customize view"
    title="Customize view"
    aria-haspopup="menu"
    aria-expanded={expanded}
    data-icon="sliders"
    data-customize-view
    data-label="Customize view"
    data-keep
    onclick={openMenu}
  >
    <Icon name="sliders" size={14} /><span class="cust-lbl">Customize</span>
  </button>
{/if}

<style>
  .customize-btn {
    block-size: var(--chrome-control-h);
    padding-inline: var(--sp-3);
    font-size: var(--fs-s);
  }
  @media (max-width: 900px) { /* ui-guards: allow — toolbar label density */
    .cust-lbl { display: none; }
    .customize-btn { min-inline-size: var(--chrome-control-h); }
  }
</style>
