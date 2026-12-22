<script lang="ts">
  import { isImeComposing } from '../../lib/safeNum';
  import { getCollator } from '../../lib/intlCache';
  import { viewport } from '../../lib/stores/viewport.svelte';
  import { rowMenu } from '../../lib/rowMenu';
  import { ListSelection } from '../../lib/listSelection.svelte';
  import SelectionBar from '../../lib/components/side/SelectionBar.svelte';
  import { onDestroy, tick, untrack, type Snippet } from 'svelte';
  import ListPane from '../../lib/components/side/ListPane.svelte';
  import type { IconName } from '../../lib/components/Icon.svelte';
  import VirtualList from '../../lib/components/VirtualList.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import { ctxMenu } from '../../lib/contextmenu.svelte';
  import Badge from '../../lib/components/Badge.svelte';
  import { confirmer } from '../../lib/confirm.svelte';
  import { copyWithToast } from '../../lib/clipboard';
  import { lsGet, lsSet } from '../../lib/storage';
  import { agentProviders, defaultAgentProvider, harnessLabel } from '../../lib/providers';
  import { vault, type TreeNode } from './vault.svelte';
  import { focusOnMount } from '../../lib/focusOnMount';

  let {
    onNewNote,
    onpick,
    views,
    primary,
  }: {
    onNewNote: (dir: string) => void;
    onpick: () => void;
    views: Snippet;
    primary?: { icon: IconName; label: string; onclick: () => void };
  } = $props();

  type TreeSort = 'name-asc' | 'name-desc' | 'mtime-desc';
  const SORT_KEY = 'otto.vault.treeSort';
  let sortMode = $state<TreeSort>((() => {
    const v = lsGet(SORT_KEY);
    return v === 'name-desc' || v === 'mtime-desc' ? v : 'name-asc';
  })());
  function setSort(next: TreeSort): void {
    sortMode = next;
    lsSet(SORT_KEY, next);
  }

  const NAME_COLLATOR = getCollator(undefined, { numeric: true, sensitivity: 'base' });
  const recentRank = $derived.by(() => {
    const map = new Map<string, number>();
    const paths = vault.recentPaths;
    for (let i = 0; i < paths.length; i++) map.set(paths[i], i);
    return map;
  });

  function sortSiblings(nodes: TreeNode[], mode: TreeSort, ranks: Map<string, number>): TreeNode[] {
    if (nodes.length <= 1) return nodes;
    return [...nodes].sort((a, b) => {
      const aDir = a.entry.kind === 'dir' ? 0 : 1;
      const bDir = b.entry.kind === 'dir' ? 0 : 1;
      if (aDir !== bDir) return aDir - bDir;
      if (mode === 'mtime-desc') {
        const am = (a.entry as typeof a.entry & { mtime?: number }).mtime ?? 0;
        const bm = (b.entry as typeof b.entry & { mtime?: number }).mtime ?? 0;
        if (bm !== am) return bm - am;
        const ar = ranks.get(a.entry.path) ?? 1e9;
        const br = ranks.get(b.entry.path) ?? 1e9;
        if (ar !== br) return ar - br;
      }
      const cmp = NAME_COLLATOR.compare(a.entry.name, b.entry.name);
      return mode === 'name-desc' ? -cmp : cmp;
    });
  }

  const EMPTY_RANKS = new Map<string, number>();

  const flat = $derived.by(() => {
    const mode = sortMode;
    // Read `recentRank` (`vault.recentPaths`) ONLY when sorting by mtime so
    // clicking a note in default `name-asc`/`name-desc` triggers 0 tree work (IU-2).
    const ranks = mode === 'mtime-desc' ? recentRank : EMPTY_RANKS;
    const out: TreeNode[] = [];
    const visit = (nodes: TreeNode[]) => {
      for (const n of sortSiblings(nodes, mode, ranks)) {
        out.push(n);
        if (n.entry.kind === 'dir' && n.open && n.loaded) visit(n.children);
      }
    };
    visit(vault.roots);
    return out;
  });

  /** O(1) path → flat index lookup (replaces repeated flat.findIndex scans). */
  const indexByPath = $derived.by(() => {
    const map = new Map<string, number>();
    for (let i = 0; i < flat.length; i++) map.set(flat[i].entry.path, i);
    return map;
  });

  let renaming = $state<string | null>(null);
  let renameValue = $state('');
  let dragOver = $state<string | null>(null);
  let draggingPath = $state<string | null>(null);
  let rootDropOver = $state(false);
  let expandTimer: ReturnType<typeof setTimeout> | null = null;
  let expandTarget = '';

  function cancelExpandTimer(): void {
    if (expandTimer) { clearTimeout(expandTimer); expandTimer = null; }
    expandTarget = '';
  }
  onDestroy(cancelExpandTimer);

  const selected = new ListSelection();
  const selectablePaths = $derived(flat.filter((n) => n.entry.kind !== 'dir').map((n) => n.entry.path));
  $effect(() => {
    const visible = new Set(selectablePaths);
    untrack(() => selected.prune((path) => visible.has(path)));
  });

  function clearSelection(): void {
    selected.clear();
    trashFailures = [];
  }

  function stopSelection(): void {
    selected.stop();
    trashFailures = [];
    if (treeEl?.isConnected && !treeEl.contains(document.activeElement?.closest('[role="treeitem"]') ?? null)) focusRow(tabIndex);
  }

  function selectRow(path: string, e: MouseEvent | KeyboardEvent): void {
    selected.start();
    selected.click(e, path, selectablePaths);
  }

  let trashFailures = $state.raw<{ path: string; reason: string }[]>([]);
  let trashingBulk = $state(false);

  $effect(() => {
    void vault.current?.id;
    untrack(() => {
      selected.stop();
      trashFailures = [];
      renaming = null;
      draggingPath = null;
      dragOver = null;
    });
  });

  let groupPrompt = $state('');
  let groupProvider = $state(defaultAgentProvider());
  let groupModel = $state('');
  let groupInputEl = $state<HTMLInputElement | null>(null);

  function groupAgent(): { provider: string; model?: string } {
    return { provider: groupProvider, model: groupModel.trim() || undefined };
  }

  function groupReviewFix(): void {
    vault.sendGroupToAgent([...selected.ids], null, groupAgent());
    stopSelection();
  }

  function groupSend(): void {
    const inst = groupPrompt.trim();
    if (!inst) { groupInputEl?.focus(); return; }
    vault.sendGroupToAgent([...selected.ids], inst, groupAgent());
    groupPrompt = '';
    stopSelection();
  }

  async function groupTrash(): Promise<void> {
    const paths = [...selected.ids];
    const id = vault.current?.id, workspace = vault.wsId;
    if (paths.length === 0 || trashingBulk) return;
    trashingBulk = true;
    trashFailures = [];
    try {
      const { moved, failed } = await vault.trashMany(paths);
      if (vault.current?.id !== id || vault.wsId !== workspace || !selected.active) return;
      const trashed = new Set(moved);
      selected.prune((path) => !trashed.has(path));
      trashFailures = failed;
    } finally {
      trashingBulk = false;
    }
  }

  function isActive(n: TreeNode): boolean {
    if (selected.active) return false;
    return vault.centerMode === 'note'
      ? vault.notePath === n.entry.path
      : vault.centerMode === 'file' && vault.filePath === n.entry.path;
  }

  function rowClick(n: TreeNode, e?: MouseEvent | KeyboardEvent): void {
    if (n.entry.kind === 'dir') { void vault.toggleDir(n); return; }
    if (e && (selected.active || e.metaKey || e.ctrlKey)) {
      selectRow(n.entry.path, e);
      return;
    }
    onpick();
    if (n.entry.kind === 'note') void vault.open(n.entry.path);
    else void vault.openFile(n.entry.path);
  }

  function rowAuxClick(n: TreeNode, e: MouseEvent): void {
    if (e.button !== 1 || n.entry.kind === 'dir') return;
    e.preventDefault();
    if (n.entry.kind === 'note') void vault.open(n.entry.path, { newTab: true });
    else void vault.openFile(n.entry.path, { newTab: true });
  }

  function startRename(n: TreeNode): void {
    renaming = n.entry.path;
    renameValue = n.entry.kind === 'note' ? n.entry.name.replace(/\.md$/i, '') : n.entry.name;
  }

  function commitRename(n: TreeNode): void {
    if (renaming !== n.entry.path) return;
    const rawName = renameValue.trim();
    renaming = null;
    if (!rawName) return;
    const name = n.entry.kind === 'note' && !/\.md$/i.test(rawName) ? `${rawName}.md` : rawName;
    if (name === n.entry.name) return;
    const dir = n.entry.path.includes('/') ? n.entry.path.slice(0, n.entry.path.lastIndexOf('/') + 1) : '';
    void vault.rename(n.entry.path, dir + name);
  }

  let treeEl = $state<HTMLElement | null>(null);
  let treeRtl = false;
  $effect(() => {
    treeRtl = treeEl ? getComputedStyle(treeEl).direction === 'rtl' : false;
  });
  let focusPath = $state<string | null>(null);
  let scrollVer = $state(0);
  const tabStop = $derived.by(() => {
    if (focusPath && indexByPath.has(focusPath)) return focusPath;
    return flat.find((n) => isActive(n))?.entry.path ?? flat[0]?.entry.path ?? null;
  });
  const tabIndex = $derived(tabStop ? (indexByPath.get(tabStop) ?? -1) : -1);

  let lastRevealSeq = 0;
  $effect(() => {
    const req = vault.revealRequest;
    if (!req || req.seq === lastRevealSeq) return;
    lastRevealSeq = req.seq;
    if (indexByPath.has(req.path)) {
      focusPath = req.path;
      scrollVer++;
      void tick().then(() => treeEl?.querySelector<HTMLElement>(`[data-path="${CSS.escape(req.path)}"]`)?.focus());
    }
  });

  function focusRow(i: number): void {
    const n = flat[Math.max(0, Math.min(flat.length - 1, i))];
    if (!n) return;
    focusPath = n.entry.path;
    scrollVer++;
    void tick().then(() => treeEl?.querySelector<HTMLElement>(`[data-path="${CSS.escape(n.entry.path)}"]`)?.focus());
  }

  function rowKey(e: KeyboardEvent, n: TreeNode): void {
    if (e.target !== e.currentTarget) return;
    const i = indexByPath.get(n.entry.path) ?? -1;
    const isDir = n.entry.kind === 'dir';
    const key = treeRtl && e.key === 'ArrowRight' ? 'ArrowLeft' : treeRtl && e.key === 'ArrowLeft' ? 'ArrowRight' : e.key;
    if (key === 'ArrowDown' || key === 'ArrowUp' || key === 'Home' || key === 'End') {
      e.preventDefault();
      focusRow(key === 'Home' ? 0 : key === 'End' ? flat.length - 1 : i + (key === 'ArrowDown' ? 1 : -1));
    } else if (key === 'ArrowRight') {
      e.preventDefault();
      if (isDir && !n.open) void vault.toggleDir(n);
      else if (isDir && n.children.length) focusRow(i + 1);
    } else if (key === 'ArrowLeft') {
      e.preventDefault();
      if (isDir && n.open) { void vault.toggleDir(n); return; }
      const cut = n.entry.path.lastIndexOf('/');
      const parent = cut > 0 ? (indexByPath.get(n.entry.path.slice(0, cut)) ?? -1) : -1;
      if (parent >= 0) focusRow(parent);
    } else if (e.key === ' ' && (e.metaKey || e.ctrlKey)) {
      e.preventDefault();
      if (!isDir) selectRow(n.entry.path, e);
    } else if (e.key === 'Enter' || e.key === ' ') {
      e.preventDefault();
      rowClick(n, e);
    } else if (e.key === 'F2') {
      e.preventDefault();
      startRename(n);
    } else if (e.key === 'ContextMenu' || (e.key === 'F10' && e.shiftKey)) {
      e.preventDefault();
      menu(e, n);
    }
  }

  function menu(e: MouseEvent | KeyboardEvent, n: TreeNode): void {
    const isDir = n.entry.kind === 'dir';
    const wikilink = n.entry.kind === 'note' ? `[[${n.entry.path.replace(/\.md$/i, '')}]]` : `![[${n.entry.path}]]`;
    ctxMenu.show(e, [
      ...(isDir
        ? []
        : [
            {
              label: 'Open in new tab',
              icon: n.entry.kind === 'note' ? 'note' : 'file',
              action: () =>
                n.entry.kind === 'note'
                  ? void vault.open(n.entry.path, { newTab: true })
                  : void vault.openFile(n.entry.path, { newTab: true }),
            },
            { label: 'Select item', icon: 'check', action: () => selected.start(n.entry.path) },
            { label: 'Copy wikilink', icon: 'link', action: () => void copyWithToast(wikilink, 'wikilink') },
            ...(n.entry.kind === 'note'
              ? [
                  selected.size > 1 && selected.has(n.entry.path)
                    ? { label: `Review + fix ${selected.size} selected (agent)`, icon: 'zap', action: () => groupReviewFix() }
                    : { label: 'Review + fix (agent)', icon: 'zap', action: () => vault.reviewFixNote(n.entry.path) },
                ]
              : []),
            { separator: true },
          ]),
      ...(isDir
        ? [
            { label: 'New note here', icon: 'note', action: () => onNewNote(n.entry.path) },
            { label: 'Search in folder', icon: 'search', action: () => vault.searchInFolder(n.entry.path) },
            { label: 'Docs agent here', icon: 'zap', action: () => vault.openDocsAgents(n.entry.path) },
            { label: 'Review + fix docs (agent)', icon: 'zap', action: () => vault.reviewFixBundle(n.entry.path) },
            { label: 'Send to agent…', icon: 'zap', action: () => vault.sendDirToAgent(n.entry.path, '') },
            {
              label: 'New folder here',
              icon: 'folder',
              action: async () => {
                const name = await confirmer.promptText('Folder name', { title: 'New folder', confirmLabel: 'Create' });
                if (name?.trim()) void vault.createFolder(`${n.entry.path}/${name.trim()}`);
              },
            },
            { separator: true },
          ]
        : []),
      { label: 'Rename', icon: 'edit', action: () => startRename(n) },
      {
        label: 'Move to…',
        icon: 'branch',
        action: async () => {
          const to = await confirmer.promptText('Move to path', { title: 'Move', confirmLabel: 'Move', initial: n.entry.path });
          if (to?.trim() && to.trim() !== n.entry.path) void vault.rename(n.entry.path, to.trim());
        },
      },
      { separator: true },
      {
        label: 'Move to trash', // ui-guards: allow — reversible (restore from the trash), so no confirm
        icon: 'trash',
        danger: true,
        action: () => void vault.trash(n.entry.path),
      },
    ]);
  }

  function onDragStart(e: DragEvent, n: TreeNode): void {
    draggingPath = n.entry.path;
    e.dataTransfer?.setData('text/vault-path', n.entry.path);
    if (e.dataTransfer) e.dataTransfer.effectAllowed = 'move';
  }

  function onDragEnd(): void {
    draggingPath = null;
    dragOver = null;
    rootDropOver = false;
    cancelExpandTimer();
  }

  function onRowDragOver(e: DragEvent, n: TreeNode): void {
    if (n.entry.kind !== 'dir') return;
    if (draggingPath && (draggingPath === n.entry.path || n.entry.path.startsWith(`${draggingPath}/`))) {
      if (dragOver === n.entry.path) dragOver = null;
      return;
    }
    e.preventDefault();
    if (e.dataTransfer) e.dataTransfer.dropEffect = 'move';
    rootDropOver = false;
    if (dragOver !== n.entry.path) dragOver = n.entry.path;
    if (!n.open && expandTarget !== n.entry.path) {
      cancelExpandTimer();
      expandTarget = n.entry.path;
      expandTimer = setTimeout(() => {
        expandTimer = null;
        if (dragOver === n.entry.path && !n.open) void vault.toggleDir(n);
      }, 550);
    }
  }

  function onRowDragLeave(e: DragEvent, n: TreeNode): void {
    const cur = e.currentTarget as HTMLElement | null;
    const rel = e.relatedTarget as Node | null;
    if (cur && rel && cur.contains(rel)) return; // flicker-free over child spans/icons
    if (dragOver === n.entry.path) dragOver = null;
    if (expandTarget === n.entry.path) cancelExpandTimer();
  }

  function onDrop(e: DragEvent, n: TreeNode): void {
    e.preventDefault();
    dragOver = null;
    rootDropOver = false;
    cancelExpandTimer();
    const from = e.dataTransfer?.getData('text/vault-path');
    if (!from || n.entry.kind !== 'dir') return;
    if (from === n.entry.path || n.entry.path.startsWith(`${from}/`)) return;
    const base = from.split('/').pop()!;
    const to = `${n.entry.path}/${base}`;
    if (to !== from) void vault.rename(from, to);
  }

  function onRootDrop(e: DragEvent): void {
    e.preventDefault();
    dragOver = null;
    rootDropOver = false;
    cancelExpandTimer();
    const from = e.dataTransfer?.getData('text/vault-path');
    if (!from || !from.includes('/')) return;
    const base = from.split('/').pop()!;
    if (base && base !== from) void vault.rename(from, base);
  }

  const activePath = $derived(vault.centerMode === 'note' ? vault.notePath : vault.centerMode === 'file' ? vault.filePath : null);
  // Keep virtual offsets in step with the actual touch targets, including iPad landscape.
  const rowHeight = $derived(viewport.isDesktop && !navigator.maxTouchPoints ? 30 : 44);
