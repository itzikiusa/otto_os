<script lang="ts">
  import { densityRows } from './gitDensity.svelte';
  // The changed-files tree of a PR — one component, two hosts: the PR
  // workspace's Files panel under the PR list (PrFilesPanel) and the phone's
  // Files picker (DiffFileStepper). Directories are collapsible (single-child chains
  // compressed, see buildNavTree) and show how much of them is viewed; a file
  // row is the Viewed checkbox beside a real button that jumps to the file.
  // Rows are windowed (ListWindow, against the nearest scrolling ancestor), so
  // a 10k-file PR mounts only what is on screen, and ⌘F still sees every row.
  import type { FileDiff } from '../../lib/api/types';
  import Icon from '../../lib/components/Icon.svelte';
  import { plural } from '../../lib/plural';
  import { ListWindow } from '../../lib/listWindow.svelte';
  import { fileRowLabel, fileStat } from '../../lib/diff/diff-model';
  import { fileStatus, type NavDir } from './diff-pr';

  interface Props {
    tree: NavDir;
    /** Files to show (null = all). Dirs with nothing shown beneath are hidden. */
    matchSet: ReadonlySet<string> | null;
    viewed: ReadonlySet<string>;
    commentCounts: ReadonlyMap<string, number>;
    /** The file the reader is on: highlighted, and kept in view while the
     *  pointer is not over the tree. */
    current?: string | null;
    /** Status glyph (added / modified / …) before the name. */
    showStatus?: boolean;
    onjump: (path: string) => void;
    ontoggleviewed: (path: string) => void;
    /** Files picked for an action (⌘/Ctrl-click toggles one via `onpick`). */
    picked?: ReadonlySet<string> | null;
    onpick?: (path: string) => void;
    /** A file row's context menu. */
    onfilemenu?: (e: MouseEvent, path: string) => void;
  }
  let { tree, matchSet, viewed, commentCounts, current = null, showStatus = false, onjump, ontoggleviewed, picked = null, onpick, onfilemenu }: Props = $props();

  let collapsed: Record<string, boolean> = $state.raw({});
  function toggleDir(path: string): void {
    collapsed = { ...collapsed, [path]: !collapsed[path] };
  }

  /** Static per-(tree, matchSet) index: file count per dir + bottom-up ancestor
   *  dir paths for each matching file, so viewed toggles don't re-walk the tree. */
  const dirMeta = $derived.by(() => {
    const m = matchSet;
    const totals = new Map<string, number>();
    const ancestorsByFile = new Map<string, string[]>();
    const matchingFiles: string[] = [];
    const walk = (d: NavDir, stack: string[]): number => {
      const nextStack = d.path === '' ? stack : [...stack, d.path];
      let total = 0;
      for (const f of d.files) {
        if (m !== null && !m.has(f.path)) continue;
        total++;
        matchingFiles.push(f.path);
        ancestorsByFile.set(f.path, nextStack);
      }
      for (const sub of d.dirs) {
        total += walk(sub, nextStack);
      }
      totals.set(d.path, total);
      return total;
    };
    walk(tree, []);
    return { totals, ancestorsByFile, matchingFiles };
  });

  /** Per dir: files shown beneath it and how many of those are viewed. */
  const dirStats = $derived.by(() => {
    const { totals, ancestorsByFile, matchingFiles } = dirMeta;
    const viewedByDir = new Map<string, number>();
    if (viewed.size <= matchingFiles.length) {
      for (const path of viewed) {
        const anc = ancestorsByFile.get(path);
        if (!anc) continue;
        for (const dirPath of anc) viewedByDir.set(dirPath, (viewedByDir.get(dirPath) ?? 0) + 1);
      }
    } else {
      for (const path of matchingFiles) {
        if (!viewed.has(path)) continue;
        const anc = ancestorsByFile.get(path);
        if (!anc) continue;
        for (const dirPath of anc) viewedByDir.set(dirPath, (viewedByDir.get(dirPath) ?? 0) + 1);
      }
    }
    const out = new Map<string, { total: number; viewed: number }>();
    for (const [dirPath, total] of totals) {
      out.set(dirPath, { total, viewed: viewedByDir.get(dirPath) ?? 0 });
    }
    return out;
  });

  // The tree as the flat list of VISIBLE rows (folded dirs and filtered-out
  // files skipped). Dir and file rows share one fixed pitch (CSS) so the
  // window math is exact.
  type Row =
    | { kind: 'dir'; d: NavDir; depth: number; key: string; parentKey: string | null }
    | { kind: 'file'; f: FileDiff; depth: number; key: string; parentKey: string | null };
  const rows = $derived.by(() => {
    const out: Row[] = [];
    const m = matchSet;
    const stats = dirStats;
    const shut = collapsed;
    const walk = (d: NavDir, depth: number, parentKey: string | null): void => {
      for (const sub of d.dirs) {
        if (m !== null && !stats.get(sub.path)?.total) continue;
        const key = `d:${sub.path}`;
        out.push({ kind: 'dir', d: sub, depth, key, parentKey });
        if (!shut[sub.path]) walk(sub, depth + 1, key);
      }
      for (const f of d.files) {
        if (m !== null && !m.has(f.path)) continue;
        out.push({ kind: 'file', f, depth, key: `f:${f.path}`, parentKey });
      }
    };
    walk(tree, 0, null);
    return out;
  });
  let rowsHost: HTMLDivElement | null = $state(null);
  let activeKey = $state<string | null>(null);
  const focusableKey = $derived(
    (activeKey && rows.some((r) => r.key === activeKey) ? activeKey : null) ??
      (current && rows.some((r) => r.key === `f:${current}`) ? `f:${current}` : null) ??
      rows[0]?.key ??
      null,
  );
  function focusRowAt(idx: number): void {
    const row = rows[idx];
    if (!row) return;
    activeKey = row.key;
    win.reveal(idx);
    queueMicrotask(() => {
      const btn = rowsHost?.querySelector<HTMLElement>(`[data-nav-key="${CSS.escape(row.key)}"]`);
      btn?.focus();
      btn?.scrollIntoView({ block: 'nearest' });
    });
  }
  /** Arrow keys move between the rows' buttons (roving tabindex); the
   *  container is a labelled group of buttons, not a tree. */
  function keys(n: HTMLElement): () => void {
    n.addEventListener('keydown', onTreeKeydown);
    return () => n.removeEventListener('keydown', onTreeKeydown);
  }
  function onTreeKeydown(e: KeyboardEvent): void {
    const target = e.target as HTMLElement | null;
    const navEl = target?.closest<HTMLElement>('[data-nav-key]');
    if (!navEl || e.metaKey || e.ctrlKey || e.altKey) return;
    const key = navEl.dataset.navKey;
    const idx = rows.findIndex((r) => r.key === key);
    if (idx < 0) return;
    const row = rows[idx];
    if (e.key === 'ArrowDown') {
      e.preventDefault();
      if (idx + 1 < rows.length) focusRowAt(idx + 1);
    } else if (e.key === 'ArrowUp') {
      e.preventDefault();
      if (idx > 0) focusRowAt(idx - 1);
    } else if (e.key === 'Home') {
      e.preventDefault();
      if (rows.length > 0) focusRowAt(0);
    } else if (e.key === 'End') {
      e.preventDefault();
      if (rows.length > 0) focusRowAt(rows.length - 1);
    } else if (e.key === 'ArrowRight' && row.kind === 'dir') {
      e.preventDefault();
      if (collapsed[row.d.path]) toggleDir(row.d.path);
      else if (idx + 1 < rows.length) focusRowAt(idx + 1);
    } else if (e.key === 'ArrowLeft') {
      e.preventDefault();
      if (row.kind === 'dir' && !collapsed[row.d.path]) {
        toggleDir(row.d.path);
      } else if (row.parentKey) {
        const pIdx = rows.findIndex((r) => r.key === row.parentKey);
        if (pIdx >= 0) focusRowAt(pIdx);
      }
    }
  }
  const win = new ListWindow('.nav-file, .nav-dir-row', { min: 200, overscan: 15 });
  const range = $derived(win.range(rows.length));
  $effect(() => win.findRows(() => null, () => rows, (r) => (r.kind === 'dir' ? r.d.label : (r.f.path.split('/').pop() ?? ''))));

  // Follow the reader — never while the pointer is over the tree (rows would
  // move under the cursor).
  let hovering = false;
  function trackHover(el: HTMLElement): () => void {
    const on = (): void => { hovering = true; };
    const off = (): void => { hovering = false; };
    el.addEventListener('pointerenter', on);
    el.addEventListener('pointerleave', off);
    return () => {
      el.removeEventListener('pointerenter', on);
      el.removeEventListener('pointerleave', off);
    };
  }
  $effect(() => {
    const cur = current;
    if (!cur || hovering) return;
    const i = rows.findIndex((r) => r.kind === 'file' && r.f.path === cur);
    if (i >= 0) win.reveal(i);
  });

  function baseName(path: string): string {
    return path.split('/').pop() ?? path;
  }
