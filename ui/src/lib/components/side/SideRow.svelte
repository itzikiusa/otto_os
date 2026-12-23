<script lang="ts">
  // One row of a list pane (design.md §3, §7.10; sidebars redesign "SideRow")
  // — one look for every list, tree and nav: 8 px radius, text 16 px in,
  // selected = the raised --sel-fill pill + bold title, hover = --hover,
  // keyboard focus = an inset ring, disabled = --disabled-opacity, drag-over =
  // ring + --accent-soft, checked = an accent check box + the selected fill.
  //
  //   line      30 px: [twisty] · 16 px icon / status glyph · title · trailing
  //   two-line  48 px: `meta` adds one dim line under the title
  //   tree      `depth` indents 16 px a level; the twisty has its own 16 px
  //             column, so a level's icons line up with or without one
  //
  // On hover / focus, and on the selected row, the trailing meta gives way to
  // `actions` (≤ 2 icon buttons) and the ⋯ of `menu` (touch: the selected
  // row only); at rest they fold away but stay in the DOM.
  //
  // The whole row is one button (Enter / Space opens). Its actions are `menu`:
  // the ⋯ on hover / focus, right-click, long-press and the ContextMenu key
  // all open the same ctxMenu. Lists mark the open row aria-current="true";
  // a tree passes `tree` (treeitem + aria-selected / aria-level). Trees and
  // virtual lists that draw their own rows use the same global classes
  // (app.css "Side surfaces": .side-row, .selected, --side-depth).
  import type { Snippet } from 'svelte';
  import Icon, { type IconName } from '../Icon.svelte';
  import StatusGlyph, { type GlyphStatus } from '../StatusGlyph.svelte';
  import { ctxMenu, type MenuItem } from '../../contextmenu.svelte';
  import { rowMenu } from '../../rowMenu';

  interface Props {
    title: string;
    icon?: IconName;
    /** A leading status glyph in place of the icon (say it in meta / trailing too). */
    status?: GlyphStatus;
    /** Second, dim line: the row becomes two-line (48 px). */
    meta?: string;
    selected?: boolean;
    /** Multi-select: checked rows show a check and the fill. */
    checked?: boolean;
    /** Tree indent level (0 = top). */
    depth?: number;
    /** A tree node: true / false draws the twisty; undefined = a leaf. */
    expanded?: boolean;
    ontoggle?: () => void;
    /** Tree semantics (treeitem, aria-selected, aria-level). */
    tree?: boolean;
    /** Count, badge, status word — never colour alone. */
    trailing?: Snippet;
    /** Up to two 24 px icon buttons shown in the trailing's place on hover / focus. */
    actions?: Snippet;
    disabled?: boolean;
    /** A drop target under a drag. */
    dragover?: boolean;
    menu?: () => MenuItem[];
    tip?: string;
    testid?: string;
    onclick: (e: MouseEvent) => void;
  }
  let { title, icon, status, meta, selected = false, checked, depth = 0, expanded, ontoggle, tree = false, trailing, actions, disabled = false, dragover = false, menu, tip, testid, onclick }: Props = $props();

  /** A cut-off title says itself on hover (an explicit `tip` wins). */
  function tipIfClipped(e: MouseEvent & { currentTarget: HTMLButtonElement }): void {
    if (tip) return;
    const el = e.currentTarget.querySelector<HTMLElement>('.side-row-title');
    if (el && el.scrollWidth > el.clientWidth) e.currentTarget.title = title;
    else e.currentTarget.removeAttribute('title');
  }

  function openMenu(e: MouseEvent): void {
    if (!menu) return;
    e.preventDefault();
    ctxMenu.show(e, menu());
  }
</script>

<div class="side-row" class:two-line={!!meta} class:selected={selected || checked} class:tree={tree || expanded !== undefined} class:has-twisty={expanded !== undefined} class:has-acts={Boolean(actions || menu)} class:disabled class:is-disabled={disabled} class:drag-over={dragover} style:--side-depth={depth} data-testid={testid}>
  {#if expanded !== undefined}
    <button type="button" class="side-twisty" tabindex="-1" aria-label="{expanded ? 'Collapse' : 'Expand'} {title}" title="{expanded ? 'Collapse' : 'Expand'} {title}" data-side-toggle onclick={() => ontoggle?.()}>
      <Icon name={expanded ? 'chevronDown' : 'chevronRight'} size={12} />
    </button>
  {/if}
  <button
    type="button"
    class="side-row-main"
    data-side-row
    {disabled}
    title={tip}
    role={tree ? 'treeitem' : undefined}
    aria-selected={tree ? selected : undefined}
    aria-level={tree ? depth + 1 : undefined}
    aria-expanded={expanded}
    aria-current={!tree && selected ? 'true' : undefined}
    {onclick}
    onmouseenter={tipIfClipped}
    oncontextmenu={menu ? openMenu : undefined}
    use:rowMenu
  >
    {#if checked !== undefined}<span class="side-check" class:on={checked}>{#if checked}<Icon name="check" size={12} />{/if}</span>{:else if status}<StatusGlyph {status} />{:else if icon}<Icon name={icon} size={16} />{/if}
    <span class="side-row-text">
      <span class="side-row-title" dir="auto">{title}</span>
      {#if meta}<span class="side-row-meta" dir="auto">{meta}</span>{/if}
    </span>
    {#if trailing}<span class="side-row-trailing">{@render trailing()}</span>{/if}
  </button>
  {#if actions || menu}
    <span class="side-row-acts">
      {@render actions?.()}
      {#if menu}
        <button type="button" class="icon-btn side-row-more" tabindex="-1" aria-label="{title} actions" title="More" onclick={openMenu}>
          <Icon name="more" size={14} />
        </button>
      {/if}
    </span>
  {/if}
</div>
