<script lang="ts" module>
  export type BodyView = 'pretty' | 'raw' | 'tree' | 'preview';
  const VIEW_LABELS: Record<BodyView, string> = { pretty: 'Pretty', raw: 'Raw', tree: 'Tree', preview: 'Preview' };
</script>

<script lang="ts">
  // One menu for how the response body is shown (Pretty, Raw, Tree, Preview,
  // Wrap lines), and the button that opens its search field.
  import Icon from '../../lib/components/Icon.svelte';
  import { ctxMenu, type MenuItem } from '../../lib/contextmenu.svelte';

  interface Props {
    views: BodyView[];
    view: BodyView;
    onview: (view: BodyView) => void;
    contentType: string | null;
    /** null: nothing to wrap in this view. */
    wrap: boolean | null;
    onwrap: () => void;
    /** null: nothing to search in this view. */
    searching: boolean | null;
    onsearch: () => void;
  }
  let { views, view, onview, contentType, wrap, onwrap, searching, onsearch }: Props = $props();

  function openMenu(e: MouseEvent): void {
    const items: MenuItem[] = views.map((id) => ({ label: VIEW_LABELS[id], checked: id === view, action: () => onview(id) }));
    if (wrap !== null) items.push({ separator: true }, { label: 'Wrap lines', checked: wrap, action: onwrap });
    if (contentType) items.push({ separator: true }, { label: contentType, disabled: true });
    ctxMenu.showAt(e.currentTarget as HTMLElement, items, { align: 'end' });
  }
</script>

<div class="body-tools">
  <button type="button" class="btn small ghost" aria-haspopup="menu" aria-label="Body view: {VIEW_LABELS[view]}" title="How the body is shown" onclick={openMenu}>
    {VIEW_LABELS[view]}<Icon name="chevronDown" size={12} />
  </button>
  {#if searching !== null}
    <button type="button" class="icon-btn body-search" class:active={searching} aria-pressed={searching} aria-label="Search the response" title="Search the response" onclick={onsearch}>
      <Icon name="search" size={14} />
    </button>
  {/if}
</div>

<style>
  .body-tools { display: inline-flex; align-items: center; gap: 2px; }
  .body-search.active { color: var(--accent-text); background: var(--accent-soft); }
  @media (pointer: coarse), (max-width: 640px) {
    .body-tools button { min-block-size: 44px; }
    .body-search { min-inline-size: 44px; }
  }
</style>