</script>

{#snippet fileRow(file: FileDiff, depth: number)}
  {@const stats = fileStat(file)}
  {@const cCount = commentCounts.get(file.path) ?? 0}
  {@const isViewed = viewed.has(file.path)}
  {@const st = showStatus ? fileStatus(file) : null}
  <!-- A plain box holding TWO controls side by side — the "viewed" checkbox and
       a real button that jumps to the file — so nothing interactive nests
       inside a role=button. -->
  <div
    class="nav-file"
    class:nav-file-viewed={isViewed}
    class:nav-file-current={current === file.path}
    class:nav-file-picked={!!picked?.has(file.path)}
    style="padding-inline-start: {8 + depth * 12}px"
    title={file.path}
  >
    <span class="nav-viewed-cb">
      <input
        type="checkbox"
        checked={isViewed}
        title={isViewed ? 'Viewed — untick to reopen' : 'Mark as viewed'}
        onchange={() => ontoggleviewed(file.path)}
        aria-label="Mark {file.path} as viewed"
      />
    </span>
    <button class="nav-file-open" data-nav-key={`f:${file.path}`} tabindex={focusableKey === `f:${file.path}` ? 0 : -1} aria-label={fileRowLabel(file.path, st?.label ?? null, stats.add, stats.del, cCount, isViewed, !!picked?.has(file.path))} aria-current={current === file.path ? 'true' : undefined}
      onfocus={() => (activeKey = `f:${file.path}`)}
      onclick={(e) => ((e.metaKey || e.ctrlKey) && onpick ? onpick(file.path) : onjump(file.path))}
      oncontextmenu={onfilemenu ? (e) => onfilemenu(e, file.path) : undefined}>
      {#if st}<span class="nav-st st-{st.kind}" title={st.label} aria-hidden="true">{st.glyph}</span>{/if}
      <span class="nav-file-path"><span class="nav-base">{baseName(file.path)}</span></span>
      {#if cCount > 0}
        <span class="nav-comment-badge" title={plural(cCount, 'comment')}><Icon name="comment" size={12} />{cCount}</span>
      {/if}
      <span class="nav-file-stats">
        <span class="add">+{stats.add}</span>
        <span class="del">−{stats.del}</span>
      </span>
    </button>
    {#if onfilemenu}
      <button
        type="button"
        class="nav-file-more"
        aria-label="Actions for {file.path}"
        title="Actions for {file.path}"
        onclick={(e) => { e.stopPropagation(); onfilemenu(e, file.path); }}
      ><Icon name="more" size={12} /></button>
    {/if}
  </div>
{/snippet}

{#snippet dirRow(sub: NavDir, depth: number)}
  {@const s = dirStats.get(sub.path)}
  <button
    class="nav-dir-row"
    class:nav-dir-done={!!s && s.total > 0 && s.viewed === s.total}
    data-nav-key={`d:${sub.path}`}
    tabindex={focusableKey === `d:${sub.path}` ? 0 : -1}
    style="padding-inline-start: {8 + depth * 12}px"
    aria-expanded={!collapsed[sub.path]}
    onfocus={() => (activeKey = `d:${sub.path}`)}
    onclick={() => toggleDir(sub.path)}
    title="{sub.path}{s ? ` · ${s.viewed}/${s.total} viewed` : ''}"
  >
    <span class="nav-dir-chevron">
      <Icon name={collapsed[sub.path] ? 'chevronRight' : 'chevronDown'} size={12} />
    </span>
    <Icon name="folder" size={12} />
    <span class="nav-dir-label">{sub.label}</span>
    {#if s && s.viewed > 0}
      <span class="nav-dir-count">{#if s.viewed === s.total}<Icon name="check" size={12} />{:else}{s.viewed}/{s.total}{/if}</span>
    {/if}
  </button>
{/snippet}

<div class="nav-rows" bind:this={rowsHost} role="group" aria-label="Changed files" tabindex="-1" {@attach keys} {@attach densityRows(win)} {@attach trackHover}>
  {#if range.top > 0}<div style="height:{range.top}px" aria-hidden="true"></div>{/if}
  {#each rows.slice(range.start, range.end) as r (r.key)}
    {#if r.kind === 'dir'}
      {@render dirRow(r.d, r.depth)}
    {:else}
      {@render fileRow(r.f, r.depth)}
    {/if}
  {/each}
  {#if range.bottom > 0}<div style="height:{range.bottom}px" aria-hidden="true"></div>{/if}
</div>

<style>
  /* One fixed pitch for dir and file rows: the tree is windowed (ListWindow
     measures it from a rendered row), so every row must be the same height. */
  .nav-dir-row,
  .nav-file {
    height: var(--git-file-height, 26px);
    box-sizing: border-box;
    overflow: hidden;
  }
  .nav-dir-row {
    display: flex;
    align-items: center;
    gap: 4px;
    padding-block: 2px;
    padding-inline-end: 8px;
    inline-size: 100%;
    border: 0;
    background: transparent;
    font: inherit;
    font-size: var(--fs-xs);
    text-align: start;
    cursor: pointer;
    color: var(--text-dim);
    min-width: 0;
    white-space: nowrap;
  }
  .nav-dir-row:hover {
    background: var(--hover);
    color: var(--text);
  }
  .nav-dir-chevron {
    display: flex;
    align-items: center;
    flex-shrink: 0;
  }
  .nav-dir-label {
    flex: 1;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    font-weight: 600;
  }
  .nav-dir-count {
    flex: none;
    display: inline-flex;
    align-items: center;
    font-size: var(--fs-xs);
    font-variant-numeric: tabular-nums;
    font-weight: 400;
  }
  .nav-dir-done .nav-dir-count { color: var(--success); }
  .nav-file {
    display: flex;
    align-items: center;
    gap: 4px;
    padding-block: 4px;
    padding-inline-end: 8px;
    font-size: var(--fs-xs);
    color: var(--text);
    border-inline-start: 2px solid transparent;
    transition: background var(--dur-fast);
    min-width: 0;
  }
  .nav-file:hover {
    background: var(--hover);
  }
  .nav-file.nav-file-viewed .nav-file-path {
    color: var(--text-dim);
  }
  .nav-file.nav-file-viewed .nav-base {
    font-weight: 400;
  }
  .nav-file-more {
    flex: none;
    display: inline-flex;
    align-items: center;
    justify-content: center;
    width: 20px;
    height: 20px;
    padding: 0;
    border: 0;
    border-radius: var(--radius-s);
    background: transparent;
    color: var(--text-dim);
    cursor: pointer;
  }
  .nav-file-more:hover,
  .nav-file-more:focus-visible {
    background: var(--hover);
    color: var(--text);
  }
  .nav-file.nav-file-picked { background: var(--accent-faint); }
  .nav-file.nav-file-current {
    opacity: 1;
    background: var(--accent-soft);
    border-inline-start-color: var(--accent-solid);
  }
  /* The file-jump button fills the row beside the checkbox. */
  .nav-file-open {
    flex: 1;
    min-width: 0;
    display: flex;
    align-items: center;
    gap: 4px;
    block-size: 100%;
    padding: 0;
    border: 0;
    background: transparent;
    color: inherit;
    font: inherit;
    font-size: var(--fs-xs);
    text-align: start;
    cursor: pointer;
  }
  .nav-viewed-cb {
    flex-shrink: 0;
    display: flex;
    align-items: center;
  }
  .nav-viewed-cb input[type='checkbox'] {
    width: 12px;
    height: 12px;
    cursor: pointer;
    accent-color: var(--accent);
  }
  .nav-st { flex: none; width: 10px; text-align: center; font-family: var(--font-mono); color: var(--text-dim); }
  .nav-st.st-added { color: var(--success); }
  .nav-st.st-deleted { color: var(--danger); }
  .nav-st.st-renamed { color: var(--info); }
  .nav-file-path {
    flex: 1;
    overflow: hidden;
    white-space: nowrap;
    text-overflow: ellipsis;
    min-width: 0;
    line-height: 1.3;
  }
  .nav-base {
    font-weight: 600;
    font-size: var(--fs-xs);
  }
  .nav-file-stats {
    display: flex;
    gap: 4px;
    flex-shrink: 0;
    font-size: var(--fs-xs);
  }
  .nav-comment-badge {
    flex-shrink: 0;
    display: inline-flex;
    align-items: center;
    gap: 2px;
    font-size: var(--fs-xs);
    color: var(--accent-text);
    white-space: nowrap;
  }
  .add {
    color: var(--success);
    font-weight: 600;
    font-size: var(--fs-xs);
  }
  .del {
    color: var(--danger);
    font-weight: 600;
    font-size: var(--fs-xs);
  }

  @media (max-width: 1024px) {
    .nav-file { font-size: var(--fs-m); padding-block: 8px; height: 38px; }
    .nav-base { font-size: var(--fs-m); }
    .nav-dir-row { font-size: var(--fs-m); padding-block: 6px; height: 38px; }
    .nav-file-stats { font-size: var(--fs-s); }
    .add, .del { font-size: var(--fs-m); }
    /* "Mark as viewed" checkbox: 12px is below the touch minimum. */
    .nav-viewed-cb input[type='checkbox'] { width: 18px; height: 18px; }
  }
</style>
