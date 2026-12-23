<script lang="ts">
  import { getCollator } from '../../lib/intlCache';
  const HISTORY_COLLATOR = getCollator();
  import { plural } from '../../lib/plural';
  // History tab — sectioned event timeline with section filter for the selected story.
  import Icon, { type IconName } from '../../lib/components/Icon.svelte';
  import RelTime from '../../lib/components/RelTime.svelte';
  import { product } from '../../lib/stores/product.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import { loadErrorText } from '../../lib/loadError';
  import type { ProductEvent } from './types';

  type SectionFilter =
    | 'all'
    | 'source'
    | 'analysis'
    | 'questions'
    | 'notes'
    | 'rewrite'
    | 'tests'
    | 'publish'
    | 'inject'
    | 'watch';

  const SECTIONS: { id: SectionFilter; label: string }[] = [
    { id: 'all', label: 'All' },
    { id: 'source', label: 'Source' },
    { id: 'analysis', label: 'Analysis' },
    { id: 'questions', label: 'Questions' },
    { id: 'notes', label: 'Notes' },
    { id: 'rewrite', label: 'Rewrite' },
    { id: 'tests', label: 'Tests' },
    { id: 'publish', label: 'Publish' },
    { id: 'inject', label: 'Inject' },
    { id: 'watch', label: 'Watch' },
  ];

  const HISTORY_PAGE = 100;
  let selectedSection = $state<SectionFilter>('all');
  let loaded = $state(false);
  let visibleLimit = $state(HISTORY_PAGE);

  const story = $derived(product.detail?.story ?? null);

  // Reset and reload when story changes.
  $effect(() => {
    product.selectedId;
    loaded = false;
    loadError = null;
    visibleLimit = HISTORY_PAGE;
    void doLoad('all');
    selectedSection = 'all';
  });

  /** A failed load — inline with Retry, never as "No events yet". */
  let loadError = $state<string | null>(null);
  async function doLoad(section: SectionFilter): Promise<void> {
    const owns = product.captureSelection();
    try {
      await product.loadEvents(section === 'all' ? undefined : section);
      if (!owns()) return;
      loaded = true;
      loadError = null;
    } catch (e) {
      if (owns()) loadError = loadErrorText(e);
    }
  }

  $effect(() => product.onSync(() => (loaded ? product.loadEvents(selectedSection === 'all' ? undefined : selectedSection, true) : undefined)));

  /** Section id → its label ("tests" → "Tests"). */
  function sectionLabel(id: string): string {
    return SECTIONS.find((x) => x.id === id)?.label ?? id;
  }
  /** Event kind enum → words ("question_posted" → "Question posted"). */
  function kindLabel(kind: string): string {
    const w = kind.replace(/[_-]+/g, ' ').trim();
    return w ? w[0].toUpperCase() + w.slice(1) : kind;
  }

  async function onSectionChange(e: Event): Promise<void> {
    const val = (e.target as HTMLSelectElement).value as SectionFilter;
    selectedSection = val;
    visibleLimit = HISTORY_PAGE;
    await doLoad(val);
  }

  // Newest first: parse timestamps once per event instead of inside the comparator,
  // and render a bounded slice so long stories stay responsive.
  const events = $derived.by(() => {
    const keyed = product.events.map((ev) => ({ ev, ts: Date.parse(ev.created_at) || 0 }));
    keyed.sort((a, b) => (b.ts !== a.ts ? b.ts - a.ts : HISTORY_COLLATOR.compare(b.ev.id, a.ev.id)));
    return keyed.map((k) => k.ev);
  });
  const shownEvents = $derived(events.slice(0, visibleLimit));

  // Sections are kinds, not states: every section reads as a neutral chip with
  // its kind icon (components.md §4 — no per-source hues).
  function sectionIcon(section: string): IconName {
    switch (section) {
      case 'source': return 'file';
      case 'analysis': return 'gauge';
      case 'questions': return 'comment';
      case 'notes': return 'note';
      case 'rewrite': return 'edit';
      case 'tests': return 'check';
      case 'publish': return 'send';
      case 'inject': return 'zap';
      case 'watch': return 'eye';
      default: return 'dot';
    }
  }

</script>

