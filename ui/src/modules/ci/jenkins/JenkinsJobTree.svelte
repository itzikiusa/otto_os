<script lang="ts">
  // Virtualized Jenkins job tree (items 7, 16, 17):
  // - Uses single-pass bottom-up visibleRows + VirtualList so large job trees
  //   only mount the visible window (+ overscan).
  // - Preserves full tree keyboard navigation (↑/↓/Home/End/←/→/Enter/Space)
  //   across virtualized rows via pinnedIndex + scrollIndex.
  // - Supports per-folder & root pagination ("Load more" past child 500) and
  //   surfaces stale-refresh errors inline without hiding the populated tree.
  // - Above the tree, the groups of DESIGN §3 (jobGroups.ts): Waiting for
  //   input, Pinned, Recent, then the All jobs header; each folds and the
  //   console keeps which. A pin toggle on a job's row (hover / focus, and its
  //   menu). The list's scroll position is handed back to the console to keep.
  import { tick } from 'svelte';
  import LoadState from '../../../lib/components/LoadState.svelte';
  import SideRow from '../../../lib/components/side/SideRow.svelte';
  import VirtualList from '../../../lib/components/VirtualList.svelte';
  import type { IconName } from '../../../lib/components/Icon.svelte';
  import type { GlyphStatus } from '../../../lib/components/StatusGlyph.svelte';
  import type { MenuItem } from '../../../lib/contextmenu.svelte';
  import Icon from '../../../lib/components/Icon.svelte';
  import { rel } from '../../../lib/stores/now.svelte';
  import { viewport } from '../../../lib/stores/viewport.svelte';
  import { buildStatus, isContainer, jobLabel, visibleRows, type PagedJenkinsJob } from './jenkinsModel';
  import { groupRows, type GroupEntry, type GroupRow } from './jobGroups';
  import type { JobGroup } from './jenkinsViewState';

  interface Props {
    tree: PagedJenkinsJob[];
    open: ReadonlySet<string>;
    filter: string;
    selected: string | null;
    /** The build on screen: picks the one Waiting row when a job has several. */
    selectedNumber?: number | null;
    treeError: string;
    folderLoading: ReadonlySet<string>;
    folderErrors: Record<string, string>;
    rootNextOffset: number | null;
    rootLoadingMore: boolean;
    rootMoreError: string;
    onexpand: (j: PagedJenkinsJob) => void;
    onselect: (j: PagedJenkinsJob) => void;
    onretryfolder: (j: PagedJenkinsJob) => void;
    onloadmorefolder: (j: PagedJenkinsJob) => void;
    onloadmoreroot: () => void;
    onretrytree: () => void;
    onclearfilter: () => void;
    rowmenu: (j: PagedJenkinsJob) => MenuItem[];
    /** The groups above the tree (all empty: the tree alone). */
    groups?: { waiting: GroupEntry[]; pinned: GroupEntry[]; recent: GroupEntry[] };
    collapsed?: ReadonlySet<JobGroup>;
    ontogglegroup?: (g: JobGroup) => void;
    /** Leaf jobs (on this connection) shown pinned. */
    pinned?: ReadonlySet<string>;
    onpin?: (job: string, on: boolean) => void;
    onopenentry?: (e: GroupEntry) => void;
    entrymenu?: (e: GroupEntry) => MenuItem[];
    /** Leaf jobs loaded (the All jobs count). */
    allCount?: number | null;
    /** The list's scroll position to restore once, and where it goes on scroll. */
    scroll?: number;
    onscroll?: (top: number) => void;
  }
  const NO_GROUPS = { waiting: [], pinned: [], recent: [] };
  let {
    tree,
    open,
    filter,
    selected,
    selectedNumber = null,
    treeError,
    folderLoading,
    folderErrors,
    rootNextOffset,
    rootLoadingMore,
    rootMoreError,
    onexpand,
    onselect,
    onretryfolder,
    onloadmorefolder,
    onloadmoreroot,
    onretrytree,
    onclearfilter,
    rowmenu,
    groups = NO_GROUPS,
    collapsed = new Set<JobGroup>(),
    ontogglegroup,
    pinned = new Set<string>(),
    onpin,
    onopenentry,
    entrymenu,
    allCount = null,
    scroll = 0,
    onscroll,
  }: Props = $props();

  type FlatItem =
    | GroupRow
    | { kind: 'job'; key: string; job: PagedJenkinsJob; depth: number }
    | { kind: 'folder_loading'; key: string; job: PagedJenkinsJob; depth: number }
    | { kind: 'folder_error'; key: string; job: PagedJenkinsJob; depth: number; error: string }
    | { kind: 'folder_more'; key: string; job: PagedJenkinsJob; depth: number }
    | { kind: 'root_more'; key: string; depth: number };

  const GLYPH: Record<string, GlyphStatus> = {
    running: 'running',
    succeeded: 'success',
    failed: 'failed',
    unstable: 'needs',
    aborted: 'idle',
    not_built: 'idle',
    none: 'idle',
  };
  const ICONS: Record<string, IconName> = {
    folder: 'folder',
    multibranch: 'branch',
    org_folder: 'folder',
    pipeline: 'pipeline',
    freestyle: 'box',
    other: 'file',
  };

  const head = $derived(groupRows(groups, collapsed, filter, allCount));
  const rows = $derived(head.allOpen ? visibleRows(tree, open, filter) : []);
  const hasFilter = $derived(!!filter.trim());

  const items = $derived.by<FlatItem[]>(() => {
    const out: FlatItem[] = [...head.head];
    // Track open container stack so each folder's "Load more" appears right after its children.
    const stack: { job: PagedJenkinsJob; depth: number }[] = [];
    const flushDeeperThan = (depth: number) => {
      while (stack.length > 0 && stack[stack.length - 1].depth >= depth) {
        const closed = stack.pop()!;
        if (closed.job.children_has_more && closed.job.children_next_offset !== undefined) {
          out.push({
            kind: 'folder_more',
            key: `more:${closed.job.full_name}`,
            job: closed.job,
            depth: closed.depth + 1,
          });
        }
      }
    };

    for (const r of rows) {
      flushDeeperThan(r.depth);
      const j = r.job;
      out.push({ kind: 'job', key: `job:${j.full_name}`, job: j, depth: r.depth });
      if (isContainer(j) && open.has(j.full_name) && !j.children) {
        if (folderLoading.has(j.full_name)) {
          out.push({ kind: 'folder_loading', key: `load:${j.full_name}`, job: j, depth: r.depth + 1 });
        } else if (folderErrors[j.full_name]) {
          out.push({
            kind: 'folder_error',
            key: `err:${j.full_name}`,
            job: j,
            depth: r.depth + 1,
            error: folderErrors[j.full_name],
          });
        }
      } else if (isContainer(j) && j.children && (open.has(j.full_name) || hasFilter)) {
        stack.push({ job: j, depth: r.depth });
      }
    }
    flushDeeperThan(0);

    if (rootNextOffset !== null && !hasFilter && head.allOpen) {
      out.push({ kind: 'root_more', key: 'more:__root__', depth: 0 });
    }
    return out;
  });

  // One selection across the shortcut groups and the job hierarchy. Keep the
  // row the person picked while visible, then prefer its job in All jobs.
  let picked = $state('');
  const selectedKey = $derived.by(() => {
    if (!selected) return '';
    const entries = head.head.filter((row) => row.kind === 'entry' && !row.entry.where &&
      row.entry.job === selected && (row.group !== 'waiting' || row.entry.number == null || row.entry.number === selectedNumber));
    if (entries.some((row) => row.key === picked)) return picked;
    if (!entries.length || rows.some((row) => row.job.full_name === selected)) return `job:${selected}`;
    return entries[0].key;
  });

  let treeEl = $state<HTMLDivElement | null>(null);
  /** Phone rows are taller (DESIGN phone screen 1: 60 px, two lines). */
  const rowH = $derived(viewport.isPhone ? 60 : 48);

  // Restore the kept scroll position once the list has rows, then report each
  // change (scroll does not bubble: listened for in the capture phase).
  let restored = false;
  $effect(() => {
    if (restored || !treeEl || items.length === 0) return;
    restored = true;
    const list = treeEl.querySelector<HTMLElement>('.tree-vlist');
    if (list && scroll > 0) list.scrollTop = scroll;
  });
  function onScrollCapture(e: Event): void {
    const t = e.target as HTMLElement;
    if (restored && t.classList?.contains('tree-vlist')) onscroll?.(t.scrollTop);
  }
  let focusedIndex = $state(-1);
  let scrollIndex = $state(-1);
  let scrollVersion = $state(0);

  $effect(() => {
    if (focusedIndex >= items.length) {
      focusedIndex = items.length - 1;
    }
  });

  async function focusAt(idx: number): Promise<void> {
    if (idx < 0 || idx >= items.length) return;
    focusedIndex = idx;
    scrollIndex = idx;
    scrollVersion++;
    await tick();
    const row = treeEl?.querySelector<HTMLElement>(`[data-tree-idx="${idx}"]`);
    // Focus the named job, never its preceding pointer-only disclosure.
    (row?.querySelector<HTMLElement>('[data-side-row]') ?? row?.querySelector('button'))?.focus();
  }

  const interactive = (it: FlatItem) => it.kind !== 'folder_loading' && it.kind !== 'folder_error';

  function nextInteractive(from: number, dir: 1 | -1): number {
    for (let i = from + dir; i >= 0 && i < items.length; i += dir) if (interactive(items[i])) return i;
    return from;
  }

  function firstInteractive(): number {
    return items.findIndex(interactive);
  }

  function lastInteractive(): number {
    return items.findLastIndex(interactive);
  }

  function onTreeKeydown(e: KeyboardEvent): void {
    if (e.defaultPrevented || e.altKey || e.metaKey || e.ctrlKey || e.shiftKey) return;
    const target = e.target as HTMLElement | null;
    const holder = target?.closest<HTMLElement>('[data-tree-idx]');
    if (!holder) return;
    const idx = Number(holder.dataset.treeIdx);
    if (!Number.isInteger(idx) || idx < 0 || idx >= items.length) return;
    const item = items[idx];

    if (e.key === 'ArrowDown') {
      e.preventDefault();
      e.stopPropagation();
      void focusAt(nextInteractive(idx, 1));
      return;
    }
    if (e.key === 'ArrowUp') {
      e.preventDefault();
      e.stopPropagation();
      void focusAt(nextInteractive(idx, -1));
      return;
    }
    if (e.key === 'Home') {
      e.preventDefault();
      e.stopPropagation();
      const first = firstInteractive();
      if (first >= 0) void focusAt(first);
      return;
    }
    if (e.key === 'End') {
      e.preventDefault();
      e.stopPropagation();
      const last = lastInteractive();
      if (last >= 0) void focusAt(last);
      return;
    }
    const rtl = getComputedStyle(holder).direction === 'rtl';
    if (item.kind === 'group' && !hasFilter && (e.key === 'ArrowLeft' || e.key === 'ArrowRight')) {
      e.preventDefault();
      e.stopPropagation();
      if (item.open === (e.key === (rtl ? 'ArrowRight' : 'ArrowLeft'))) ontogglegroup?.(item.group);
      return;
    }
    if (item.kind !== 'job') return;
    const isExpandKey = rtl ? e.key === 'ArrowLeft' : e.key === 'ArrowRight';
    const isCollapseKey = rtl ? e.key === 'ArrowRight' : e.key === 'ArrowLeft';
    const container = isContainer(item.job);
    const expanded = container && (open.has(item.job.full_name) || hasFilter);

    if (isExpandKey) {
      e.preventDefault();
      e.stopPropagation();
      if (container && !expanded) onexpand(item.job);
      else if (container && expanded && idx + 1 < items.length && items[idx + 1].depth > item.depth) {
        void focusAt(idx + 1);
      }
      return;
    }
    if (isCollapseKey) {
      e.preventDefault();
      e.stopPropagation();
      if (container && expanded && !hasFilter) {
        onexpand(item.job);
      } else if (item.depth > 0) {
        for (let i = idx - 1; i >= 0; i--) {
          if (items[i].kind === 'job' && items[i].depth < item.depth) {
            void focusAt(i);
            break;
          }
        }
      }
    }
  }
