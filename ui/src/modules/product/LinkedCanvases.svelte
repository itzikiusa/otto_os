<script lang="ts">
  // Canvases linked to this story (canvas scenes whose story_id == this story).
  // Lists them with a click-to-open deep-link into the Canvas module, and a
  // "New canvas" action that creates one already linked to the story.
  import { onDestroy, untrack } from 'svelte';
  import { rel } from '../../lib/stores/now.svelte';
  import Icon, { type IconName } from '../../lib/components/Icon.svelte';
  import { toastError } from '../../lib/toastError';
  import { api } from '../../lib/api/client';
  import { canvas } from '../../lib/stores/canvas.svelte';
  import { router } from '../../lib/router.svelte';
  import { toasts } from '../../lib/toast.svelte';
  import { ctxMenu } from '../../lib/contextmenu.svelte';
  import type { CanvasFormat, CanvasSceneSummary } from '../../lib/canvas/types';
  import LoadState from '../../lib/components/LoadState.svelte';
  import { loadErrorText } from '../../lib/loadError';
  import { keepIfSame } from '../../lib/quietRead';
  import { cueSource } from '../../lib/liveCues';
  import { useResourceSync } from '../../lib/resourceSync.svelte';

  interface Props {
    storyId: string;
  }
  let { storyId }: Props = $props();

  let scenes = $state.raw<CanvasSceneSummary[]>([]);
  let loading = $state(false);
  let creating = $state(false);
  let picking = $state(false);
  let linkingId = $state('');
  /** A failed load — inline with Retry (never a silent "No canvases linked"). */
  let loadError = $state<string | null>(null);
  let loadSeq = 0;
  let alive = true;
  onDestroy(() => {
    alive = false;
    ++loadSeq;
  });

  async function load(targetId = storyId, quiet = false): Promise<void> {
    if (quiet && loading) return;
    const seq = ++loadSeq;
    if (!quiet) loading = true;
    try {
      const list = await api.get<CanvasSceneSummary[]>(`/product/stories/${encodeURIComponent(targetId)}/linked-canvases`);
      if (!alive || seq !== loadSeq || targetId !== storyId) return;
      scenes = keepIfSame(scenes, list);
      loadError = null;
    } catch (e) {
      if (!alive || seq !== loadSeq || targetId !== storyId || quiet) return;
      // Keep the last good list (LoadState shows a stale bar over it).
      loadError = loadErrorText(e);
    } finally {
      if (alive && seq === loadSeq && targetId === storyId) loading = false;
    }
  }

  // A board linked or removed (`product_story`), renamed, drawn on or deleted.
  useResourceSync({
    kinds: ['product_story'],
    source: cueSource({ design_source_changed: (ev) => (ev.kind === 'canvas_scene' ? 'product_story' : null) }),
    refetch: () => load(storyId, true),
    debounceMs: 1_000,
  });

  const PICKER_PAGE = 40;
  let pickerQuery = $state('');
  let pickerLimit = $state(PICKER_PAGE);
  $effect(() => {
    const id = storyId;
    untrack(() => {
      scenes = [];
      loadError = null;
      picking = false;
      pickerQuery = '';
      pickerLimit = PICKER_PAGE;
      if (id) void load(id);
      else ++loadSeq;
    });
  });

  // Existing canvases that aren't already linked to this story (O(1) membership + search + page).
  const linkedIds = $derived(new Set(scenes.map((l) => l.id)));
  const candidates = $derived.by(() => {
    const q = pickerQuery.trim().toLowerCase();
    return canvas.scenes.filter((c) => {
      if (linkedIds.has(c.id)) return false;
      if (!q) return true;
      return c.title.toLowerCase().includes(q) || (c.section ?? '').toLowerCase().includes(q);
    });
  });
  const shownCandidates = $derived(candidates.slice(0, pickerLimit));

  // The picker's own load: a failure shows inline with Retry, and the
  // "No other canvases" line waits for a finished, successful load.
  let pickerLoading = $state(false);
  let pickerError = $state<string | null>(null);

  let pickerReqId = 0;
  async function loadPicker(): Promise<void> {
    const reqId = ++pickerReqId;
    pickerLoading = true;
    pickerError = null;
    try {
      await canvas.loadScenes();
    } catch (e) {
      if (reqId === pickerReqId) pickerError = loadErrorText(e);
    } finally {
      if (reqId === pickerReqId) pickerLoading = false;
    }
  }

  async function openPicker(): Promise<void> {
    picking = !picking;
    if (picking) {
      pickerQuery = '';
      pickerLimit = PICKER_PAGE;
      if (!canvas.scenes.length) await loadPicker();
    }
  }

  async function link(sceneId: string): Promise<void> {
    if (linkingId) return;
    const targetId = storyId;
    linkingId = sceneId;
    try {
      await canvas.updateMeta(sceneId, { story_id: targetId });
      if (!alive || targetId !== storyId) return;
      picking = false;
      await load(targetId);
      if (!alive || targetId !== storyId) return;
      toasts.success('Canvas linked', 'Attached to this story');
    } catch (e) {
      if (!alive) return;
      toastError('Couldn’t link the canvas', e);
    } finally {
      if (alive) linkingId = '';
    }
  }

  function open(id: string): void {
    canvas.pendingOpenId = id;
    router.go('canvas');
  }

  /** A blank doc for a freshly-created scene of the given format — mirrors
   *  CanvasPage's own `blankDoc()` (Canvas module's "New" action). */
  function blankDoc(format: CanvasFormat): unknown {
    if (format === 'excalidraw') {
      return {
        type: 'otto-canvas',
        version: 1,
        format: 'excalidraw',
        source: JSON.stringify({ type: 'excalidraw', version: 2, source: 'otto', elements: [] }),
      };
    }
    if (format === 'd2') {
      return { type: 'otto-canvas', version: 1, format: 'd2', source: '' };
    }
    return { type: 'otto-canvas', version: 1, format: 'mermaid', source: '' };
  }

  /** "New ▾": pick the format from the shared menu, anchored under the button
   *  (same rows as the Canvas module's own "New scene" menu). */
  function newMenu(e: MouseEvent): void {
    ctxMenu.showAt(e.currentTarget as HTMLElement, [
      { label: 'Excalidraw board', icon: 'shapes', action: () => void createLinked('excalidraw') },
      { label: 'Mermaid diagram', icon: 'branch', action: () => void createLinked('mermaid') },
      { label: 'D2 diagram', icon: 'layers', action: () => void createLinked('d2') },
    ], { align: 'end' });
  }

  async function createLinked(format: CanvasFormat): Promise<void> {
    if (creating) return;
    creating = true;
    try {
      const created = await canvas.create('Untitled canvas', blankDoc(format), storyId);
      canvas.pendingOpenId = created.id;
      router.go('canvas');
      toasts.success('Canvas created', 'Linked to this story');
    } catch (e) {
      toastError('Couldn’t create canvas', e);
    } finally {
      creating = false;
    }
  }

  function label(s: CanvasSceneSummary): string {
    return s.section ? `${s.section.replace(/\//g, ' / ')} · ${s.title}` : s.title;
  }

  /** Icon + short label for a scene's source format. */
  function formatMeta(f: CanvasFormat): { icon: IconName; label: string } {
    switch (f) {
      case 'excalidraw': return { icon: 'shapes', label: 'Excalidraw' };
      case 'd2': return { icon: 'layers', label: 'D2' };
      default: return { icon: 'branch', label: 'Mermaid' };
    }
  }

  // The shared, reactive relative time (content.md §7).
  const ago = (iso: string): string => rel(iso);