{#if !story}
  <div class="muted">No story selected.</div>
{:else}
  <div class="history-tab">
    <!-- Toolbar -->
    <div class="toolbar">
      <Icon name="clock" size={13} />
      <span class="label">Section</span>
      <select class="input htab-select" aria-label="Section" value={selectedSection} onchange={onSectionChange} disabled={product.loadingEvents}>
        {#each SECTIONS as s (s.id)}
          <option value={s.id}>{s.label}</option>
        {/each}
      </select>
      {#if product.loadingEvents}
        <span class="spinner" role="img" aria-label="Loading events" title="Loading events"></span>
      {:else}
        <span class="dim">{plural(events.length, 'event')}</span>
      {/if}
    </div>

    <!-- Timeline -->
    <!-- Section/refresh failures keep the last events + a stale bar (LoadState). -->
    <LoadState
      what="history"
      loading={product.loadingEvents && !loaded}
      error={loadError}
      empty={!loaded || events.length === 0}
      onretry={() => void doLoad(selectedSection)}
    >
      {#snippet emptyView()}
        <div class="muted">No events yet{selectedSection !== 'all' ? ` in ${sectionLabel(selectedSection)}` : ''}.</div>
      {/snippet}
        <div class="timeline">
          {#each shownEvents as ev (ev.id)}
            <div class="event-row">
              <!-- Connector line -->
              <div class="ev-line-col">
                <div class="ev-dot"></div>
                <div class="ev-connector"></div>
              </div>

              <!-- Content -->
              <div class="ev-content">
                <div class="ev-header">
                  <span class="chip hist-sec-chip">
                    <Icon name={sectionIcon(ev.section)} size={12} />
                    {sectionLabel(ev.section)}
                  </span>
                  <span class="ev-kind" title={ev.actor_id ? `${ev.kind} · by ${ev.actor_id}` : ev.kind}>{kindLabel(ev.kind)}</span>
                  <span class="spacer"></span>
                  <RelTime iso={ev.created_at} class="ev-time" />
                </div>
                <p class="ev-summary">{ev.summary}</p>
              </div>
            </div>
          {/each}
          {#if events.length > visibleLimit}
            <div class="hist-more">
              <button type="button" class="btn small ghost" onclick={() => (visibleLimit += HISTORY_PAGE)}>
                Show older events ({events.length - visibleLimit} remaining)
              </button>
            </div>
          {/if}
        </div>
    
    </LoadState>
  </div>
{/if}

<style>
  .muted {
    padding: 24px 0;
    font-size: var(--fs-m);
    color: var(--text-dim);
    font-style: italic;
  }
  .history-tab {
    display: flex;
    flex-direction: column;
    gap: 14px;
    max-width: 780px;
    width: 100%;
  }

  /* Toolbar */
  .toolbar {
    display: flex;
    align-items: center;
    gap: 8px;
    padding: 8px 12px;
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    background: var(--surface);
  }
  .label {
    font-size: var(--fs-xs);
    font-weight: 600;
    text-transform: uppercase;
    letter-spacing: .06em;
    color: var(--text-dim);
  }
  .htab-select {
    width: auto;
    font-size: var(--fs-s);
  }
  .dim {
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .spacer {
    flex: 1;
  }

  /* Timeline */
  .timeline {
    display: flex;
    flex-direction: column;
    gap: 0;
  }
  .event-row {
    display: flex;
    gap: 12px;
    min-width: 0;
  }
  .ev-line-col {
    display: flex;
    flex-direction: column;
    align-items: center;
    flex-shrink: 0;
    padding-top: 4px;
    width: 16px;
  }
  .ev-dot {
    width: 10px;
    height: 10px;
    border-radius: 50%;
    flex-shrink: 0;
    border: 2px solid var(--surface);
    background: var(--border-strong);
  }
  .ev-connector {
    flex: 1;
    width: 1px;
    background: var(--border);
    margin: 2px 0;
    min-height: 18px;
  }
  .event-row:last-child .ev-connector {
    display: none;
  }
  .ev-content {
    flex: 1;
    min-width: 0;
    padding-bottom: 14px;
  }
  .ev-header {
    display: flex;
    align-items: center;
    gap: 6px;
    flex-wrap: wrap;
    margin-bottom: 2px;
  }
  .hist-sec-chip {
    text-transform: capitalize;
  }
  .ev-kind {
    font-size: var(--fs-s);
    font-weight: 500;
    color: var(--text);
  }
  .ev-header :global(.ev-time) {
    font-size: var(--fs-xs);
    color: var(--text-dim);
    white-space: nowrap;
    cursor: default;
  }
  .ev-summary {
    font-size: var(--fs-s);
    line-height: 1.5;
    color: var(--text-dim);
    margin: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

</style>
