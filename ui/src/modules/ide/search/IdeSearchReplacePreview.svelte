<script lang="ts">
  // Multi-file regex capture-group replace preview panel (OT-16.21), split out of
  // `IdeSearchEverywhere.svelte` to keep the quick-open sheet concise.
  import Badge from '../../../lib/components/Badge.svelte';
  import Icon from '../../../lib/components/Icon.svelte';
  import { plural } from '../../../lib/plural';
  import { ide } from '../ideStore.svelte';
  import { highlightMatchSegmentsWithRegex } from './ideFindInPathModel';

  let {
    highlightRe,
    replaceHighlightRe,
    showAllPreviews = $bindable(false),
    onopenfile,
    onreplacefile,
    onloadmorefiles,
  }: {
    highlightRe: RegExp | null;
    replaceHighlightRe: RegExp | null;
    showAllPreviews: boolean;
    onopenfile: (path: string) => void;
    onreplacefile: (path: string) => void;
    onloadmorefiles?: () => Promise<void> | void;
  } = $props();

  const MATCH_COLLAPSED_LIMIT = 10;
  let expandedMatchesByPath = $state<Record<string, boolean>>({});
  let loadingMoreFiles = $state(false);

  async function onExpandMoreFiles(): Promise<void> {
    showAllPreviews = true;
    if (!onloadmorefiles || loadingMoreFiles) return;
    loadingMoreFiles = true;
    try {
      await onloadmorefiles();
    } finally {
      loadingMoreFiles = false;
    }
  }

  function toggleExpandMatches(filePath: string): void {
    expandedMatchesByPath = {
      ...expandedMatchesByPath,
      [filePath]: !expandedMatchesByPath[filePath],
    };
  }

  const captureByPath = $derived.by(() => {
    const map = new Map<string, import('../shell/ideSearchEnhanced').FileCaptureReplacePreview>();
    for (const f of ide.replacePreview?.capturePlan?.files ?? []) map.set(f.path, f);
    return map;
  });

  const shownItems = $derived.by(() => {
    const all = ide.replacePreview?.previews ?? [];
    const shown = showAllPreviews ? all : all.slice(0, 12);
    return shown.map((preview) => ({
      preview,
      relPath: ide.relativePath(ide.resolvePath(preview.path)),
      captures: captureByPath.get(preview.path) ?? null,
      beforeSegs: highlightMatchSegmentsWithRegex(preview.sample_before, highlightRe),
      afterSegs: highlightMatchSegmentsWithRegex(preview.sample_after, replaceHighlightRe),
    }));
  });
</script>

{#if ide.replacePreview}
  {@const allPreviews = ide.replacePreview.previews}
  <div class="srp-box" data-testid="ide-replace-preview-box">
    <div class="srp-head">
      <span>Preview: {plural(ide.replacePreview.replacements, 'occurrence')} in {plural(ide.replacePreview.files_changed, 'file')}</span>
      {#if ide.replacePreview.capturePlan && ide.replacePreview.capturePlan.conflictingFiles > 0}
        <Badge tone="warn" label={`${plural(ide.replacePreview.capturePlan.conflictingFiles, 'conflict')}`} />
      {/if}
    </div>
    {#each shownItems as item (item.preview.path)}
      {@const p = item.preview}
      <div class="srp-item" dir="ltr">
        <div class="srp-top">
          <button type="button" class="srp-file-btn" title="Open {item.relPath}" onclick={() => onopenfile(ide.resolvePath(p.path))}>
            <Icon name="file" size={12} />
            <span class="srp-file">{item.relPath} ({plural(p.count, 'match', 'matches')})</span>
          </button>
          <button type="button" class="btn small ghost" disabled={ide.replaceLoading} onclick={() => onreplacefile(p.path)}>
            Replace file
          </button>
        </div>
        {#if item.captures && item.captures.matches.length > 0}
          {@const isExpanded = Boolean(expandedMatchesByPath[p.path])}
          {@const visibleMatches = isExpanded ? item.captures.matches : item.captures.matches.slice(0, MATCH_COLLAPSED_LIMIT)}
          {#each visibleMatches as m (m.id)}
            <div class="srp-before">- L{m.line}: {m.originalMatch}</div>
            <div class="srp-after">+ L{m.line}: {m.expandedReplacement}</div>
          {/each}
          {#if item.captures.matches.length > MATCH_COLLAPSED_LIMIT}
            <button
              type="button"
              class="btn small ghost srp-more"
              onclick={() => toggleExpandMatches(p.path)}
              data-testid="ide-replace-expand-matches"
            >
              {isExpanded
                ? 'Show fewer matches'
                : `Show all ${item.captures.matches.length} matches (+${item.captures.matches.length - MATCH_COLLAPSED_LIMIT} more)`}
            </button>
          {/if}
        {:else}
          <div class="srp-before">- {#each item.beforeSegs as seg, si (si)}{#if seg.hit}<mark class="srp-hl-del">{seg.text}</mark>{:else}{seg.text}{/if}{/each}</div>
          <div class="srp-after">+ {#each item.afterSegs as seg, si (si)}{#if seg.hit}<mark class="srp-hl-add">{seg.text}</mark>{:else}{seg.text}{/if}{/each}</div>
        {/if}
      </div>
    {/each}
    {#if (!showAllPreviews && allPreviews.length > 12) || (showAllPreviews && (ide.replacePreview.capturePlan?.files.length ?? 0) < allPreviews.length)}
      <button
        type="button"
        class="btn small ghost srp-more"
        disabled={loadingMoreFiles}
        onclick={() => void onExpandMoreFiles()}
        data-testid="ide-replace-expand-files"
      >
        {#if loadingMoreFiles}
          Loading remaining file captures…
        {:else if !showAllPreviews && allPreviews.length > 12}
          Show +{allPreviews.length - 12} more files ({allPreviews.length} total)
        {:else}
          Load remaining file captures ({allPreviews.length - (ide.replacePreview.capturePlan?.files.length ?? 0)} more)
        {/if}
      </button>
    {/if}
  </div>
{/if}

<style>
  .srp-box { display: flex; flex-direction: column; gap: var(--sp-3); max-block-size: 180px; overflow-y: auto; flex-shrink: 0; padding: var(--sp-3) var(--sp-4); background: var(--surface-2); border: 1px solid var(--border); border-radius: var(--radius-s); font-size: var(--fs-xs); }
  .srp-head { display: flex; align-items: center; justify-content: space-between; gap: var(--sp-2); font-weight: 600; color: var(--text); }
  .srp-item { font-family: var(--font-mono); font-size: var(--fs-xs); border-block-start: 1px solid var(--border); padding-block-start: var(--sp-2); }
  .srp-top { display: flex; align-items: center; justify-content: space-between; gap: var(--sp-3); }
  .srp-file-btn { display: inline-flex; align-items: center; gap: 4px; min-inline-size: 0; padding: 0; border: 0; background: transparent; color: var(--text-dim); font-family: inherit; font-size: inherit; cursor: pointer; }
  .srp-file-btn:hover { color: var(--accent-text); text-decoration: underline; }
  .srp-file { color: inherit; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .srp-before { color: var(--danger); overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .srp-after { color: var(--success); overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .srp-hl-del { background: var(--danger-soft); color: var(--danger); border-radius: var(--radius-s); padding-inline: 1px; }
  .srp-hl-add { background: var(--success-soft); color: var(--success); border-radius: var(--radius-s); padding-inline: 1px; }
  .srp-more { align-self: flex-start; }
</style>
