<script lang="ts">
  import { densityRows } from '../gitDensity.svelte';
  // One section of the WIP panel (Unstaged / Untracked / Staged; split out of
  // WipPanel.svelte): a sticky source-list header with the count and the
  // section's bulk actions, then its rows WINDOWED against the panel's shared
  // `.wp-scroll` scroller. The grouped view of a large change (a small one is
  // WipPlainList.svelte): file rows are WipFileRow.svelte, folder rows fold and
  // stage their whole subtree. The panel owns every mutation; this component
  // only renders and reports.
  import type { Attachment } from 'svelte/attachments';
  import type { Snippet } from 'svelte';
  import type { FileChange } from '../../../lib/api/types';
  import type { ListWindow } from '../../../lib/listWindow.svelte';
  import { rowMenu } from '../../../lib/rowMenu';
  import { plural } from '../../../lib/plural';
  import { INT_FMT } from '../../../lib/dateFmt';
  import Icon from '../../../lib/components/Icon.svelte';
  import Badge from '../../../lib/components/Badge.svelte';
  import WipFileRow from './WipFileRow.svelte';
  import { sumLines, type LineCounts, type Row, type TFile, type TFolder, type WipSection } from './wipTree';
  import './wipRows.css';

  type Origin = { section: WipSection; key: string };
  interface Props {
    section: WipSection;
    title: string;
    /** Files in the section (the header count; folders excluded). */
    count: number;
    /** The commit includes filtered-out files too. Bulk actions still use all (visible paths). */
    included?: FileChange[];
    rows: Row[];
    lw: ListWindow;
    open: boolean;
    /** Shown when the section has no rows. */
    empty: string;
    /** Folder rows (tree view) vs a flat list with dimmed directories. */
    tree: boolean;
    selected: (path: string) => boolean;
    partial: Set<string>;
    counts: LineCounts | null;
    collapsed: (node: TFolder) => boolean;
    ontoggle: (node: TFolder) => void;
    onstage: (paths: string[], origin?: Origin) => void;
    ondiscard: (paths: string[], label: string, origin?: Origin) => void;
    onselect: (path: string) => void;
    onfilemenu: (e: MouseEvent, c: FileChange) => void;
    onfoldermenu: (e: MouseEvent, node: TFolder) => void;
    /** Paths the header's bulk actions apply to. */
    all: string[];
    diffId: string;
    /** Extra content under the rows (the untracked-cap note). */
    footer?: Snippet;
    /** Paths whose stage request is in flight: their box waits; `waiting` once it is slow. */
    busy?: Set<string>;
    locked?: boolean;
    waiting?: boolean;
    /** Changed files over 5 MiB, path → bytes (G-096). */
    large?: Record<string, number>;
  }
  let {
    section, title, count, included, rows, lw, open = $bindable(), empty, tree, selected, partial, counts,
    collapsed, ontoggle, onstage, ondiscard, onselect, onfilemenu, onfoldermenu, all, diffId, footer, busy, locked = false, waiting = false, large,
  }: Props = $props();

  const isStaged = $derived(section === 'staged');
  const verb = $derived(isStaged ? 'Unstage' : 'Stage');
  /** The discard wording per section: untracked files are DELETED, the
   *  Unstaged list keeps staged hunks, the Staged list reverts to HEAD. */
  const discardWord = $derived(
    section === 'untracked' ? 'Delete' : section === 'unstaged' ? 'Discard unstaged changes to' : 'Discard changes to',
  );
  const bulkDiscard = $derived(
    section === 'untracked'
      ? 'Delete all untracked files…'
      : section === 'unstaged'
        ? 'Discard all unstaged changes…'
        : 'Discard all included changes…',
  );
  // The confirm names the count (G-002); Included may hold unstaged files ("include all").
  const bulkLabel = $derived(`all ${plural(all.length, all.some(p => p.endsWith('/')) ? 'path' : section === 'untracked' ? 'new file' : section === 'staged' ? 'included file' : 'file')}`);

  /** The right-click menu without a `oncontextmenu` attribute on a div
   *  (`use:rowMenu` is the row's keyboard and touch way into it). */
  const contextMenu = (handler: (e: MouseEvent) => void): Attachment<HTMLElement> => (el) => {
    el.addEventListener('contextmenu', handler);
    return () => el.removeEventListener('contextmenu', handler);
  };

  // Shift-click a box (G-087): the same action for every row from the last
  // clicked one — by index, since that row has usually moved to the other list.
  let anchor: { key: string; i: number } | null = null;
  let shift = false;
  function pick(key: string, paths: string[]): string[] {
    const to = rows.findIndex((r) => r.key === key);
    const from = anchor && shift && to >= 0 ? (rows[anchor.i]?.key !== anchor.key && to < anchor.i ? anchor.i - 1 : anchor.i) : -1;
    anchor = { key, i: to };
    shift = false;
    if (from < 0) return paths;
    const first = Math.min(from, to);
    const span = rows.slice(first, Math.max(from, to) + 1);
    return [...new Set(span.flatMap((r, i) => {
      if (r.node.type === 'file') return [r.node.change.path];
      // Expanded folders already contribute their visible children. Only
      // an explicit folder click or a collapsed row means its whole tree.
      if (r.key !== key && rows[first + i + 1]?.depth > r.depth) return [];
      return r.node.files.map((f) => f.path);
    }))];
  }

  const fmt = (n: number): string => INT_FMT.format(n);
  const lineTotals = $derived(included && counts ? sumLines(included.map(c => c.path), counts) : null);
