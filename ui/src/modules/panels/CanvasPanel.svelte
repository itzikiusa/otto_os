<script lang="ts" module>
  import { getDateTimeFormat } from '../../lib/intlCache';
  const CANVAS_FULL_FMT = getDateTimeFormat(undefined, { year: 'numeric', month: 'numeric', day: 'numeric', hour: 'numeric', minute: '2-digit', second: '2-digit' });
  const fmtSceneTime = (iso: string): string => { const d = new Date(iso); return Number.isNaN(d.getTime()) ? iso : CANVAS_FULL_FMT.format(d); };
</script>

<script lang="ts">
  import { safeJsonParseObject } from '../../lib/safeJson';
  import { untrack } from 'svelte';
  import Badge from '../../lib/components/Badge.svelte';
  // Per-session Canvas references: the scenes attached to the focused agent
  // session (via GET/POST/DELETE /sessions/{id}/canvas-refs). Each row shows a
  // format chip + an expandable inline SVG preview (mermaid/d2 — rendered from
  // the scene's live source; Excalidraw rows show a static "board" card
  // instead of mounting the heavy editor here). Live updates arrive via
  // canvasRefsBus (attach/detach) and canvasDocBus (an open scene's source
  // changing while an agent edits it).
  import { ws } from '../../lib/stores/workspace.svelte';
  import { toastError } from '../../lib/toastError';
  import { loadErrorText } from '../../lib/loadError';
  import { ui } from '../../lib/stores/ui.svelte';
  import { canvasRefsBus, canvasDocBus } from '../../lib/events.svelte';
  import { api } from '../../lib/api/client';
  import { rel } from '../../lib/stores/now.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import EmptyState from '../../lib/components/EmptyState.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import type { CanvasDoc, CanvasFormat, CanvasScene, CanvasSceneSummary } from '../../lib/canvas/types';

  const session = $derived(ws.activeSession);
  const sessionId = $derived(session?.id ?? null);

  let refs = $state.raw<CanvasSceneSummary[]>([]);
  let loading = $state(false);
  let loadError = $state<string | null>(null);
  // Which session `refs` belongs to. On a session switch the previous
  // session's rows are dropped at once (not shown under the new session until
  // the fetch lands), and a slower response for an older session is ignored.
  let refsFor: string | null = null;
  let loadSeq = 0;

  async function load(): Promise<void> {
    const sid = sessionId;
    const seq = ++loadSeq;
    if (!sid) {
      refs = [];
      refsFor = null;
      return;
    }
    if (refsFor !== sid) {
      refs = [];
      refsFor = sid;
    }
    loading = true;
    loadError = null;
    try {
      const rows = await api.get<CanvasSceneSummary[]>(`/sessions/${encodeURIComponent(sid)}/canvas-refs`);
      if (seq === loadSeq) refs = rows;
    } catch (e) {
      if (seq === loadSeq) loadError = loadErrorText(e);
    } finally {
      if (seq === loadSeq) loading = false;
    }
  }

  // Load whenever the focused session changes; drop the prior session's preview state.
  $effect(() => {
    const sid = sessionId;
    expanded = {};
    previews = {};
    attachOpen = false;
    attachQuery = '';
    if (sid) void load();
    else {
      loadSeq++;
      refs = [];
      refsFor = null;
      loading = false;
      loadError = null;
    }
  });

  // Reload on attach/detach for THIS session (from anywhere: this panel, the
  // Canvas module's "Attach to session" flow, or an MCP write tool).
  $effect(() => {
    const t = canvasRefsBus.tick;
    if (t > 0 && canvasRefsBus.sessionId === sessionId) void load();
  });

  // -- expandable inline preview -----------------------------------------

  let expanded = $state<Record<string, boolean>>({});
  interface Preview {
    key: string;
    svg?: string;
    error?: string;
    loading?: boolean;
  }
  let previews = $state<Record<string, Preview>>({});

  async function renderFromDoc(sceneId: string, doc: CanvasDoc, key: string, ownerSid: string | null = sessionId): Promise<void> {
    const format: CanvasFormat = doc.format ?? 'mermaid';
    if (format === 'excalidraw') return; // static card — nothing to render
    // The live render effect must not subscribe to the preview it replaces.
    previews = untrack(() => ({ ...previews, [sceneId]: { key, loading: true } }));
    const isStale = (): boolean => sessionId !== ownerSid || previews[sceneId]?.key !== key;
    const renderId = `canvas-panel-${sceneId}`;
    const source = doc.source ?? '';
    // Both renderers theme by scheme — a light Mermaid figure on the dark
    // panel was unreadable (same defect as ActionCard, S18-307).
    const dark = ui.resolvedScheme === 'dark';
    // The bridges pull the render queue. Load one only when a preview expands,
    // so opening the panel does not fetch Mermaid or D2.
    try {
      const out =
        format === 'd2'
          ? await (await import('../canvas/d2')).renderD2(renderId, source, { sketch: doc.sketch, dark, isStale })
          : await (await import('../../lib/render/mermaid')).renderMermaid(renderId, source, { dark, isStale });
      if (isStale() || out.stale) return;
      previews = { ...previews, [sceneId]: { key, svg: out.svg, error: out.error } };
    } catch (e) {
      if (isStale()) return;
      previews = { ...previews, [sceneId]: { key, error: loadErrorText(e) } };
    }
  }

  async function togglePreview(ref: CanvasSceneSummary): Promise<void> {
    const open = !expanded[ref.id];
    expanded = { ...expanded, [ref.id]: open };
    if (!open || ref.format === 'excalidraw') return;

    const ownerSid = sessionId;
    const key = `${ref.id}:${ref.updated_at}:${ui.resolvedScheme}`;
    if (previews[ref.id]?.key === key && !previews[ref.id]?.error) return; // cached — same scene revision

    previews = { ...previews, [ref.id]: { key, loading: true } };
    const isStale = (): boolean => sessionId !== ownerSid || previews[ref.id]?.key !== key;
    try {
      const scene = await api.get<CanvasScene>(`/canvas/scenes/${encodeURIComponent(ref.id)}`);
      if (isStale()) return;
      const parsedDoc = safeJsonParseObject<Record<string, unknown>>(scene.doc_json, {});
      const doc = Object.keys(parsedDoc).length ? (parsedDoc as unknown as CanvasDoc) : null;
      if (!doc || typeof doc.source !== 'string') {
        previews = { ...previews, [ref.id]: { key, error: 'No renderable source' } };
        return;
      }
      await renderFromDoc(ref.id, doc, key, ownerSid);
    } catch (e) {
      if (isStale()) return;
      previews = { ...previews, [ref.id]: { key, error: loadErrorText(e) } };
    }
  }

  // Live re-render: an open, expanded, referenced scene's source changed
  // while an agent edits it (canvas_updated). Render straight from the pushed
  // doc — no refetch needed.
  $effect(() => {
    const sceneId = canvasDocBus.sceneId;
    const tick = canvasDocBus.tick;
    if (tick === 0 || !sceneId) return;
    if (!expanded[sceneId] || !refs.some((r) => r.id === sceneId)) return;
    const doc = canvasDocBus.doc as CanvasDoc | null;
    if (!doc || typeof doc.source !== 'string') return;
    void renderFromDoc(sceneId, doc, `live:${tick}`);
  });

  // -- row actions ---------------------------------------------------------

  /** Canvas folded into Design Hall: a scene opens as its Hall mirror (lazy:
   *  the Hall's nav pulls in the product store, too heavy for this panel). */
  async function openInCanvas(sceneId: string): Promise<void> {
    try {
      const { openSceneInHall } = await import('../design-hall/nav'); // ui-guards: allow — Canvas boards open in Design Hall
      await openSceneInHall(sceneId);
    } catch (e) {
      toastError('Couldn’t open Design Hall', e);
    }
  }

  const detachingIds = new Set<string>();
  async function detach(sceneId: string): Promise<void> {
    const sid = sessionId;
    const active = typeof detachingIds !== 'undefined' ? detachingIds : null;
    if (!sid || active?.has(sceneId)) return;
    active?.add(sceneId);
    try {
      await api.del(`/sessions/${encodeURIComponent(sid)}/canvas-refs/${encodeURIComponent(sceneId)}`);
      if (sessionId !== sid) return;
      refs = refs.filter((r) => r.id !== sceneId);
    } catch (e) {
      toastError('Couldn’t detach the canvas', e);
    } finally {
      active?.delete(sceneId);
    }
  }

  // -- footer: attach existing / create new --------------------------------

  let attachOpen = $state(false);
  let attachQuery = $state('');
  let allScenes = $state.raw<CanvasSceneSummary[]>([]);
  let attachSeq = 0;
  let attachLoading = $state(false);
  let attachError = $state<string | null>(null);
  let creating = $state(false);

  // Re-list on every open: scenes created since the last open (here, on the
  // Canvas page or by an agent) must show up, and a failed fetch must not
  // read as "no scenes".
  async function loadAllScenes(): Promise<void> {
    const seq = ++attachSeq;
    attachLoading = true;
    attachError = null;
    try {
      const rows = await api.get<CanvasSceneSummary[]>('/canvas/scenes');
      if (seq === attachSeq) allScenes = rows;
    } catch (e) {
      if (seq === attachSeq) attachError = loadErrorText(e);
    } finally {
      if (seq === attachSeq) attachLoading = false;
    }
  }

  async function toggleAttachPicker(): Promise<void> {
    attachOpen = !attachOpen;
    if (attachOpen) await loadAllScenes();
  }

  const attachCandidates = $derived(
    allScenes
      .filter((s) => s.workspace_id === session?.workspace_id)
      .filter((s) => !refs.some((r) => r.id === s.id))
      .filter((s) => s.title.toLowerCase().includes(attachQuery.trim().toLowerCase())),
  );

  async function attachExisting(sceneId: string): Promise<void> {
    const sid = sessionId;
    if (!sid) return;
    try {
      await api.post(`/sessions/${encodeURIComponent(sid)}/canvas-refs`, { scene_id: sceneId });
      if (sessionId !== sid) return;
      attachOpen = false;
      attachQuery = '';
      await load();
    } catch (e) {
      toastError('Couldn’t attach the canvas', e);
    }
  }

  async function createNewScene(): Promise<void> {
    const sid = sessionId;
    const wsId = session?.workspace_id;
    if (!sid || !wsId || creating) return;
    creating = true;
    try {
      const doc: CanvasDoc = { type: 'otto-canvas', version: 1, format: 'mermaid', source: '' };
      const created = await api.post<CanvasScene>(`/workspaces/${encodeURIComponent(wsId)}/canvas/scenes`, {
        title: 'Untitled canvas',
        doc,
      });
      await api.post(`/sessions/${encodeURIComponent(sid)}/canvas-refs`, { scene_id: created.id });
      if (sessionId !== sid) return;
      await openInCanvas(created.id);
      await load();
    } catch (e) {
      toastError('Couldn’t create canvas', e);
    } finally {
      creating = false;
    }
  }

  // -- display helpers -------------------------------------------------------

  const FORMAT_LABEL: Record<CanvasFormat, string> = {
    mermaid: 'mermaid',
    d2: 'd2',
    excalidraw: 'board',
  };

  function formatOf(ref: CanvasSceneSummary): CanvasFormat {
    return ref.format ?? 'mermaid';
  }

  function label(s: CanvasSceneSummary): string {
    return s.section ? `${s.section.replace(/\//g, ' / ')} · ${s.title}` : s.title;
  }

