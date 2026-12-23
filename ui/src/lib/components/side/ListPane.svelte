<script lang="ts">
  // A page's LEFT pane (design.md §3 "List pane", §7.3–§7.6):
  //
  //   ┌ name  count ············ [＋] [⋯] ┐  44 px header: ONE primary, the rest under ⋯
  //   │ search (optional, one row)         │   (⋯ starts with "Hide <name> ⌘B"); ⌘F in the pane focuses it
  //   │ filters: Tabs or chips (one row)   │
  //   │ body: SideSection / SideRow / own  │  ↑ ↓ Home End → ← Enter (use:listNav)
  //   └ footer (optional, one row)         ┘
  //
  // `views` replaces the name with a segmented control (Files | Structure);
  // `selection` replaces the whole header while multi-selecting (count,
  // Clear, one action, ⋯). Loading = skeleton rows, error = compact LoadState
  // with Retry, both inside the pane; an EMPTY list is not a ListPane state —
  // ListDetail `empty` drops the pane and the page's EmptyState owns the page.
  // As a ListDetail's `list` the name comes from it; on its own (a pane that
  // is not a list/detail page, or a second-level list inside a page's content:
  // the IDE's Git log) pass `name` — it keeps its own header, has no Hide and
  // never pushes (give it its own ListDetail for that). On a phone, where the
  // page's list is the page, its header moves into PageHeader (☰ · name count
  // · primary · ⋯, or the views in the name's place).
  import { getContext, type Snippet } from 'svelte';
  import Icon, { type IconName } from '../Icon.svelte';
  import LoadState from '../LoadState.svelte';
  import { ctxMenu, type MenuItem } from '../../contextmenu.svelte';
  import { pullToRefresh, type RefreshList } from '../../pullToRefresh';
  import type { ReadIssue } from '../../readIssue';
  import { listNav } from './listNav';
  import { LIST_HOST, type ListDetailCtx } from './context';

  interface Props {
    /** The pane's name (defaults to the ListDetail's). */
    name?: string;
    count?: number | null;
    /** The ONE header action (usually "New"); none when the page's primary does the same. */
    primary?: { icon: IconName; label: string; onclick: () => void; testid?: string };
    /** Optional secondary icon action rendered right before `primary`. */
    secondary?: { icon: IconName; label: string; onclick: () => void; disabled?: boolean; testid?: string };
    /** Everything else, under ⋯ (after "Hide <name> ⌘B"). */
    menu?: () => MenuItem[];
    /** 'search': the ⋯ ends the search row instead, so `views` get the whole header. */
    menuAt?: 'head' | 'search';
    /** A segmented control in place of the name (views AS the header). */
    views?: Snippet;
    /** Multi-select: replaces the header (count · Clear · one action · ⋯). */
    selection?: Snippet;
    /** One search row (`searchRow`, not `search`: a page's own `search` state would shadow it). */
    searchRow?: Snippet;
    /** ⌘F while the search row is put away: the host opens it. */
    onfind?: () => void;
    /** One row of Tabs or chips — never two (Agents, whose list spans
     *  workspaces, adds its scope switch and status counts). */
    filterRow?: Snippet;
    footer?: Snippet;
    loading?: boolean;
    error?: string | null;
    issue?: ReadIssue | null;
    onretry?: () => void;
    onrefresh?: RefreshList;
    /** false: no header row — the page header across the page names the pane
     *  and carries its ⋯ (Settings on desktop, design.md §7.16). */
    head?: boolean;
    /** `nav` for a section nav (Settings), else a labelled aside. */
    as?: 'aside' | 'nav';
    /** Rows selector for the keyboard walk (default [data-side-row]). */
    rows?: string;
    testid?: string;
    children: Snippet;
  }
  let { name, count = null, primary, secondary, menu, menuAt = 'head', views, selection, searchRow, onfind, filterRow, footer, loading = false, error = null, issue, onretry, onrefresh, head = true, as = 'aside', rows, testid, children }: Props = $props();

  const ld = getContext<ListDetailCtx | null | undefined>(LIST_HOST);
  const label = $derived(name ?? ld?.name ?? '');
  const canHide = $derived(!!ld?.canHide);
  const menuInSearch = $derived(menuAt === 'search' && !!searchRow);
  // A phone showing the list as the page: PageHeader draws this header.
  const shownCount = $derived(loading || error ? null : count);
  $effect(() => ld?.setHeader({ name: label, count: shownCount, primary, menu, views }));

  function openMenu(e: MouseEvent): void {
    const items: MenuItem[] = [];
    if (canHide) items.push({ label: `Hide ${label}`, icon: 'sidebar', hint: '⌘B', action: () => ld?.hide() });
    const extra = menu?.() ?? [];
    if (items.length && extra.length) items.push({ separator: true });
    items.push(...extra);
    ctxMenu.showAt(e.currentTarget as HTMLElement, items, { align: 'end' });
  }

  // ⌘F with focus in the pane jumps to its search row (the field's ⌘F hint).
  function findKey(node: HTMLElement): { destroy: () => void } {
    const onKey = (e: KeyboardEvent): void => {
      if (!(e.metaKey || e.ctrlKey) || e.altKey || e.shiftKey || e.key.toLowerCase() !== 'f') return;
      const input = node.querySelector<HTMLInputElement>('.side-pane-search input');
      if (!input) {
        if (onfind) { e.preventDefault(); onfind(); }
        return;
      }
      e.preventDefault();
      input.focus();
      input.select();
    };
    node.addEventListener('keydown', onKey);
    return { destroy: () => node.removeEventListener('keydown', onKey) };
  }