</script>

{#snippet fileRow(file: TFile, depth: number)}
  {@const path = file.change.path}
  {@const origin = { section, key: `f:${path}` }}
  <WipFileRow
    {file} {section} {depth} dir={tree ? '' : file.dir}
    selected={selected(path)} partial={partial.has(path)} stat={counts?.get(path)} large={large?.[path]}
    disabled={locked || !!busy?.has(path)} waiting={waiting && !!busy?.has(path)} {diffId}
    onstage={(s) => { shift = s; onstage(pick(origin.key, [path]), origin); }}
    onselect={() => onselect(path)}
    ondiscard={() => ondiscard([path], path, origin)}
    onmenu={onfilemenu}
  />
{/snippet}

{#snippet folderRow(node: TFolder, depth: number)}
  {@const key = `d:${node.path}`}
  {@const shut = collapsed(node)}
  {@const n = plural(node.files.length, 'file')}
  <!-- The checkbox stages/unstages EVERY file under the folder (recursively —
       node.files carries the whole subtree) in one call; the name only folds,
       a name click must never mutate the index. -->
  <div use:rowMenu {@attach contextMenu((e) => onfoldermenu(e, node))} class="wp-folder" style:--depth={depth}>
    <label class="wp-check-hit"><input
      type="checkbox"
      class="wp-check"
      checked={isStaged}
      disabled={locked || (!!busy?.size && node.files.some((file) => busy?.has(file.path)))}
      data-row-key={key}
      onclick={(e) => (shift = e.shiftKey)}
      onchange={(e) => { e.currentTarget.checked = isStaged; onstage(pick(key, node.files.map((f) => f.path)), { section, key }); }}
      title="{verb} {node.path}/ ({n})"
      aria-label="{verb} folder {node.path}"
    /></label>
    <button class="wp-fold-name" data-wp-nav={key} onclick={() => ontoggle(node)} title="{node.path}/ ({n})" aria-expanded={!shut}>
      <Icon name={shut ? 'chevronRight' : 'chevronDown'} size={12} />
      <Icon name="folder" size={12} />
      <span class="wp-fold-label" dir="ltr">{node.name}</span>
      <span class="wp-fold-count">{fmt(node.files.length)}</span>
    </button>
    <button
      class="wp-discard"
      title="{discardWord} every file under {node.path}/…"
      aria-label="{section === 'untracked' ? 'Delete' : 'Discard'} folder {node.path}"
      onclick={() => ondiscard(node.files.map((f) => f.path), `${node.path}/ (${n})`, { section, key })}
    >
      <Icon name="trash" size={12} />
    </button>
  </div>
{/snippet}

<div class="wp-section" role="group" data-wp-section={section} aria-label={title}>
  <div class="wp-sec-head">
    <button type="button" class="wp-sec-toggle" data-wp-head={section} onclick={() => (open = !open)} aria-expanded={open}>
      <Icon name={open ? 'chevronDown' : 'chevronRight'} size={12} />
      <span class="wp-sec-title">{title}</span>
      {#if !included}
        <Badge><span class="num">{fmt(count)}</span></Badge>
      {:else if lineTotals?.incomplete}
        <span class="wp-stat" title="Some files are too large, unreadable or missing from the summary">Incomplete line count</span>
      {:else if lineTotals}
        <span class="wp-stat" data-testid="wip-section-lines" title="{fmt(lineTotals.added)} lines added, {fmt(lineTotals.deleted)} deleted">
          <span class="wp-add">+{fmt(lineTotals.added)}</span>
          <span class="wp-del">−{fmt(lineTotals.deleted)}</span>
        </span>
      {/if}
    </button>
    {#if all.length > 0}
      <button
        type="button"
        class="icon-btn wp-sec-btn"
        title="{verb} {bulkLabel}"
        aria-label="{verb} {bulkLabel}"
        disabled={locked}
        onclick={() => onstage(all)}
      >
        <Icon name={isStaged ? 'minus' : 'plus'} size={14} />
      </button>
      <button
        type="button"
        class="icon-btn wp-sec-btn wp-sec-danger"
        title={bulkDiscard}
        aria-label={bulkDiscard}
        onclick={() => ondiscard(all, bulkLabel)}
      >
        <Icon name="trash" size={14} />
      </button>
    {/if}
  </div>
  {#if open}
    {@const win = lw.range(rows.length)}
    {#if rows.length === 0}
      <div class="wp-empty">{empty}</div>
    {/if}
    <div class="wp-rows" data-section={section} {@attach densityRows(lw)}>
      {#if win.top > 0}<div style="height:{win.top}px" aria-hidden="true"></div>{/if}
      {#each rows.slice(win.start, win.end) as r (r.key)}
        {#if r.node.type === 'folder'}
          {@render folderRow(r.node, r.depth)}
        {:else}
          {@render fileRow(r.node, r.depth)}
        {/if}
      {/each}
      {#if win.bottom > 0}<div style="height:{win.bottom}px" aria-hidden="true"></div>{/if}
    </div>
    {@render footer?.()}
  {/if}
</div>

<style>
  .wp-section {
    padding-block-end: 4px;
  }
  /* Source-list header: sticks to the top of the shared scroller while its
     own rows scroll beneath it, so the section you are in is always named. */
  .wp-sec-head {
    position: sticky;
    top: 0;
    z-index: var(--z-sticky);
    display: flex;
    align-items: center;
    gap: 2px;
    min-height: 30px;
    /* End ≥ 6 px: a touch screen's 36 px hit area of the 24 px buttons
       overhangs them by 6 px; less scrolled the Changes list sideways. */
    padding-inline: 6px;
    background: var(--bg);
    border-block-end: 1px solid var(--separator);
  }
  .wp-sec-toggle {
    flex: 1;
    min-width: 0;
    display: flex;
    align-items: center;
    gap: 6px;
    height: 26px;
    padding-inline: 4px;
    border: none;
    border-radius: var(--radius-s);
    background: none;
    color: var(--text-dim);
    font: inherit;
    font-size: var(--fs-s);
    font-weight: 600;
    cursor: pointer;
    text-align: start;
  }
  .wp-sec-toggle:hover {
    color: var(--text);
  }
  .wp-sec-title {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .wp-sec-btn {
    flex-shrink: 0;
    color: var(--text-dim);
  }
  /* Discard waits for the pointer or the keyboard; on touch it is in the commit card's ⋯. */
  .wp-sec-danger { opacity: 0; transition: opacity var(--dur-fast) ease-out; }
  .wp-sec-head:is(:hover, :has(:focus-visible)) .wp-sec-danger { opacity: 1; }
  .wp-sec-danger:hover {
    color: var(--danger);
  }
  @media (hover: none) {
    .wp-sec-danger { display: none; }
  }
  @media (prefers-reduced-motion: reduce) {
    .wp-sec-danger { transition: none; }
  }
  .wp-empty {
    padding: 8px 14px;
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  .wp-stat {
    flex-shrink: 0;
    display: inline-flex;
    gap: 4px;
    font-family: var(--font-mono);
    font-size: var(--fs-xs);
    font-variant-numeric: tabular-nums;
  }
  .wp-add { color: var(--success); }
  .wp-del { color: var(--danger); }

  @media (pointer: coarse) {
    .wp-sec-btn {
      inline-size: 44px;
      block-size: 44px;
    }
  }
  @container wip (max-width: 340px) {
    .wp-stat { display: none; }
  }
</style>