</script>

{#if !session}
  <EmptyState
    icon="shapes"
    title="No session selected"
    body="Open or focus an agent session to see its referenced canvases."
  />
{:else}
  <div class="canvas-panel">
    <div class="cp-list">
      <!-- First load: skeleton; a failed refresh keeps the list under a slim
           stale bar; only a failure with nothing loaded replaces it. -->
      <LoadState what="this session’s canvases" variant="compact" {loading} error={loadError} empty={refs.length === 0} onretry={() => void load()}>
        {#snippet emptyView()}
          <EmptyState
            icon="shapes"
            title="No canvases referenced"
            body="Attach one below, or ask the agent to draw a diagram."
          />
        {/snippet}
        <ul class="scenes">
          {#each refs as ref (ref.id)}
            <li class="scene-row">
              <!-- One real toggle button (chevron + title + meta); the row's own
                   actions are its siblings, never nested inside it. -->
              <div class="scene-main">
                <button class="scene-body" aria-expanded={!!expanded[ref.id]} onclick={() => void togglePreview(ref)}>
                  <span class="scene-chevron">
                    {#if formatOf(ref) !== 'excalidraw'}
                      <Icon name={expanded[ref.id] ? 'chevronDown' : 'chevronRight'} size={12} />
                    {/if}
                  </span>
                  <span class="scene-text">
                    <span class="scene-title">{label(ref)}</span>
                    <span class="scene-meta">
                      <Badge tone={formatOf(ref) === 'd2' ? 'accent' : 'neutral'} label={FORMAT_LABEL[formatOf(ref)]} />
                      <span class="scene-time mono" title={fmtSceneTime(ref.updated_at)}>{rel(ref.updated_at)}</span>
                    </span>
                  </span>
                </button>
                <div class="scene-actions">
                  <button class="icon-btn" title="Open in Design Hall" aria-label="Open in Design Hall" onclick={() => openInCanvas(ref.id)}>
                    <Icon name="shapes" size={13} />
                  </button>
                  <button
                    class="icon-btn"
                    title="Detach from this session"
                    aria-label="Detach from this session"
                    onclick={() => detach(ref.id)}
                  >
                    <Icon name="x" size={13} />
                  </button>
                </div>
              </div>
              {#if expanded[ref.id]}
                <div class="scene-preview">
                  {#if formatOf(ref) === 'excalidraw'}
                    <div class="board-card">
                      <Icon name="shapes" size={16} />
                      <span>Excalidraw board — open it in Design Hall to view or edit</span>
                    </div>
                  {:else if previews[ref.id]?.loading}
                    <p class="empty-line dim">Rendering…</p>
                  {:else if previews[ref.id]?.error}
                    <p class="empty-line dim">Couldn’t render this preview. {previews[ref.id]?.error}</p>
                  {:else if previews[ref.id]?.svg}
                    <!-- eslint-disable-next-line svelte/no-at-html-tags -->
                    <div class="svg-wrap">{@html previews[ref.id]?.svg}</div>
                  {:else}
                    <p class="empty-line dim">Empty diagram.</p>
                  {/if}
                </div>
              {/if}
            </li>
          {/each}
        </ul>
      </LoadState>
    </div>

    <div class="cp-footer">
      {#if attachOpen}
        <div class="attach-picker">
          <div class="side-search">
            <Icon name="search" size={14} />
            <input dir="ltr"
              class="attach-search"
              placeholder="Filter scenes to attach…"
              aria-label="Filter scenes to attach"
              bind:value={attachQuery}
              spellcheck="false"
            />
          </div>
          {#if attachLoading || attachError}
            <LoadState what="scenes" variant="compact" loading={attachLoading} error={attachError} empty onretry={() => void loadAllScenes()} />
          {:else if attachCandidates.length === 0}
            <p class="empty-line dim">
              {attachQuery.trim()
                ? `No scenes match "${attachQuery.trim()}".`
                : 'No other scenes in this workspace. Use New scene to create one.'}
            </p>
          {:else}
            <ul class="candidates">
              {#each attachCandidates as c (c.id)}
                <li>
                  <button class="candidate-btn" onclick={() => attachExisting(c.id)}>{label(c)}</button>
                </li>
              {/each}
            </ul>
          {/if}
        </div>
      {/if}
      <div class="cp-footer-actions">
        <button class="btn small" class:cp-attach-on={attachOpen} aria-expanded={attachOpen} onclick={toggleAttachPicker}>
          <Icon name="plug" size={12} /> Attach scene…
        </button>
        <button class="btn small" disabled={creating} onclick={createNewScene}>
          <Icon name="plus" size={12} /> New scene
        </button>
      </div>
    </div>
  </div>
{/if}

<style>
  .canvas-panel {
    display: flex;
    flex-direction: column;
    height: 100%;
    min-height: 0;
  }
  .cp-list {
    flex: 1;
    min-height: 0;
    overflow-y: auto;
    padding: 8px 10px;
  }
  .empty-line {
    font-size: var(--fs-xs);
    line-height: 1.4;
    margin: 2px 0;
  }

  .scenes {
    list-style: none;
    margin: 0;
    padding: 0;
    display: flex;
    flex-direction: column;
    gap: 2px;
  }
  .scene-row {
    border-radius: var(--radius-s);
  }
  .scene-main {
    display: flex;
    align-items: center;
    gap: 6px;
    padding: 6px 4px;
    border-radius: var(--radius-s);
    cursor: pointer;
  }
  .scene-main:hover {
    background: var(--hover);
  }
  .scene-chevron {
    flex-shrink: 0;
    width: 12px;
    display: inline-flex;
    color: var(--text-dim);
  }
  .scene-body {
    display: flex;
    align-items: center;
    gap: 6px;
    min-width: 0;
    flex: 1;
    padding: 0;
    border: none;
    border-radius: var(--radius-s);
    background: none;
    color: inherit;
    font: inherit;
    text-align: start;
    cursor: pointer;
  }
  .scene-text {
    display: flex;
    flex-direction: column;
    min-width: 0;
  }
  .scene-title {
    font-size: var(--fs-s);
    color: var(--text);
    word-break: break-word;
  }
  .scene-meta {
    display: flex;
    align-items: center;
    gap: 6px;
    margin-top: 2px;
  }
  .scene-time {
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .scene-actions {
    flex-shrink: 0;
    display: flex;
    align-items: center;
    gap: 2px;
  }

  .scene-preview {
    margin-block: 2px 6px; margin-inline: 18px 0;
    padding: 8px;
    background: var(--surface-2);
    border-radius: var(--radius-s);
    max-height: 260px;
    overflow: auto;
  }
  .svg-wrap :global(svg) {
    max-width: 100%;
    height: auto;
  }
  .board-card {
    display: flex;
    align-items: center;
    gap: 8px;
    padding: 10px;
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }

  .cp-footer {
    flex-shrink: 0;
    border-top: 1px solid var(--border);
    padding: 8px 10px;
  }
  .cp-footer-actions {
    display: flex;
    gap: 6px;
  }
  .cp-attach-on {
    color: var(--accent-text);
    border-color: var(--accent);
  }

  .attach-picker {
    margin-bottom: 8px;
    padding: 6px;
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    background: var(--surface-2);
  }
  .candidates {
    list-style: none;
    margin: 6px 0 0;
    padding: 0;
    max-height: 160px;
    overflow-y: auto;
    display: flex;
    flex-direction: column;
    gap: 1px;
  }
  .candidate-btn {
    width: 100%;
    text-align: start;
    padding: 4px 6px;
    border: none;
    border-radius: var(--radius-s);
    background: transparent;
    color: var(--text);
    font-size: var(--fs-xs);
    cursor: pointer;
  }
  .candidate-btn:hover {
    background: var(--surface);
  }
</style>
