<script lang="ts">
  import { densityRows } from '../gitDensity.svelte';
  // One section of the WIP panel (Unstaged / Untracked / Staged; split out of
  // WipPanel.svelte): a sticky source-list header with the count and the
  // section's bulk actions, then its rows WINDOWED against the panel's shared
  // `.wp-scroll` scroller. A row is a stage checkbox (checked = staged), a
  // name button (opens the diff) with the status letter, the file name and —
  // in the list view — its dimmed directory, `+/−` line counts, and a
  // discard button revealed on hover / focus / selection. The panel owns
  // every mutation; this component only renders and reports.
  import type { Attachment } from 'svelte/attachments';
  import type { Snippet } from 'svelte';
  import type { FileChange } from '../../../lib/api/types';
  import type { ListWindow } from '../../../lib/listWindow.svelte';
  import { rowMenu } from '../../../lib/rowMenu';
  import { plural } from '../../../lib/plural';
  import { INT_FMT } from '../../../lib/dateFmt';
  import Icon from '../../../lib/components/Icon.svelte';
  import Badge from '../../../lib/components/Badge.svelte';
  import { sumLines, KIND_LETTER, KIND_WORD, type LineCounts, type Row, type TFile, type TFolder, type WipSection } from './wipTree';
  import { isLockfilePath, isManifestPath } from '../gitWorktreeGraphWipInsights';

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
    /** OT-13.16: Copy only staged changes as a reviewable patch. */
    oncopystagedpatch?: () => void;
  }
  let {
    section, title, count, included, rows, lw, open = $bindable(), empty, tree, selected, partial, counts,
    collapsed, ontoggle, onstage, ondiscard, onselect, onfilemenu, onfoldermenu, all, diffId, footer, busy, locked = false, waiting = false, large, oncopystagedpatch,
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

{#snippet kindBadge(kind: FileChange['kind'])}
  <span class="wp-kind k-{kind}" title={KIND_WORD[kind]} aria-hidden="true">{KIND_LETTER[kind]}</span>
  <span class="sr-only">{KIND_WORD[kind]}</span>
{/snippet}

{#snippet fileRow(file: TFile, depth: number)}
  {@const path = file.change.path}
  {@const key = `f:${path}`}
  {@const sel = selected(path)}
  {@const stat = counts?.get(path)}
  {@const folder = path.endsWith('/')}
  {@const ext = file.name.lastIndexOf('.')}
  <div use:rowMenu {@attach contextMenu((e) => onfilemenu(e, file.change))}
    class="wp-file"
    class:selected={sel}
    style:--depth={depth}
  >
    <label class="wp-check-hit"><input
      type="checkbox"
      class="wp-check"
      checked={isStaged}
      disabled={locked || busy?.has(path)}
      data-row-key={key}
      onclick={(e) => (shift = e.shiftKey)}
      onchange={(e) => { e.currentTarget.checked = isStaged; onstage(pick(key, [path]), { section, key }); }}
      title="{verb} (S) — Shift-click: every file from the last one clicked"
      aria-label="{verb} {folder ? 'entire folder ' : ''}{path}"
      aria-keyshortcuts="S"
    /></label>
    <button
      class="wp-name"
      data-wp-nav={key}
      onclick={() => onselect(path)}
      title={file.change.orig_path ? `${file.change.orig_path} → ${path}` : path}
      aria-expanded={sel}
      aria-controls={sel ? diffId : undefined}
    >
      {@render kindBadge(file.change.kind)}
      <span class="wp-fname" dir="ltr">{#if ext > 0}{file.name.slice(0, ext)}<wbr />{file.name.slice(ext)}{:else}{file.name}{/if}</span>
      {#if folder}<span class="wp-folder-label">Entire folder</span>{/if}
      {#if !tree && file.dir}<span class="wp-dir" dir="ltr">{file.dir}</span>{:else}<span class="wp-fill"></span>{/if}
      {#if waiting && busy?.has(path)}<span class="wp-wait" title="Waiting for another git operation in this repository to finish">Waiting…</span>{/if}
      {#if partial.has(path)}
        <!-- Same path in both trees: some hunks staged, some not. -->
        <Badge tone="accent" variant="outline" label="Partial" title="Partially staged" testid="wip-partial" />
      {/if}
      {#if isLockfilePath(path)}
        <Badge tone="neutral" variant="outline" label="Lockfile" title="Dependency lockfile — grouped semantically with its manifest" testid="wip-lockfile" />
      {:else if isManifestPath(path)}
        <Badge tone="neutral" variant="outline" label="Manifest" title="Dependency manifest" testid="wip-manifest" />
      {/if}
      {#if large?.[path]}
        <Badge tone="warn" variant="outline" label="{(large[path] / 1048576).toFixed(0)} MB" title="Large file — leave it out (.gitignore) or track it with Git LFS before committing" testid="wip-large" />
      {/if}
      {#if stat?.incomplete}
        <span class="wp-stat wp-bin" title="Line count unavailable for large or unreadable files">Unavailable</span>
      {:else if stat && (stat.added || stat.deleted)}
        <span class="wp-stat" title="{fmt(stat.added ?? 0)} added, {fmt(stat.deleted ?? 0)} deleted">
          {#if stat.added}<span class="wp-add">+{fmt(stat.added)}</span>{/if}
          {#if stat.deleted}<span class="wp-del">−{fmt(stat.deleted)}</span>{/if}
        </span>
      {:else if stat && stat.added == null}
        <span class="wp-stat wp-bin">binary</span>
      {/if}
    </button>
    <button
      class="wp-discard"
      title="{discardWord} this {folder ? 'entire folder' : 'file'}… (X)"
      aria-keyshortcuts="X"
      aria-label="{section === 'untracked' ? 'Delete' : 'Discard'} {path}"
      onclick={() => ondiscard([path], path, { section, key })}
    >
      <Icon name="trash" size={12} />
    </button>
  </div>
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
      <span class="wp-fold-count num"><Badge label={fmt(node.files.length)} /></span>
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
      {#if isStaged && oncopystagedpatch}
        <button
          type="button"
          class="icon-btn wp-sec-btn"
          title="Copy only staged changes as a reviewable patch"
          aria-label="Copy staged patch"
          data-testid="wip-copy-staged-patch"
          disabled={locked}
          onclick={oncopystagedpatch}
        >
          <Icon name="copy" size={13} />
        </button>
      {/if}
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
    --wp-row-h: var(--git-file-height, 28px);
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
    background: var(--surface);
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
  .wp-sec-danger:hover {
    color: var(--danger);
  }
  .wp-wait {
    flex-shrink: 0;
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .wp-empty {
    padding: 8px 14px;
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  .wp-rows {
    padding-inline: 4px;
    padding-block-start: 2px;
  }

  /* ── Rows (uniform height: the window measures one row's pitch) ───────── */
  .wp-file,
  .wp-folder {
    display: flex;
    align-items: center;
    gap: 6px;
    height: var(--wp-row-h);
    padding-inline: calc(8px + var(--depth, 0) * 14px) 4px;
    border-radius: var(--radius-s);
  }
  .wp-file:hover,
  .wp-folder:hover {
    background: var(--hover);
  }
  .wp-file.selected {
    background: var(--accent-soft);
  }
  .wp-check {
    flex-shrink: 0;
    margin: 0;
  }
  .wp-check-hit {
    display: inline-flex;
    align-items: center;
    justify-content: center;
    min-inline-size: 24px;
    block-size: 100%;
    cursor: pointer;
    flex-shrink: 0;
  }
  .wp-name,
  .wp-fold-name {
    display: flex;
    align-items: center;
    gap: 6px;
    flex: 1;
    min-width: 0;
    height: 100%;
    padding: 0;
    border: none;
    background: transparent;
    color: var(--text);
    font: inherit;
    cursor: pointer;
    text-align: start;
  }
  .wp-name:focus-visible,
  .wp-fold-name:focus-visible {
    outline: 2px solid var(--accent-line-strong);
    outline-offset: -2px;
    border-radius: var(--radius-s);
  }
  /* Filename first and never squeezed out by its directory: the directory
     takes what is left and ellipsizes first. */
  .wp-fname {
    flex: 0 1 auto;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    font-size: var(--fs-m);
    unicode-bidi: isolate;
  }
  .wp-folder-label { font-size: var(--fs-xs); color: var(--text-dim); white-space: nowrap; }
  .wp-dir {
    flex: 1 1 0;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    font-size: var(--fs-s);
    color: var(--text-dim);
    unicode-bidi: isolate;
  }
  .wp-fill {
    flex: 1 1 0;
  }
  .wp-stat {
    flex-shrink: 0;
    display: inline-flex;
    gap: 4px;
    font-family: var(--font-mono);
    font-size: var(--fs-xs);
    font-variant-numeric: tabular-nums;
  }
  .wp-add {
    color: var(--success);
  }
  .wp-del {
    color: var(--danger);
  }
  .wp-bin {
    color: var(--text-dim);
    font-family: inherit;
  }

  /* Status letter: a soft-tinted square, tone by kind (meaning, not decoration;
     the word is in the tooltip and read out by the sr-only label). */
  .wp-kind {
    flex-shrink: 0;
    display: grid;
    place-items: center;
    width: 16px;
    height: 16px;
    border-radius: var(--radius-s);
    font-family: var(--font-mono);
    font-size: var(--fs-xs);
    font-weight: 600;
  }
  .k-modified {
    background: var(--warning-soft);
    color: var(--warning);
  }
  .k-added,
  .k-untracked {
    background: var(--success-soft);
    color: var(--success);
  }
  .k-deleted,
  .k-conflicted {
    background: var(--danger-soft);
    color: var(--danger);
  }
  .k-renamed {
    background: var(--info-soft);
    color: var(--info);
  }

  .wp-discard {
    flex-shrink: 0;
    display: grid;
    place-items: center;
    width: 22px;
    height: 22px;
    padding: 0;
    border: none;
    border-radius: var(--radius-s);
    background: transparent;
    color: var(--text-dim);
    cursor: pointer;
    opacity: 0;
    transition: opacity var(--dur-fast) ease-out;
  }
  .wp-file:hover .wp-discard,
  .wp-file:focus-within .wp-discard,
  .wp-file.selected .wp-discard,
  .wp-folder:hover .wp-discard,
  .wp-folder:focus-within .wp-discard {
    opacity: 1;
  }
  .wp-discard:hover {
    color: var(--danger);
    background: var(--danger-soft);
  }
  /* No hover on touch: the action can't stay hidden behind it. */
  @media (hover: none) {
    .wp-discard {
      opacity: 1;
    }
  }
  @media (prefers-reduced-motion: reduce) {
    .wp-discard {
      transition: none;
    }
  }

  .wp-fold-label {
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    font-size: var(--fs-m);
    font-weight: 500;
  }
  .wp-fold-name :global(svg) {
    flex-shrink: 0;
    color: var(--text-dim);
  }

  .wp-fold-count { margin-inline-start: auto; }

  /* ≤1024px (the graph stacks as an accordion): touch-height rows. */
  @media (max-width: 1024px) {
    .wp-section {
      --wp-row-h: 36px;
    }
    .wp-check {
      width: 17px;
      height: 17px;
    }
    .wp-discard {
      opacity: 1;
      width: 32px;
      height: 32px;
    }
  }
  /* Each checkbox owns its whole target. Keep its trailing edge clear of Open. */
  @media (pointer: coarse) {
    .wp-section {
      --wp-row-h: 44px;
    }
    /* A long common prefix can make adjacent files indistinguishable.
       Use both lines of the existing touch row before truncating. */
    .wp-fname {
      display: -webkit-box;
      -webkit-box-orient: vertical;
      -webkit-line-clamp: 2;
      line-clamp: 2;
      white-space: normal;
      overflow-wrap: anywhere;
      line-height: 1.35;
    }
    .wp-sec-btn {
      inline-size: 44px;
      block-size: 44px;
    }
    .wp-file, .wp-folder { padding-inline-start: min(40px, calc(var(--depth, 0) * 12px)); }
    .wp-check {
      appearance: none;
      display: grid;
      place-items: center;
      inline-size: 44px;
      block-size: 44px;
      background: transparent;
      border: none;
      cursor: pointer;
      padding: 0;
    }
    .wp-check::before {
      grid-area: 1 / 1;
      content: '';
      inline-size: 18px;
      block-size: 18px;
      border-radius: var(--radius-s);
      border: 1px solid var(--text-dim);
    }
    .wp-check:checked::before { background: var(--accent-solid); border-color: var(--accent-solid); }
    .wp-check:checked::after {
      grid-area: 1 / 1;
      content: '';
      inline-size: 6px;
      block-size: 11px;
      border: solid var(--accent-contrast);
      border-width: 0 2px 2px 0;
      transform: translateY(-1px) rotate(45deg);
    }
    .wp-check:focus-visible { outline: 2px solid var(--accent-text); outline-offset: -2px; }
    .wp-discard {
      width: 44px;
      height: 44px;
    }
  }
  /* A narrow pane drops the directory (the tooltip keeps the full path) and
     the line counts before the filename ever ellipsizes. */
  @container wip (max-width: 340px) {
    .wp-dir,
    .wp-stat {
      display: none;
    }
  }
</style>