</script>

{#snippet moreButton()}
  {#if canHide || menu}
    <button type="button" class="icon-btn" aria-haspopup="menu" aria-label="{label} actions" title="More" data-testid={testid ? `${testid}-more` : undefined} onclick={openMenu}>
      <Icon name="more" size={16} />
    </button>
  {/if}
{/snippet}

<svelte:element this={as} class="side-list" aria-label={label} data-testid={testid} use:findKey>
  {#if selection}
    <header class="side-pane-head section-divider selecting">{@render selection()}</header>
  {:else if ld?.phoneList || !head}
    <!-- The page header carries name · count · primary · ⋯ (one row on a phone). -->
  {:else}
    <header class="side-pane-head section-divider" class:views={!!views}>
      {#if views}
        <div class="sph-views">{@render views()}</div>
      {:else}
        <h2 class="sph-title">{label}</h2>
        {#if shownCount !== null}<span class="sph-count" aria-label="{shownCount} items">{shownCount}</span>{/if}
        <span class="sph-grow"></span>
      {/if}
      {#if secondary}
        <button
          type="button"
          class="icon-btn"
          aria-label={secondary.label}
          title={secondary.label}
          disabled={secondary.disabled}
          data-testid={secondary.testid}
          onclick={secondary.onclick}
        >
          <Icon name={secondary.icon} size={16} />
        </button>
      {/if}
      {#if primary}
        <button type="button" class="icon-btn sph-primary" aria-label={primary.label} title={primary.label} data-testid={primary.testid} onclick={primary.onclick}>
          <Icon name={primary.icon} size={16} />
        </button>
      {/if}
      {#if !menuInSearch}{@render moreButton()}{/if}
    </header>
  {/if}
  {#if searchRow}<div class="side-pane-search" class:with-tools={menuInSearch}>{@render searchRow()}{#if menuInSearch && !ld?.phoneList && head}{@render moreButton()}{/if}</div>{/if}
  {#if filterRow}<div class="side-pane-filters">{@render filterRow()}</div>{/if}
  <div class="side-pane-body" use:listNav={{ rows }} use:pullToRefresh={onrefresh}>
    {#if loading || error}
      <LoadState what={label.toLowerCase()} {loading} {error} {issue} {onretry} empty variant="compact" rows={6} />
    {:else}
      {@render children()}
    {/if}
  </div>
  {#if footer}<footer class="side-pane-foot">{@render footer()}</footer>{/if}
</svelte:element>
