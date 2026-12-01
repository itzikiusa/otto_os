<script lang="ts">
  // Persistent "Find" bottom dock panel: walks through Find-in-Path matches
  // grouped by file without closing/reopening the `⌘⇧F` modal.
  import EmptyState from '../../../lib/components/EmptyState.svelte';
  import Icon from '../../../lib/components/Icon.svelte';
  import LoadState from '../../../lib/components/LoadState.svelte';
  import { plural } from '../../../lib/plural';
  import { pushIdeNavLocation } from '../editor/ideEditorStoreBridge.svelte';
  import { ide, ideBasename, type IdeSearchItem } from '../ideStore.svelte';
  import { highlightMatchSegments } from './ideFindInPathModel';
  import { ideFindInPath } from './ideFindInPathState.svelte';
  import { matchesFileMask } from './ideQuickOpenModel';

  interface MatchGroup {
    path: string;
    relPath: string;
    items: { item: IdeSearchItem; flatIdx: number }[];
  }

  const filteredHits = $derived.by((): IdeSearchItem[] =>
    ideFindInPath.results.filter((item) =>
      matchesFileMask(ideBasename(item.path), ide.relativePath(ide.resolvePath(item.path)), ideFindInPath.fileGlob),
    ),
  );

  const groups = $derived.by((): MatchGroup[] => {
    const map = new Map<string, MatchGroup>();
    filteredHits.forEach((item, flatIdx) => {
      let g = map.get(item.path);
      if (!g) {
        g = { path: item.path, relPath: ide.relativePath(item.path) || ideBasename(item.path), items: [] };
        map.set(item.path, g);
      }
      g.items.push({ item, flatIdx });
    });
    return [...map.values()];
  });

  function jumpToHit(item: IdeSearchItem, flatIdx: number): void {
    ideFindInPath.activeIndex = flatIdx;
    if (ide.focusedPath) pushIdeNavLocation(ide.focusedPath, ide.cursorInfo.line, ide.cursorInfo.col);
    void ide.openFile(item.path, { line: item.line ?? undefined, col: item.column ?? undefined, preview: false });
  }

  function stepMatch(delta: -1 | 1): void {
    const total = filteredHits.length;
    if (total === 0) return;
    const next = (ideFindInPath.activeIndex + delta + total) % total;
    jumpToHit(filteredHits[next], next);
  }

  async function rerun(): Promise<void> {
    if (!ideFindInPath.query) return;
    const scopePath =
      ideFindInPath.scopeMode === 'custom' && ideFindInPath.customScopePath.trim()
        ? ideFindInPath.customScopePath.trim()
        : ideFindInPath.scopeMode === 'folder' && ide.activePath
          ? ide.activePath.slice(0, Math.max(0, ide.activePath.lastIndexOf('/'))) || ide.target.root
          : null;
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
      <span class="fd-summary">
        {plural(filteredHits.length, 'match', 'matches')} in {plural(groups.length, 'file')}{#if ideFindInPath.truncated} · truncated{/if}
      </span>
    {:else}
      <span class="fd-summary">Find in path</span>
    {/if}
    <span class="fd-grow"></span>
    <button type="button" class="icon-btn" aria-label="Previous match" title="Previous match" disabled={filteredHits.length === 0} onclick={() => stepMatch(-1)}>
      <Icon name="chevronUp" size={13} />
    </button>
    <button type="button" class="icon-btn" aria-label="Next match" title="Next match" disabled={filteredHits.length === 0} onclick={() => stepMatch(1)}>
      <Icon name="chevronDown" size={13} />
    </button>
    <button type="button" class="icon-btn" aria-label="Refresh search" title="Refresh search" disabled={!ideFindInPath.query || ide.searchLoading} onclick={() => void rerun()}>
      <Icon name="refresh" size={12} />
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
          title={ideFindInPath.query ? 'No matches found' : 'No search results in dock'}
          body={ideFindInPath.query ? 'Try editing the query or clearing the file mask.' : 'Run Find in path (⌘⇧F) and click Open in Dock to keep results open here.'}
          actionLabel="Find in path"
          actionIcon="search"
          actionKind="secondary"
          onaction={() => ide.openFindInPath({ replace: false })}
          headingLevel={2}
        />
      {/snippet}

      <div class="fd-list" role="list" aria-label="Find in path results">
        {#each groups as g (g.path)}
          <div class="fd-group" role="listitem">
            <div class="fd-file mono" dir="ltr">
              <Icon name="file" size={12} />
              <span class="ellipsis">{g.relPath}</span>
              <span class="fd-count">{g.items.length}</span>
            </div>
            {#each g.items as { item, flatIdx } (`${item.path}:${item.line ?? 0}:${item.column ?? 0}:${flatIdx}`)}
              <button
                type="button"
                class="fd-hit"
                class:active={flatIdx === ideFindInPath.activeIndex}
                onclick={() => jumpToHit(item, flatIdx)}
                data-testid="ide-find-dock-hit"
              >
                <span class="fd-line mono">{item.line ?? ''}</span>
                <span class="fd-preview mono" dir="ltr">
                  {#each highlightMatchSegments(item.preview, ideFindInPath.query, { caseSensitive: ideFindInPath.caseSensitive, regex: ideFindInPath.regex, wholeWord: ideFindInPath.wholeWord }) as seg, si (si)}
                    {#if seg.hit}<mark class="fd-hl">{seg.text}</mark>{:else}{seg.text}{/if}
                  {/each}
                </span>
              </button>
            {/each}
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
    border-block-end: 1px solid var(--border); background: var(--surface); flex-shrink: 0;
  }
  .fd-query { font-size: var(--fs-xs); font-weight: 600; color: var(--text); max-inline-size: 240px; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .fd-summary { font-size: var(--fs-xs); color: var(--text-dim); }
  .fd-grow { flex: 1; }
  .fd-body { flex: 1; min-block-size: 0; overflow-y: auto; padding: var(--sp-2) var(--sp-3); }
  .fd-list { display: flex; flex-direction: column; gap: var(--sp-2); }
  .fd-group { display: flex; flex-direction: column; gap: 1px; }
  .fd-file {
    display: flex; align-items: center; gap: var(--sp-2); padding: var(--sp-1) var(--sp-3);
    font-size: var(--fs-xs); font-weight: 600; color: var(--text-dim); background: var(--surface-2); border-radius: var(--radius-s);
  }
  .fd-count { margin-inline-start: auto; font-weight: 500; color: var(--text-dim); }
  .fd-hit {
    display: flex; align-items: baseline; gap: var(--sp-3); inline-size: 100%; padding: var(--sp-1) var(--sp-3);
    border: none; border-radius: var(--radius-s); background: transparent; color: var(--text);
    font-size: var(--fs-xs); text-align: start; cursor: pointer;
  }
  .fd-hit:hover { background: var(--hover); }
  .fd-hit.active { background: var(--accent-soft); }
  .fd-line { flex-shrink: 0; min-inline-size: 36px; text-align: end; color: var(--text-dim); font-variant-numeric: tabular-nums; }
  .fd-preview { flex: 1; min-inline-size: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .fd-hl { background: var(--warning-soft); color: var(--text); border-radius: var(--radius-s); padding-inline: 1px; }
</style>
