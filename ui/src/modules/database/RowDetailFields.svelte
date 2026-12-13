<script lang="ts">
  import Icon from '../../lib/components/Icon.svelte';
  import type { QueryResult } from '../../lib/api/types';
  import { cellStr, copyWithToast, isComplex, prettyJson } from './results-format';
  import { columnKind } from './grid-format';
  import { loadErrorText } from '../../lib/loadError';
  import LoadState from '../../lib/components/LoadState.svelte';

  interface Props {
    result: QueryResult;
    row: unknown[] | null;
    peek: { ci: number; res?: QueryResult; err?: string } | null;
    /** Open a field in the full cell viewer. */
    onopen: (ci: number) => void;
    /** Filter the grid by a field value from the detail pane. */
    onfilter?: (col: string, value: unknown) => void;
    /** C-213: the row a foreign-key field references (null = not navigable), peeked inline. */
    onpeek?: (ci: number) => Promise<QueryResult> | null;
    /** Columns that are a foreign key of the shown table. */
    fkCols?: ReadonlySet<string>;
    fieldFilter: string;
    hideNulls: boolean;
  }
  let { result, row, onopen, onfilter, onpeek, fkCols, fieldFilter = $bindable(), hideNulls = $bindable(), peek = $bindable() }: Props = $props();

  async function togglePeek(ci: number, again = false): Promise<void> {
    const p = peek?.ci === ci && !again ? null : onpeek?.(ci);
    peek = p ? { ci } : null;
    const request = peek;
    try {
      const res = p && (await p);
      if (res && peek === request) peek = { ci, res };
    } catch (e) {
      if (peek === request) peek = { ci, err: loadErrorText(e) };
    }
  }

  function formatVal(v: unknown): string {
    if (v === null || v === undefined) return '';
    return isComplex(v) ? prettyJson(v) : cellStr(v);
  }
  const fields = $derived.by(() => {
    const q = fieldFilter.trim().toLowerCase();
    const out: { c: QueryResult['columns'][number]; ci: number; v: unknown; kind: ReturnType<typeof columnKind>; complex: boolean; formatted: string }[] = [];
    for (let ci = 0; ci < result.columns.length; ci++) {
      const c = result.columns[ci];
      const v = row ? row[ci] : undefined;
      if (hideNulls && row && (v === null || v === undefined)) continue;
      if (q && !c.name.toLowerCase().includes(q)) continue;
      const complex = v !== null && v !== undefined && isComplex(v);
      out.push({
        c,
        ci,
        v,
        kind: columnKind(c.type_hint, [v]),
        complex,
        formatted: formatVal(v),
      });
    }
    return out;
  });
</script>