</script>

<div class="linked-canvases">
  <div class="lc-head">
    <span class="lc-title"><Icon name="shapes" size={14} /> Canvases</span>
    <div class="lc-actions">
      <button class="lc-btn" class:on={picking} onclick={openPicker}>
        <Icon name="plug" size={12} /> Link existing
      </button>
      <button class="lc-btn primary" onclick={newMenu} disabled={creating} aria-haspopup="menu">
        <Icon name="plus" size={12} /> {creating ? 'Creating…' : 'New'}
      </button>
    </div>
  </div>

  <p class="lc-sub">
    Attach a Canvas diagram (architecture, flows, wireframes) to this story — <strong>New</strong> to
    draw one, or <strong>Link existing</strong> to attach a canvas you already have.
  </p>

  {#if picking}
    <div class="lc-picker">
      {#if pickerLoading || pickerError}
        <LoadState what="your canvases" variant="compact" rows={2} loading={pickerLoading} error={pickerError} empty={!canvas.scenes.length} onretry={() => void loadPicker()} />
      {/if}
      {#if pickerLoading || (pickerError && !canvas.scenes.length)}
        <!-- Loading / failed: the LoadState above says so. -->
      {:else}
        <input
          type="search"
          dir="auto"
          class="input lc-filter"
          placeholder="Filter canvases…"
          aria-label="Filter canvases to link"
          bind:value={pickerQuery}
          oninput={() => (pickerLimit = PICKER_PAGE)}
        />
        {#if !candidates.length}
          <p class="lc-empty">{pickerQuery.trim() ? 'No matching canvases.' : 'No other canvases to link.'}</p>
        {:else}
          {#each shownCandidates as c (c.id)}
            <button class="lc-cand" onclick={() => link(c.id)} disabled={!!linkingId}>
              <Icon name="shapes" size={12} />
              <span class="lc-name">{label(c)}</span>
              {#if linkingId === c.id}<span class="lc-busy">Linking…</span>{:else}<Icon name="plus" size={12} />{/if}
            </button>
          {/each}
          {#if candidates.length > pickerLimit}
            <button type="button" class="btn small ghost" onclick={() => (pickerLimit += PICKER_PAGE)}>
              Show more ({candidates.length - pickerLimit} remaining)
            </button>
          {/if}
        {/if}
      {/if}
    </div>
  {/if}
  <LoadState what="linked canvases" variant="compact" rows={2} {loading} error={loadError} empty={!scenes.length} onretry={() => void load()}>
    {#snippet emptyView()}
      <p class="lc-empty">No canvases linked yet. Create one to design this story visually.</p>
    {/snippet}
    <ul class="lc-list">
      {#each scenes as s (s.id)}
        <li>
          <button class="lc-row" onclick={() => open(s.id)} title="Open in Canvas">
            <Icon name="shapes" size={13} />
            <span class="lc-name">{label(s)}</span>
            {#if s.format}
              <span class="lc-format-chip" title={formatMeta(s.format).label}>
                <Icon name={formatMeta(s.format).icon} size={12} />
                {formatMeta(s.format).label}
              </span>
            {/if}
            <span class="lc-updated">{ago(s.updated_at)}</span>
            <Icon name="chevronRight" size={13} />
          </button>
        </li>
      {/each}
    </ul>
  </LoadState>
</div>

<style>
  .linked-canvases {
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    background: var(--surface);
    padding: 10px 12px;
  }
  .lc-sub {
    margin: 6px 0 2px;
    font-size: var(--fs-xs);
    line-height: 1.5;
    color: var(--text-dim);
  }
  .lc-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    margin-bottom: 6px;
  }
  .lc-title {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    font-size: var(--fs-s);
    font-weight: 600;
    color: var(--text-dim);
    text-transform: uppercase;
    letter-spacing: .06em;
  }
  .lc-actions {
    display: flex;
    gap: 6px;
  }
  .lc-btn {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    border: 1px solid var(--border);
    background: var(--bg);
    color: var(--text);
    border-radius: var(--radius-s);
    padding: 2px 8px;
    font-size: var(--fs-s);
    font-weight: 600;
    cursor: pointer;
  }
  .lc-btn:hover,
  .lc-btn.on {
    border-color: var(--accent);
    color: var(--accent-text);
  }
  .lc-btn.primary {
    background: var(--accent-solid);
    color: var(--accent-contrast);
    border-color: var(--accent-solid);
  }
  .lc-btn.primary:hover {
    color: var(--accent-contrast);
    filter: brightness(1.08);
  }
  .lc-picker {
    display: flex;
    flex-direction: column;
    gap: 2px;
    margin-bottom: 8px;
    max-height: 180px;
    overflow-y: auto;
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    padding: 4px;
    background: var(--bg);
  }
  .lc-cand {
    width: 100%;
    display: flex;
    align-items: center;
    gap: 6px;
    padding: 4px 6px;
    border: none;
    background: none;
    color: var(--text);
    border-radius: var(--radius-s);
    cursor: pointer;
    text-align: start;
    font-size: var(--fs-s);
  }
  .lc-cand:hover {
    background: var(--hover);
  }
  .lc-busy {
    color: var(--text-dim);
  }
  .lc-empty {
    margin: 4px 0 2px;
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  .lc-list {
    list-style: none;
    margin: 0;
    padding: 0;
    display: flex;
    flex-direction: column;
    gap: 2px;
  }
  .lc-row {
    width: 100%;
    display: flex;
    align-items: center;
    gap: 8px;
    padding: 6px 8px;
    border: none;
    background: none;
    color: var(--text);
    border-radius: var(--radius-s);
    cursor: pointer;
    text-align: start;
  }
  .lc-row:hover {
    background: var(--hover);
  }
  .lc-name {
    flex: 1 1 auto;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    font-size: var(--fs-m);
  }
  .lc-format-chip {
    flex-shrink: 0;
    display: inline-flex;
    align-items: center;
    gap: 2px;
    font-size: var(--fs-xs);
    font-weight: 600;
    text-transform: uppercase;
    letter-spacing: .06em;
    padding: 2px 6px;
    border-radius: 999px;
    background: color-mix(in srgb, var(--text-dim) 14%, transparent);
    color: var(--text-dim);
  }
  .lc-updated {
    flex-shrink: 0;
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
</style>
