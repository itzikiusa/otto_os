<script lang="ts">
  // Virtualized Jenkins job tree (items 7, 16, 17):
  // - Uses single-pass bottom-up visibleRows + VirtualList so large job trees
  //   only mount the visible window (+ overscan).
  // - Preserves full tree keyboard navigation (↑/↓/Home/End/←/→/Enter/Space)
  //   across virtualized rows via pinnedIndex + scrollIndex.
  // - Supports per-folder & root pagination ("Load more" past child 500) and
  //   surfaces stale-refresh errors inline without hiding the populated tree.
  import { tick } from 'svelte';
  import LoadState from '../../../lib/components/LoadState.svelte';
  import SideRow from '../../../lib/components/side/SideRow.svelte';
  import VirtualList from '../../../lib/components/VirtualList.svelte';
  import type { IconName } from '../../../lib/components/Icon.svelte';
  import type { GlyphStatus } from '../../../lib/components/StatusGlyph.svelte';
  import type { MenuItem } from '../../../lib/contextmenu.svelte';
  import { rel } from '../../../lib/stores/now.svelte';
  import { buildStatus, isContainer, jobLabel, visibleRows, type PagedJenkinsJob } from './jenkinsModel';

  interface Props {
    tree: PagedJenkinsJob[];
    open: ReadonlySet<string>;
    filter: string;
    selected: string | null;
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
  }
  let {
    tree,
    open,
    filter,
    selected,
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
  }: Props = $props();

  type FlatItem =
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

  const rows = $derived(visibleRows(tree, open, filter));
  const hasFilter = $derived(!!filter.trim());

  const items = $derived.by<FlatItem[]>(() => {
    const out: FlatItem[] = [];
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

    if (rootNextOffset !== null && !hasFilter) {
      out.push({ kind: 'root_more', key: 'more:__root__', depth: 0 });
    }
    return out;
  });

  let treeEl = $state<HTMLDivElement | null>(null);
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
    const target = treeEl?.querySelector<HTMLElement>(`[data-tree-idx="${idx}"] [data-side-row], [data-tree-idx="${idx}"] button`);
    target?.focus();
  }

  function nextInteractive(from: number, dir: 1 | -1): number {
    for (let i = from + dir; i >= 0 && i < items.length; i += dir) {
      const k = items[i].kind;
      if (k === 'job' || k === 'folder_more' || k === 'root_more') return i;
    }
    return from;
  }

  function firstInteractive(): number {
    return items.findIndex((it) => it.kind === 'job' || it.kind === 'folder_more' || it.kind === 'root_more');
  }

  function lastInteractive(): number {
    for (let i = items.length - 1; i >= 0; i--) {
      const k = items[i].kind;
      if (k === 'job' || k === 'folder_more' || k === 'root_more') return i;
    }
    return -1;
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
    if (item.kind !== 'job') return;
    const rtl = getComputedStyle(holder).direction === 'rtl';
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

<div class="tree-wrap" bind:this={treeEl} role="tree" aria-label="Jobs" tabindex="-1" onkeydown={onTreeKeydown}>
  {#if treeError && tree.length > 0}
    <div class="tree-stale" data-testid="jk-tree-stale">
      <LoadState variant="compact" what="the job list" error={treeError} empty={false} onretry={onretrytree} />
    </div>
  {/if}
  {#if items.length === 0}
    <p class="none">No jobs match “{filter}”. <button type="button" class="btn link small" onclick={onclearfilter}>Clear</button></p>
  {:else}
    <VirtualList
      {items}
      estimateHeight={48}
      overscan={10}
      class="tree-vlist"
      pinnedIndex={focusedIndex}
      {scrollIndex}
      {scrollVersion}
      key={(it) => it.key}
      findText={(it) => (it.kind === 'job' ? jobLabel(it.job.full_name) : '')}
    >
      {#snippet row(item, idx)}
        <div class="tree-item" data-tree-idx={idx} onfocusin={() => (focusedIndex = idx)}>
          {#if item.kind === 'job'}
            {@const j = item.job}
            <SideRow
              tree
              icon={ICONS[j.kind] ?? 'file'}
              status={j.last_build && !isContainer(j) ? GLYPH[buildStatus(j.last_build).key] : undefined}
              meta={j.last_build && !isContainer(j) ? `#${j.last_build.number} · ${buildStatus(j.last_build).label}` : undefined}
              title={jobLabel(j.name)}
              depth={item.depth}
              expanded={isContainer(j) ? open.has(j.full_name) || hasFilter : undefined}
              ontoggle={() => onexpand(j)}
              selected={j.full_name === selected}
              menu={() => rowmenu(j)}
              testid="jk-job-{j.full_name}"
              onclick={() => {
                if (isContainer(j)) onexpand(j);
                else onselect(j);
              }}
            >
              {#snippet trailing()}{#if j.last_build && !isContainer(j)}{rel(j.last_build.timestamp, { compact: true })}{/if}{/snippet}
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
    height: 48px;
    display: flex;
    flex-direction: column;
    justify-content: center;
    overflow: hidden;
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
</style>
