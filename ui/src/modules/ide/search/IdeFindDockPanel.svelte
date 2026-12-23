<script lang="ts">
  // Persistent "Find" bottom dock panel: walks through Find-in-Path matches
  // grouped by file without closing/reopening the `⌘⇧F` modal.
  import { untrack } from 'svelte';
  import EmptyState from '../../../lib/components/EmptyState.svelte';
  import Icon from '../../../lib/components/Icon.svelte';
  import LoadState from '../../../lib/components/LoadState.svelte';
  import { plural } from '../../../lib/plural';
  import { pushIdeNavLocation } from '../editor/ideEditorStoreBridge.svelte';
  import { ide, ideBasename, type IdeSearchItem } from '../ideStore.svelte';
  import { compileHighlightRegex, highlightMatchSegmentsWithRegex, type HighlightSegment } from './ideFindInPathModel';
  import { ideFindInPath } from './ideFindInPathState.svelte';
  import { compileFileMask } from './ideQuickOpenModel';

  interface MatchGroup {
    path: string;
    relPath: string;
    items: { item: IdeSearchItem; flatIdx: number; hitKey: string; segs: HighlightSegment[] }[];
  }

  let dockFilter = $state('');
  let debouncedFilter = $state('');
  let collapsedFiles = $state<Record<string, boolean>>({});
  let dismissedFiles = $state<Record<string, boolean>>({});
  let dismissedHits = $state<Record<string, boolean>>({});
  // Codex UX #52: capture the resolved folder directory for pinned "Current dir"
  // searches so Refresh stays anchored even after navigating to files elsewhere.
  let pinnedFolderDir = $state<string | null>(null);

  function resolveCurrentActiveDir(): string | null {
    const p = ide.focusedPath ?? ide.activePath;
    if (!p) return ide.target.root || null;
    const idx = p.lastIndexOf('/');
    return idx > 0 ? p.slice(0, idx) : (ide.target.root || null);
  }

  $effect(() => {
    const raw = dockFilter.trim().toLowerCase();
    if (!raw) { debouncedFilter = ''; return; }
    const t = setTimeout(() => { debouncedFilter = raw; }, 80);
    return () => clearTimeout(t);
  });

  // Reset dismissals and snapshot pinned folder scope when a fresh result set lands.
  $effect(() => {
    void ideFindInPath.results;
    const mode = ideFindInPath.scopeMode;
    dismissedFiles = {};
    dismissedHits = {};
    if (mode === 'folder') {
      untrack(() => {
        pinnedFolderDir = resolveCurrentActiveDir();
      });
    } else {
      pinnedFolderDir = null;
    }
  });

  const resolvedScopePath = $derived.by((): string | null => {
    if (ideFindInPath.scopeMode === 'custom' && ideFindInPath.customScopePath.trim()) {
      return ideFindInPath.customScopePath.trim();
    }
    if (ideFindInPath.scopeMode === 'folder') {
      return pinnedFolderDir ?? resolveCurrentActiveDir();
    }
    return null;
  });

  const scopeLabel = $derived.by((): string | null => {
    const p = resolvedScopePath;
    if (!p) return null;
    const rel = ide.relativePath(p);
    return rel && rel !== p ? rel : p;
  });

  const hitKeyOf = (item: IdeSearchItem, idx: number): string => `${item.path}:${item.line ?? 0}:${item.column ?? 0}:${idx}`;

  const fileMaskMatcher = $derived(compileFileMask(ideFindInPath.fileGlob));
  const highlightRe = $derived(
    compileHighlightRegex(ideFindInPath.query, {
      caseSensitive: ideFindInPath.caseSensitive,
      regex: ideFindInPath.regex,
      wholeWord: ideFindInPath.wholeWord,
    }),
  );

  const filteredHits = $derived.by((): Array<{ item: IdeSearchItem; hitKey: string }> => {
    const mask = fileMaskMatcher;
    const q = debouncedFilter;
    const out: Array<{ item: IdeSearchItem; hitKey: string }> = [];
    const results = ideFindInPath.results;
    for (let i = 0; i < results.length; i++) {
      const item = results[i];
      if (dismissedFiles[item.path]) continue;
      const k = hitKeyOf(item, i);
      if (dismissedHits[k]) continue;
      const rel = ide.relativePath(ide.resolvePath(item.path));
      if (mask && !mask(ideBasename(item.path), rel)) continue;
      if (q && !rel.toLowerCase().includes(q) && !item.preview.toLowerCase().includes(q)) continue;
      out.push({ item, hitKey: k });
    }
    return out;
  });

  const groups = $derived.by((): MatchGroup[] => {
    const re = highlightRe;
    const map = new Map<string, MatchGroup>();
    for (let flatIdx = 0; flatIdx < filteredHits.length; flatIdx++) {
      const { item, hitKey } = filteredHits[flatIdx];
      let g = map.get(item.path);
      if (!g) {
        g = { path: item.path, relPath: ide.relativePath(item.path) || ideBasename(item.path), items: [] };
        map.set(item.path, g);
      }
      g.items.push({ item, flatIdx, hitKey, segs: highlightMatchSegmentsWithRegex(item.preview, re) });
    }
    return [...map.values()];
  });

  const allCollapsed = $derived(groups.length > 0 && groups.every((g) => Boolean(collapsedFiles[g.path])));
  const activePos = $derived(
    ideFindInPath.activeIndex >= 0 && ideFindInPath.activeIndex < filteredHits.length
      ? ideFindInPath.activeIndex + 1
      : 0,
  );

  function toggleCollapseAll(): void {
    if (allCollapsed) {
      collapsedFiles = {};
    } else {
      const next: Record<string, boolean> = {};
      for (const g of groups) next[g.path] = true;
      collapsedFiles = next;
    }
  }

  function clearResults(): void {
    ideFindInPath.query = '';
    ideFindInPath.recordResults([], false);
    dockFilter = '';
    debouncedFilter = '';
    collapsedFiles = {};
    dismissedFiles = {};
    dismissedHits = {};
  }

  function jumpToHit(item: IdeSearchItem, flatIdx: number): void {
    ideFindInPath.activeIndex = flatIdx;
    if (ide.focusedPath) pushIdeNavLocation(ide.focusedPath, ide.cursorInfo.line, ide.cursorInfo.col);
    void ide.openFile(item.path, { line: item.line ?? undefined, col: item.column ?? undefined, preview: false });
  }

  function stepMatch(delta: -1 | 1): void {
    const total = filteredHits.length;
    if (total === 0) return;
    const cur = ideFindInPath.activeIndex >= 0 && ideFindInPath.activeIndex < total ? ideFindInPath.activeIndex : (delta > 0 ? -1 : 0);
    const next = (cur + delta + total) % total;
    const entry = filteredHits[next];
    if (collapsedFiles[entry.item.path]) {
      const nextMap = { ...collapsedFiles };
      delete nextMap[entry.item.path];
      collapsedFiles = nextMap;
    }
    jumpToHit(entry.item, next);
  }

  async function rerun(): Promise<void> {
    if (!ideFindInPath.query) return;
    const scopePath = resolvedScopePath;
    await ide.searchWorkspace(ideFindInPath.query, 'text', {
      caseSensitive: ideFindInPath.caseSensitive,
      wholeWord: ideFindInPath.wholeWord,
      regex: ideFindInPath.regex,
      fileGlob: ideFindInPath.fileGlob.trim() || undefined,
      scopePath,
    });
    ideFindInPath.recordResults(ide.searchResults, ide.searchTruncated);
  }