<div class="row-detail">
  <div class="rd-controls">
    <div class="rd-search side-search">
      <Icon name="search" size={14} />
      <input dir="ltr"
        class="rd-search-input"
        type="text"
        placeholder="Find a field…"
        aria-label="Find a field"
        spellcheck="false"
        bind:value={fieldFilter}
      />
    </div>
    <button
      type="button"
      class="btn small ghost rd-null-toggle"
      class:active={hideNulls}
      aria-pressed={hideNulls}
      onclick={() => (hideNulls = !hideNulls)}
      title={hideNulls ? 'Show NULL fields' : 'Hide NULL fields'}
    >
      Hide NULLs
    </button>
  </div>
  {#if !row}
    <p class="rd-empty">Click a row in the grid to see all of its fields here.</p>
  {:else}
    <dl class="rd-fields">
      {#each fields as { c, ci, v, kind, complex, formatted } (ci)}
        <div class="rd-field">
          <dt>
            <span class="rd-name mono" title={c.name}>{c.name}</span>
            {#if c.type_hint}<span class="rd-type mono">{c.type_hint}</span>{/if}
            <span class="grow"></span>
            {#if onfilter}
              <button
                type="button"
                class="icon-btn rd-act"
                onclick={() => onfilter?.(c.name, v)}
                aria-label="Filter grid by {c.name}"
                title="Filter grid by this value"
              ><Icon name="filter" size={12} /></button>
            {/if}
            <button
              class="icon-btn rd-act"
              onclick={() => copyWithToast(v === null || v === undefined ? '' : cellStr(v))}
              aria-label="Copy {c.name}"
              title="Copy value"
            ><Icon name="copy" size={12} /></button>
            {#if onpeek && fkCols?.has(c.name) && v !== null && v !== undefined}
              <button type="button" class="icon-btn rd-act" class:active={peek?.ci === ci} aria-expanded={peek?.ci === ci} onclick={() => void togglePeek(ci)} aria-label="Show the row {c.name} references" title="Show the referenced row here">
                <Icon name="link" size={12} />
              </button>
            {/if}
            <button class="icon-btn rd-act" onclick={() => onopen(ci)} aria-label="Open {c.name} in the viewer" title="Open in the viewer">
              <Icon name="maximize" size={12} />
            </button>
          </dt>
          <dd class="mono" class:num={kind === 'num'}>
            {#if v === null || v === undefined}
              <span class="rd-null">NULL</span>
            {:else if complex}
              <pre class="rd-json">{formatted}</pre>
            {:else}
              {formatted}
            {/if}
          </dd>
          {#if peek?.ci === ci}
            <div class="rd-peek" role="region" aria-label="Row referenced by {c.name}">
              <LoadState what="the referenced row" loading={!peek.res && !peek.err} error={peek.err ?? null} empty={!peek.res?.rows[0]} onretry={() => void togglePeek(ci, true)} variant="compact">
                {#snippet emptyView()}<p class="rd-peek-msg">No row matches — it may have been deleted.</p>{/snippet}
                {@const ref = peek.res?.rows[0] ?? []}
                <dl>
                  {#each peek.res?.columns ?? [] as pc, i (i)}
                    <div class="rd-peek-f"><dt class="mono">{pc.name}</dt><dd class="mono" class:rd-null={ref[i] === null || ref[i] === undefined}>{ref[i] === null || ref[i] === undefined ? 'NULL' : formatVal(ref[i])}</dd></div>
                  {/each}
                </dl>
              </LoadState>
            </div>
          {/if}
        </div>
      {/each}
      {#if fields.length === 0}
        <p class="rd-empty">No field matches “{fieldFilter}”.</p>
      {/if}
    </dl>
  {/if}
</div>

<style>
  .row-detail {
    flex: 1;
    min-height: 0;
    display: flex;
    flex-direction: column;
  }
  .rd-controls {
    display: flex;
    align-items: center;
    gap: var(--sp-2);
    margin: 8px;
  }
  /* The shared quiet field (app.css .side-search), inset like the rows. */
  .rd-search {
    flex: 1;
    min-width: 0;
    inline-size: auto;
  }
  .rd-null-toggle {
    flex-shrink: 0;
  }
  .rd-peek {
    margin-block: var(--sp-1) var(--sp-2);
    padding: var(--sp-1) var(--sp-2);
    border-inline-start: 2px solid var(--accent-line);
    background: var(--accent-soft);
    font-size: var(--fs-xs);
  }
  .rd-peek dl {
    margin: 0;
  }
  .rd-peek-f {
    display: flex;
    gap: var(--sp-2);
    min-width: 0;
  }
  .rd-peek-f dt {
    flex: 0 0 auto;
    max-inline-size: 40%;
    overflow: hidden;
    text-overflow: ellipsis;
    color: var(--text-dim);
  }
  .rd-peek-f dd {
    margin: 0;
    min-width: 0;
    overflow-wrap: anywhere;
  }
  .rd-peek-msg {
    margin: 0;
    color: var(--text-dim);
  }
  .rd-null-toggle.active {
    background: var(--accent-soft);
    color: var(--accent-text);
  }
  .rd-fields {
    flex: 1;
    min-height: 0;
    overflow-y: auto;
    margin: 0;
    padding: 4px 0;
  }
  .rd-field {
    padding: 6px 12px;
    border-bottom: 1px solid color-mix(in srgb, var(--border) 60%, transparent);
  }
  .rd-field dt {
    display: flex;
    align-items: center;
    gap: 6px;
    min-width: 0;
  }
  .rd-name {
    font-size: var(--fs-xs);
    font-weight: 600;
    color: var(--text-dim);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .rd-type {
    font-size: var(--fs-xs);
    color: var(--text-dim);
    white-space: nowrap;
  }
  .rd-act {
    width: 20px;
    height: 20px;
    opacity: 0;
  }
  .rd-act.active {
    opacity: 1;
    color: var(--accent-text);
  }
  .rd-field:hover .rd-act,
  .rd-field:focus-within .rd-act,
  .rd-act:focus-visible {
    opacity: 1;
  }
  @media (hover: none) {
    .rd-act {
      opacity: 1;
    }
  }
  .rd-field dd {
    margin: 2px 0 0;
    font-size: var(--fs-s);
    color: var(--text);
    white-space: pre-wrap;
    word-break: break-word;
    user-select: text;
  }
  .rd-field dd.num {
    font-variant-numeric: tabular-nums;
  }
  .rd-null {
    color: var(--text-dim);
    font-style: italic;
    font-size: var(--fs-xs);
  }
  .rd-json {
    margin: 0;
    padding: 6px 8px;
    border-radius: var(--radius-s);
    background: var(--surface-2);
    font-size: var(--fs-xs);
    max-height: 220px;
    overflow: auto;
  }
  .grow {
    flex: 1;
  }
  .rd-empty {
    margin: 0;
    padding: 16px 12px;
    color: var(--text-dim);
    font-size: var(--fs-s);
  }
</style>