</script>

{#snippet selHead()}
  <SelectionBar count={selected.size} total={selectablePaths.length} onall={() => selected.all(selectablePaths)}
    onclear={clearSelection} ondone={stopSelection}
    action={{ label: 'Review + fix', icon: 'zap', title: 'Review and fix the selected notes as a group', onclick: groupReviewFix }}
    menu={() => [{ label: 'Move selected to trash', icon: 'trash', disabled: trashingBulk, action: () => void groupTrash() }]} />
{/snippet}

<ListPane
  {views}
  {primary}
  menu={() => [
    { label: 'Select items', icon: 'check', disabled: !selectablePaths.length, action: () => selected.start() },
    ...(activePath ? [{ label: 'Reveal active note', icon: 'target' as const, action: () => void vault.revealInTree(activePath) }] : []),
    { label: 'Expand all', icon: 'maximize', action: () => void vault.expandAll() },
    { label: 'Collapse all', icon: 'minimize', action: () => vault.collapseAll() },
    { separator: true },
    { label: 'Sort: Name A–Z', checked: sortMode === 'name-asc', action: () => setSort('name-asc') },
    { label: 'Sort: Name Z–A', checked: sortMode === 'name-desc', action: () => setSort('name-desc') },
    { label: 'Sort: Recently opened', checked: sortMode === 'mtime-desc', action: () => setSort('mtime-desc') },
    { separator: true },
    { label: 'Rescan vault', icon: 'refresh', action: () => void vault.rescan() },
  ]}
  selection={selected.active ? selHead : undefined}
  testid="vault-files"
>
<div class="tree" role="tabpanel" id="vault-left-panel-files" aria-label={selected.active ? 'Files' : undefined}
  aria-labelledby={selected.active ? undefined : 'vault-left-tab-files'} bind:this={treeEl}>
  {#if flat.length === 0 && (vault.treeLoading || vault.treeError)}
    <LoadState what="files" variant="compact" loading={vault.treeLoading} error={vault.treeError} empty rows={6} onretry={() => void vault.loadRoot()} />
  {:else}
  {#if vault.treeError}
    <LoadState what="files" variant="compact" error={vault.treeError} onretry={() => void vault.loadRoot()} />
  {/if}
  <div class="file-items" role="tree" aria-label="Vault files" aria-multiselectable={selected.active}>
  <VirtualList
    items={flat}
    estimateHeight={rowHeight}
    class="tree-list"
    pinnedIndex={tabIndex}
    scrollIndex={tabIndex}
    scrollVersion={scrollVer}
    findText={(n: TreeNode) => (n.entry.kind === 'note' ? n.entry.name.replace(/\.md$/i, '') : n.entry.name)}
  >
    {#snippet row(n: TreeNode)}
      <div use:rowMenu
        class="ft-row side-row side-row-main {n.entry.kind}"
        class:selected={isActive(n) || selected.has(n.entry.path)}
        class:reserved={n.entry.reserved}
        class:drag-over={dragOver === n.entry.path}
        style:--side-depth={n.depth}
        style:min-block-size={rowHeight + 'px'}
        role="treeitem"
        data-path={n.entry.path}
        aria-selected={selected.active && n.entry.kind !== 'dir' ? selected.has(n.entry.path) : undefined}
        aria-current={isActive(n) ? 'page' : undefined}
        aria-level={n.depth + 1}
        aria-expanded={n.entry.kind === 'dir' ? n.open : undefined}
        tabindex={n.entry.path === tabStop ? 0 : -1}
        draggable={true}
        onclick={(e) => rowClick(n, e)}
        onfocus={() => (focusPath = n.entry.path)}
        onauxclick={(e) => rowAuxClick(n, e)}
        onkeydown={(e) => rowKey(e, n)}
        oncontextmenu={(e) => menu(e, n)}
        ondragstart={(e) => onDragStart(e, n)}
        ondragend={onDragEnd}
        ondragover={(e) => onRowDragOver(e, n)}
        ondragleave={(e) => onRowDragLeave(e, n)}
        ondrop={(e) => onDrop(e, n)}
      >
        {#if n.entry.kind === 'dir'}
          <span class="chev" class:open={n.open}><Icon name="chevronRight" noflip size={12} /></span>
          <Icon name="folder" size={14} />
        {:else}
          {#if selected.active}
            <span class="side-check" class:on={selected.has(n.entry.path)} aria-hidden="true">
              {#if selected.has(n.entry.path)}<Icon name="check" size={12} />{/if}
            </span>
          {/if}
          <Icon name={n.entry.kind === 'note' ? 'note' : 'file'} size={14} />
        {/if}
        <span class="name" title={n.entry.reserved ? `${n.entry.path} — reserved OKF file (folder index)` : n.entry.path}>
          {n.entry.kind === 'note' ? n.entry.name.replace(/\.md$/i, '') : n.entry.name}
        </span>
        {#if n.entry.kind === 'dir'}
          {@const prov = vault.draftAgentLabel(n.entry.path)}
          {#if prov}<Badge tone="accent" label={prov} title="Writer agent" />{/if}
          <button
            type="button"
            class="dir-add reveal-on-hover"
            aria-label={`New note in ${n.entry.name}`}
            title={`New note in ${n.entry.name}`}
            tabindex="-1"
            onclick={(e) => { e.stopPropagation(); onNewNote(n.entry.path); }}
          ><Icon name="plus" size={12} /></button>
        {/if}
        {#if renaming === n.entry.path}
          <input dir="auto"
            class="rename"
            aria-label="New name"
            bind:value={renameValue}
            use:focusOnMount={{ select: true }}
            onclick={(e) => e.stopPropagation()}
            onkeydown={(e) => {
              if (e.key === 'Enter' && !isImeComposing(e)) commitRename(n);
              if (e.key === 'Escape') renaming = null;
              e.stopPropagation();
            }}
            onblur={() => commitRename(n)}
          />
        {/if}
        {#if n.entry.kind === 'dir' && n.entry.children > 0}
          <span class="count">{n.entry.children}</span>
        {/if}
      </div>
    {/snippet}
  </VirtualList>
  </div>

  <!-- Vault root drop zone (visible when dragging to move nested items back to root). -->
  <div
    class="root-drop"
    class:over={rootDropOver}
    role="region"
    aria-label="Drop here to move to vault root"
    ondragover={(e) => { e.preventDefault(); rootDropOver = true; dragOver = null; cancelExpandTimer(); }}
    ondragleave={() => (rootDropOver = false)}
    ondrop={onRootDrop}
  >
    {#if rootDropOver}Move to vault root{/if}
  </div>

  {#if trashFailures.length > 0}
    <div class="trash-fail-bar">
      <LoadState
        variant="compact"
        what="selected items"
        errorTitle={`Couldn’t move ${trashFailures.length} ${trashFailures.length === 1 ? 'item' : 'items'} (kept selected)`}
        error={trashFailures.slice(0, 3).map((f) => `${f.path}: ${f.reason}`).join(' · ')}
        empty
        onretry={() => void groupTrash()}
      >
        {#snippet errorActions()}
          <button type="button" class="btn small ghost" onclick={() => (trashFailures = [])}>Dismiss</button>
        {/snippet}
      </LoadState>
    </div>
  {/if}
  {#if selected.size > 0}
    <div class="group-composer">
      <div class="sel-row">
        <select class="sel-select" bind:value={groupProvider} title="Agent provider" aria-label="Agent provider">
          {#each agentProviders() as p (p)}<option value={p}>{harnessLabel(p)}</option>{/each}
        </select>
        <input dir="ltr" class="sel-input" bind:value={groupModel} placeholder="Model (optional)" aria-label="Model override" />
      </div>
      <div class="sel-row">
        <input dir="auto"
          class="sel-input"
          bind:this={groupInputEl}
          bind:value={groupPrompt}
          placeholder="Instruction for the {selected.size} notes… (Enter to send)"
          aria-label="Instruction for the selected notes"
          onkeydown={(e) => { if (e.key === 'Enter' && !isImeComposing(e)) groupSend(); }}
        />
        <button type="button" class="btn small" title="Send ALL {selected.size} selected notes to an agent" disabled={!groupPrompt.trim()} onclick={groupSend}>Send</button>
      </div>
    </div>
  {/if}
  {/if}
</div>
</ListPane>

<style>
  .tree { display: flex; flex-direction: column; min-height: 0; block-size: 100%; }
  .file-items { display: flex; flex-direction: column; flex: 1; min-block-size: 0; }
  .file-items :global(.tree-list) { flex: 1; min-height: 0; overflow-y: auto; }
  .ft-row {
    position: relative;
    gap: 4px;
    border-radius: 0;
    border-block-end: 1px solid var(--separator);
    user-select: none;
    white-space: nowrap;
  }
  .ft-row::before {
    content: '';
    position: absolute;
    inset-block: 0;
    inset-inline-start: 8px;
    inline-size: calc(var(--side-depth) * 16px);
    background: repeating-linear-gradient(90deg, transparent 0 7px, var(--separator) 7px 8px, transparent 8px 16px);
    pointer-events: none;
  }
  .ft-row.reserved .name { color: var(--text-dim); font-style: italic; }
  .ft-row.selected { background: var(--accent-soft); box-shadow: none; }
  .ft-row.selected .name, .ft-row.selected .chev, .ft-row.selected > :global(svg) { color: var(--accent-text); }
  .ft-row.selected .name { font-weight: 600; }
  .ft-row.drag-over { outline: 1px dashed var(--accent-text); outline-offset: -1px; background: var(--accent-soft); }
  .chev { display: inline-flex; flex-shrink: 0; color: var(--text-dim); transition: transform var(--dur-fast); width: 12px; }
  .chev.open { transform: rotate(90deg); }
  .dir-add {
    display: inline-flex; align-items: center; justify-content: center; width: 20px; height: 20px;
    border: none; border-radius: var(--radius-s); background: none; color: var(--text-dim); cursor: pointer; flex-shrink: 0; padding: 0;
  }
  .dir-add:hover { background: var(--hover); color: var(--text); }
  .root-drop {
    min-height: 16px; padding: 2px 8px; font-size: var(--fs-xs); color: var(--text-dim); text-align: center;
    border-top: 1px dashed transparent;
  }
  .root-drop.over { border-top-color: var(--accent-text); background: var(--accent-soft); color: var(--accent-text); padding: 6px 8px; }
  .group-composer { display: flex; flex-direction: column; gap: 6px; padding: 6px 8px; border-top: 1px solid var(--border); background: var(--surface); }
  .trash-fail-bar { padding: 4px 8px; border-top: 1px solid var(--border); }
  .sel-row { display: flex; align-items: center; gap: 6px; }
  .sel-input {
    flex: 1; min-width: 0; background: var(--surface-2); border: 1px solid var(--border);
    border-radius: var(--radius-s); color: var(--text); font-size: var(--fs-xs); padding: 4px 8px;
  }
  .sel-select {
    flex: 0 0 auto; max-width: 45%; background: var(--surface-2); border: 1px solid var(--border);
    border-radius: var(--radius-s); color: var(--text); font-size: var(--fs-xs); padding: 4px 6px;
  }
  .name { overflow: hidden; text-overflow: ellipsis; flex: 1; min-width: 0; }
  .count { font-size: var(--fs-xs); color: var(--text-dim); font-variant-numeric: tabular-nums; }
  .rename {
    position: absolute; inset-inline-start: 40px; inset-inline-end: 8px; background: var(--surface-2);
    border: 1px solid var(--accent); border-radius: var(--radius-s); color: var(--text); font-size: var(--fs-s); padding: 2px 6px; z-index: 2;
  }
</style>