</script>

<div class="fd-root" data-testid="ide-find-dock-panel">
  <header class="fd-bar">
    {#if ideFindInPath.query}
      <span class="fd-query mono" dir="ltr" title={ideFindInPath.query}>“{ideFindInPath.query}”</span>
      {#if scopeLabel}
        <span class="fd-scope mono" dir="ltr" title={resolvedScopePath ?? scopeLabel} data-testid="ide-find-dock-scope">in {scopeLabel}</span>
      {/if}
      <span class="fd-summary">
        {plural(filteredHits.length, 'match', 'matches')} in {plural(groups.length, 'file')}{#if ideFindInPath.truncated} · truncated{/if}
      </span>
    {:else}
      <span class="fd-summary">Find in path</span>
    {/if}
    <span class="fd-grow"></span>
    {#if ideFindInPath.results.length > 0}
      <div class="input-group fd-filter">
        <Icon name="search" size={12} />
        <input
          type="search"
          dir="ltr"
          aria-label="Filter find results"
          placeholder="Filter results…"
          bind:value={dockFilter}
          onkeydown={(e) => { if (e.key === 'Escape' && dockFilter) { e.preventDefault(); dockFilter = ''; debouncedFilter = ''; } }}
        />
      </div>
    {/if}
    {#if filteredHits.length > 0}
      <span class="fd-counter mono dim">{activePos || '–'} / {filteredHits.length}</span>
    {/if}
    <button type="button" class="icon-btn" aria-label="Previous match" title="Previous match" disabled={filteredHits.length === 0} onclick={() => stepMatch(-1)}>
      <Icon name="chevronUp" size={13} />
    </button>
    <button type="button" class="icon-btn" aria-label="Next match" title="Next match" disabled={filteredHits.length === 0} onclick={() => stepMatch(1)}>
      <Icon name="chevronDown" size={13} />
    </button>
    <button
      type="button"
      class="icon-btn"
      aria-label={allCollapsed ? 'Expand all files' : 'Collapse all files'}
      title={allCollapsed ? 'Expand all files' : 'Collapse all files'}
      disabled={groups.length === 0}
      onclick={toggleCollapseAll}
    >
      <Icon name={allCollapsed ? 'unfold' : 'fold'} size={13} />
    </button>
    <button type="button" class="icon-btn" aria-label="Refresh search" title="Refresh search" disabled={!ideFindInPath.query || ide.searchLoading} onclick={() => void rerun()}>
      <Icon name="refresh" size={12} />
    </button>
    <button type="button" class="icon-btn" aria-label="Clear search results" title="Clear search results" disabled={!ideFindInPath.query && ideFindInPath.results.length === 0} onclick={clearResults}>
      <Icon name="trash" size={12} />
    </button>
    <button type="button" class="btn small ghost" onclick={() => ide.openFindInPath({ replace: false })}>
      <Icon name="search" size={12} /> Edit search
    </button>
  </header>

  <div class="fd-body">
    <LoadState what="search matches" variant="panel" loading={ide.searchLoading && filteredHits.length === 0} error={ide.searchError} empty={filteredHits.length === 0} onretry={() => void rerun()}>
      {#snippet emptyView()}
        <EmptyState
          icon="search"
          title={dockFilter.trim() ? 'No results match filter' : ideFindInPath.query ? 'No matches found' : 'No search results in dock'}
          body={dockFilter.trim() ? 'Clear the quick filter to see all results.' : ideFindInPath.query ? 'Try editing the query or clearing the file mask.' : 'Run Find in path (⌘⇧F) and click Open in Dock to keep results open here.'}
          actionLabel={dockFilter.trim() ? 'Clear filter' : 'Find in path'}
          actionIcon={dockFilter.trim() ? 'x' : 'search'}
          actionKind="secondary"
          onaction={() => { if (dockFilter.trim()) { dockFilter = ''; debouncedFilter = ''; } else ide.openFindInPath({ replace: false }); }}
          headingLevel={2}
        />
      {/snippet}

      <div class="fd-list" role="list" aria-label="Find in path results">
        {#each groups as g (g.path)}
          {@const collapsed = Boolean(collapsedFiles[g.path])}
          <div class="fd-group" role="listitem">
            <div class="fd-file reveal-host mono" dir="ltr">
              <button
                type="button"
                class="fd-file-toggle"
                aria-expanded={!collapsed}
                onclick={() => (collapsedFiles = { ...collapsedFiles, [g.path]: !collapsed })}
              >
                <Icon name={collapsed ? 'chevronRight' : 'chevronDown'} size={12} />
                <Icon name="file" size={12} />
                <span class="ellipsis">{g.relPath}</span>
                <span class="fd-count">{g.items.length}</span>
              </button>
              <button
                type="button"
                class="icon-btn reveal-on-hover fd-dismiss"
                aria-label="Dismiss file {g.relPath}"
                title="Dismiss file from results"
                onclick={() => (dismissedFiles = { ...dismissedFiles, [g.path]: true })}
              >
                <Icon name="x" size={12} />
              </button>
            </div>
            {#if !collapsed}
              {#each g.items as { item, flatIdx, hitKey, segs } (hitKey)}
                <div class="fd-hit-row reveal-host" class:active={flatIdx === ideFindInPath.activeIndex}>
                  <button
                    type="button"
                    class="fd-hit"
                    class:active={flatIdx === ideFindInPath.activeIndex}
                    onclick={() => jumpToHit(item, flatIdx)}
                    data-testid="ide-find-dock-hit"
                  >
                    <span class="fd-line mono">{item.line ?? ''}</span>
                    <span class="fd-preview mono" dir="ltr">
                      {#each segs as seg, si (si)}
                        {#if seg.hit}<mark class="fd-hl">{seg.text}</mark>{:else}{seg.text}{/if}
                      {/each}
                    </span>
                  </button>
                  <button
                    type="button"
                    class="icon-btn reveal-on-hover fd-dismiss"
                    aria-label="Dismiss match on line {item.line ?? ''}"
                    title="Dismiss match"
                    onclick={() => (dismissedHits = { ...dismissedHits, [hitKey]: true })}
                  >
                    <Icon name="x" size={12} />
                  </button>
                </div>
              {/each}
            {/if}
          </div>
        {/each}
      </div>
    </LoadState>
  </div>
</div>

<style>
  .fd-root { display: flex; flex-direction: column; flex: 1; min-block-size: 0; min-inline-size: 0; }
  .fd-bar {
    display: flex; align-items: center; gap: var(--sp-2); padding: var(--sp-2) var(--sp-4);
    border-block-end: 1px solid var(--border); background: var(--surface); flex-shrink: 0; flex-wrap: wrap;
  }
  .fd-query { font-size: var(--fs-xs); font-weight: 600; color: var(--text); max-inline-size: 240px; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .fd-scope { font-size: var(--fs-xs); color: var(--text-dim); background: var(--surface-2); border: 1px solid var(--border); border-radius: var(--radius-s); padding: 0 var(--sp-2); max-inline-size: 220px; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .fd-summary { font-size: var(--fs-xs); color: var(--text-dim); }
  .fd-grow { flex: 1; }
  .fd-filter { block-size: 22px; inline-size: 150px; font-size: var(--fs-xs); }
  .fd-counter { font-size: var(--fs-xs); font-variant-numeric: tabular-nums; white-space: nowrap; }
  .fd-body { flex: 1; min-block-size: 0; overflow-y: auto; padding: var(--sp-2) var(--sp-3); }
  .fd-list { display: flex; flex-direction: column; gap: var(--sp-2); }
  .fd-group { display: flex; flex-direction: column; gap: 1px; }
  .fd-file {
    display: flex; align-items: center; gap: var(--sp-1); padding-inline-end: var(--sp-1);
    font-size: var(--fs-xs); font-weight: 600; color: var(--text-dim); background: var(--surface-2); border-radius: var(--radius-s);
  }
  .fd-file-toggle {
    flex: 1; min-inline-size: 0; display: flex; align-items: center; gap: var(--sp-2);
    padding: var(--sp-1) var(--sp-3); border: 0; background: transparent; color: inherit;
    font-size: inherit; font-weight: inherit; text-align: start; cursor: pointer;
  }
  .fd-file-toggle:hover { color: var(--text); }
  .fd-count { margin-inline-start: auto; font-weight: 500; color: var(--text-dim); }
  .fd-hit-row { display: flex; align-items: center; border-radius: var(--radius-s); }
  .fd-hit-row:hover { background: var(--hover); }
  .fd-hit-row.active { background: var(--sel-fill); box-shadow: var(--sel-edge); }
  .fd-hit {
    display: flex; align-items: baseline; gap: var(--sp-3); flex: 1; min-inline-size: 0; padding: var(--sp-1) var(--sp-3);
    border: none; border-radius: var(--radius-s); background: transparent; color: var(--text);
    font-size: var(--fs-xs); text-align: start; cursor: pointer;
  }
  .fd-dismiss { flex-shrink: 0; }
  .fd-line { flex-shrink: 0; min-inline-size: 36px; text-align: end; color: var(--text-dim); font-variant-numeric: tabular-nums; }
  .fd-preview { flex: 1; min-inline-size: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .fd-hl { background: var(--warning-soft); color: var(--text); border-radius: var(--radius-s); padding-inline: 1px; }
</style>