</script>

{#if treeError && tree.length > 0}
  <div class="tree-stale" data-testid="jk-tree-stale">
    <LoadState variant="compact" what="the job list" error={treeError} empty={false} onretry={onretrytree} />
  </div>
{/if}
<div class="tree-wrap" style:--tree-row="{rowH}px" bind:this={treeEl} role={items.length ? 'tree' : 'group'} aria-label="Jobs" tabindex="-1" onkeydown={onTreeKeydown} onscrollcapture={onScrollCapture}>
  {#if items.length === 0}
    <p class="none">No jobs match “{filter}”. <button type="button" class="btn link small" onclick={onclearfilter}>Clear</button></p>
  {:else}
    <VirtualList
      {items}
      estimateHeight={rowH}
      overscan={10}
      class="tree-vlist"
      pinnedIndex={focusedIndex}
      {scrollIndex}
      {scrollVersion}
      key={(it) => it.key}
      findText={(it) => (it.kind === 'job' ? jobLabel(it.job.full_name) : it.kind === 'entry' ? jobLabel(it.entry.job) : it.kind === 'group' ? it.label : '')}
    >
      {#snippet row(item, idx)}
        {@const current = item.key === selectedKey}
        {@const expanded = item.kind === 'group' ? item.open : item.kind === 'job' && isContainer(item.job) ? open.has(item.job.full_name) || hasFilter : undefined}
        <!-- Each tree item owns its disclosure, title and actions. The native
             buttons inside retain their existing tab stops and menu behavior. -->
        <div class="tree-item" class:job={item.kind === 'job'} role="treeitem" tabindex="-1"
          aria-expanded={expanded} aria-selected={current}
          aria-level={item.depth + (item.kind !== 'group' && head.head.length ? 2 : 1)}
          data-tree-idx={idx} onfocusin={() => (focusedIndex = idx)}>
          {#if item.kind === 'group'}
            <button type="button" class="group" aria-expanded={item.open} aria-disabled={hasFilter} onclick={() => !hasFilter && ontogglegroup?.(item.group)} data-testid="jk-group-{item.group}">
              <Icon name={item.open ? 'chevronDown' : 'chevronRight'} size={12} />
              <span class="group-label">{item.label}</span>
              {#if item.count !== null}<span class="group-count">{item.count}</span>{/if}
            </button>
          {:else if item.kind === 'entry'}
            {@const en = item.entry}
            {@const st = en.build ? buildStatus(en.build) : null}
            {@const label = jobLabel(en.job)}
            <!-- The job's own name leads (a narrow pane cuts the end); its folder goes last. -->
            <SideRow
              status={item.group === 'waiting' ? 'approval' : st ? GLYPH[st.key] : 'idle'}
              title={label.slice(label.lastIndexOf('/') + 1)}
              meta={[en.where, en.number ?? en.build?.number ? `#${en.number ?? en.build?.number}` : '', en.note ?? st?.label ?? '', label.slice(0, Math.max(0, label.lastIndexOf('/')))].filter(Boolean).join(' · ')}
              selected={current}
              menu={entrymenu ? () => entrymenu(en) : undefined}
              testid="jk-{item.group}-{en.job}"
              onclick={() => { picked = item.key; onopenentry?.(en); }}
            >
              {#snippet trailing()}{#if en.at}{rel(en.at, { compact: true })}{/if}{#if item.group === 'pinned' || (!en.where && pinned.has(en.job))}<span class="pin-mark" aria-label="Pinned"><Icon name="pin" size={12} /></span>{/if}{/snippet}
              {#snippet actions()}
                {#if item.group === 'pinned' && onpin}
                  <button type="button" class="icon-btn" aria-label="Unpin {jobLabel(en.job)}" title="Unpin" onclick={(e) => { e.stopPropagation(); onpin(en.job, false); }}><Icon name="pin" size={12} /></button>
                {/if}
              {/snippet}
            </SideRow>
          {:else if item.kind === 'job'}
            {@const j = item.job}
            <SideRow
              icon={ICONS[j.kind] ?? 'file'}
              status={j.last_build && !isContainer(j) ? GLYPH[buildStatus(j.last_build).key] : undefined}
              meta={j.last_build && !isContainer(j) ? `#${j.last_build.number} · ${buildStatus(j.last_build).label}` : undefined}
              title={jobLabel(j.name)}
              depth={item.depth}
              expanded={isContainer(j) ? open.has(j.full_name) || hasFilter : undefined}
              ontoggle={() => onexpand(j)}
              selected={current}
              menu={() => rowmenu(j)}
              testid="jk-job-{j.full_name}"
              onclick={() => {
                if (isContainer(j)) onexpand(j);
                else { picked = item.key; onselect(j); }
              }}
            >
              {#snippet trailing()}{#if j.last_build && !isContainer(j)}{rel(j.last_build.timestamp, { compact: true })}{/if}{#if pinned.has(j.full_name)}<span class="pin-mark" aria-label="Pinned"><Icon name="pin" size={12} /></span>{/if}{/snippet}
              {#snippet actions()}
                {#if onpin && !isContainer(j)}
                  {@const on = pinned.has(j.full_name)}
                  <button type="button" class="icon-btn" class:pin-on={on} aria-pressed={on} aria-label="{on ? 'Unpin' : 'Pin'} {jobLabel(j.full_name)}" title={on ? 'Unpin' : 'Pin'} onclick={(e) => { e.stopPropagation(); onpin(j.full_name, !on); }} data-testid="jk-pin-{j.full_name}"><Icon name="pin" size={12} /></button>
                {/if}
              {/snippet}
            </SideRow>
          {:else if item.kind === 'folder_loading'}
            <div class="folder-state" style="padding-inline-start: {(item.depth + 1) * 14 + 12}px">
              <LoadState variant="compact" what="folder" loading empty rows={2} />
            </div>
          {:else if item.kind === 'folder_error'}
            <div class="folder-state err" style="padding-inline-start: {(item.depth + 1) * 14 + 12}px">
              <LoadState variant="compact" what="folder" error={item.error} onretry={() => onretryfolder(item.job)} empty={false} />
            </div>
          {:else if item.kind === 'folder_more'}
            <div class="folder-state" style="padding-inline-start: {(item.depth + 1) * 14 + 12}px">
              {#if folderErrors[item.job.full_name]}
                <LoadState variant="compact" what="more jobs" error={folderErrors[item.job.full_name]} onretry={() => onloadmorefolder(item.job)} empty={false} />
              {:else}
                <button
                  type="button"
                  class="btn link small"
                  disabled={folderLoading.has(item.job.full_name)}
                  onclick={() => onloadmorefolder(item.job)}
                  data-testid="jk-folder-more-{item.job.full_name}"
                >
                  {folderLoading.has(item.job.full_name) ? 'Loading more…' : `Load more in ${jobLabel(item.job.name)}…`}
                </button>
              {/if}
            </div>
          {:else}
            <div class="folder-state root-more">
              {#if rootMoreError}
                <LoadState variant="compact" what="more jobs" error={rootMoreError} onretry={onloadmoreroot} empty={false} />
              {:else}
                <button type="button" class="btn link small" disabled={rootLoadingMore} onclick={onloadmoreroot} data-testid="jk-root-more">
                  {rootLoadingMore ? 'Loading more…' : 'Load more jobs…'}
                </button>
              {/if}
            </div>
          {/if}
        </div>
      {/snippet}
    </VirtualList>
  {/if}
</div>

<style>
  .tree-wrap {
    display: flex;
    flex-direction: column;
    height: 100%;
    min-height: 0;
  }
  .tree-wrap :global(.tree-vlist) {
    flex: 1;
    min-height: 0;
  }
  .tree-stale {
    padding: 4px 8px 6px;
    border-bottom: 1px solid var(--separator);
    margin-bottom: 4px;
  }
  .none {
    margin: 0;
    padding: 8px 16px;
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  /* Fixed row height: VirtualList positions rows at index × estimateHeight,
     so jobs (title + meta line) and folders (title only) share one height. */
  .tree-item {
    height: var(--tree-row);
    display: flex;
    flex-direction: column;
    justify-content: center;
    overflow: hidden;
  }
  .tree-item.job :global(.side-row-main) {
    padding-inline-start: calc(20px + var(--side-depth, 0) * 16px);
  }
  .folder-state {
    display: flex;
    align-items: center;
    gap: 6px;
    padding-block: 4px;
    padding-inline-end: 12px;
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .folder-state.err {
    color: var(--danger);
  }
  .root-more {
    padding-inline-start: 12px;
  }
  /* A group header: the label sits at the bottom of the fixed 48 px row, so
     the space above it separates the groups. */
  .group {
    display: flex;
    align-items: flex-end;
    gap: 6px;
    height: 100%;
    width: 100%;
    padding: 0 12px 6px;
    border: 0;
    background: transparent;
    color: var(--text-dim);
    font-size: var(--fs-xs);
    font-weight: 600;
    text-transform: uppercase;
    letter-spacing: 0.06em;
    text-align: start;
    cursor: pointer;
  }
  .group[aria-disabled='true'] {
    cursor: default;
  }
  .group:focus-visible {
    outline: 2px solid var(--accent-text);
    outline-offset: -2px;
  }
  .group-label {
    flex: 1;
    min-width: 0;
  }
  .group-count {
    font-variant-numeric: tabular-nums;
    font-weight: 400;
  }
  .pin-on,
  .pin-mark {
    color: var(--accent-text);
  }
  .pin-mark {
    margin-inline-start: 4px;
  }
</style>
