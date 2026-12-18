<script lang="ts">
  import { isImeComposing } from '../../lib/safeNum';
  // Quick Mongo filter bar: type a `{ field: value }` object, press Enter, and
  // the active `db.<coll>.find(...)` is rewritten with it (Replace = new
  // filter, AND = merged into the existing one) and run — the one-line answer
  // to "show me the docs where …" without editing the query text by hand.
  // Column chips insert `"col": ` at the caret. Renders nothing unless the
  // statement is a single `find` the splicer can rewrite (`applyMongoFilterObject`).
  import Icon from '../../lib/components/Icon.svelte';
  import { toasts } from '../../lib/toast.svelte';
  import { radioKey } from '../../lib/radioKey';
  import { applyMongoFilterObject, extractMongoFilterObject, isBalancedObject, type FilterMode } from './query-filter';

  interface Props {
    /** The statement that PRODUCED the rows on screen (`ran_statement`). */
    statement: string;
    /** Result column names — one chip each. */
    columns: string[];
    onrun: (q: string) => void;
  }
  let { statement, columns, onrun }: Props = $props();

  let text = $state('');
  let mode = $state<FilterMode>('set');
  let inputEl = $state<HTMLInputElement | null>(null);

  // Hidden for aggregates, batches, scripts and SELECT-translated finds — the
  // same gate the rewrite itself applies, probed with an empty filter.
  const queryFilter = $derived(extractMongoFilterObject(statement));
  const visible = $derived(queryFilter !== null);

  // Live validity dot: empty = neutral, strict JSON object = valid, balanced JS object = valid (relaxed), unbalanced = invalid.
  const validity = $derived.by<'empty' | 'valid' | 'invalid'>(() => {
    const t = text.trim();
    if (!t) return 'empty';
    try {
      const parsed = JSON.parse(t);
      if (parsed && typeof parsed === 'object' && !Array.isArray(parsed)) return 'valid';
    } catch {
      /* relaxed Mongo/JS object literals like { status: "open" } are checked below */
    }
    return isBalancedObject(t) ? 'valid' : 'invalid';
  });
  // Keep unrun draft intact when `statement` changes; offer "Adopt query" when query has a different filter.
  const canAdoptQuery = $derived(
    queryFilter !== null && queryFilter !== '{}' && queryFilter !== text.trim(),
  );
  function adoptQuery(): void {
    if (queryFilter) {
      text = queryFilter;
      inputEl?.focus();
    }
  }
  function resetFilter(): void {
    text = '{}';
    const q = applyMongoFilterObject(statement, '{}', 'set');
    if (q) onrun(q);
  }

  /** Chips are capped so a 200-field projection doesn't bury the input. */
  const CHIP_MAX = 24;
  const chips = $derived(columns.slice(0, CHIP_MAX));

  function submit(): void {
    const src = text.trim() || '{}';
    const q = applyMongoFilterObject(statement, src, mode);
    if (q === null) {
      toasts.error('Filter must be a { … } object');
      inputEl?.focus();
      return;
    }
    onrun(q);
  }

  /** Insert `"col": ` at the caret (wrapping an empty box in `{ … }` and
   *  separating from a preceding entry with a comma) and refocus. */
  function insertChip(col: string): void {
    const el = inputEl;
    const token = `${JSON.stringify(col)}: `;
    if (!el || text.trim() === '') {
      text = `{ ${token} }`;
      queueMicrotask(() => {
        el?.focus();
        el?.setSelectionRange(text.length - 2, text.length - 2);
      });
      return;
    }
    const start = el.selectionStart ?? text.length;
    const end = el.selectionEnd ?? start;
    const before = text.slice(0, start);
    const sep = /[^\s{,]\s*$/.test(before) ? ', ' : '';
    text = before + sep + token + text.slice(end);
    const caret = before.length + sep.length + token.length;
    queueMicrotask(() => {
      el.focus();
      el.setSelectionRange(caret, caret);
    });
  }

  function onKeydown(e: KeyboardEvent): void {
    if (e.key === 'Enter' && !isImeComposing(e)) {
      e.preventDefault();
      submit();
    } else if (e.key === 'Escape' && text) {
      e.preventDefault();
      text = '';
    }
  }
</script>

{#if visible}
  <div class="mfb" data-testid="mongo-filter-bar">
    <span class="mfb-label" title="Rewrite the active find() filter and run"><Icon name="search" size={12} />Filter</span>
    <span
      class="mfb-dot"
      class:is-ok={validity === 'valid'}
      class:is-err={validity === 'invalid'}
      title={validity === 'invalid' ? 'Unbalanced or invalid filter object' : validity === 'valid' ? 'Valid filter object' : 'Empty filter ({})'}
      aria-label={validity === 'invalid' ? 'Invalid filter' : validity === 'valid' ? 'Valid filter' : 'Empty filter'}
    ></span>
    <input dir="ltr"
      bind:this={inputEl}
      class="mfb-input mono"
      class:invalid={validity === 'invalid'}
      type="text"
      placeholder={'{ field: value }'}
      bind:value={text}
      onkeydown={onKeydown}
      spellcheck="false"
      autocomplete="off"
      aria-label="Mongo filter object"
      aria-invalid={validity === 'invalid' ? 'true' : undefined}
    />
    <div class="mfb-mode" role="radiogroup" aria-label="Filter mode">
      <button class="mfb-seg" class:on={mode === 'set'} role="radio" aria-checked={mode === 'set'} tabindex={mode === 'set' ? 0 : -1} onkeydown={radioKey} onclick={() => (mode = 'set')} title="Replace the current filter">Replace</button>
      <button class="mfb-seg" class:on={mode === 'and'} role="radio" aria-checked={mode === 'and'} tabindex={mode === 'and' ? 0 : -1} onkeydown={radioKey} onclick={() => (mode = 'and')} title="Combine with existing filter using $and">$and</button>
    </div>
    <button class="mfb-run" onclick={submit} disabled={validity === 'invalid'} title="Rewrite the find() filter and run (Enter)"><Icon name="play" size={12} />Run</button>
    <button class="mfb-run" onclick={resetFilter} title={'Reset filter to {} and run'}>Reset &#123;&#125;</button>
    {#if canAdoptQuery}
      <button class="mfb-run" onclick={adoptQuery} title="Load the active query’s filter into this input">Adopt query</button>
    {/if}
    {#if chips.length > 0}
      <div class="mfb-chips" aria-label="Insert a field">
        {#each chips as col (col)}
          <button class="mfb-chip mono" onclick={() => insertChip(col)} title={`Insert "${col}": at the caret`}>{col}</button>
        {/each}
        {#if columns.length > chips.length}<span class="mfb-more">+{columns.length - chips.length}</span>{/if}
      </div>
    {/if}
  </div>
{/if}

<style>
  .mfb {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: 6px;
    padding: 4px 8px;
    border-bottom: 1px solid var(--border);
    background: color-mix(in srgb, var(--surface-2) 60%, transparent);
    font-size: var(--fs-s);
  }
  .mfb-label {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    color: var(--text-dim);
    font-weight: 600;
  }
  .mfb-input {
    flex: 1 1 220px;
    min-width: 0;
    height: 22px;
    padding: 0 8px;
    font-size: var(--fs-s);
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    background: var(--surface);
    color: var(--text);
  }
  .mfb-input:focus {
    outline: none;
    border-color: var(--accent-text); box-shadow: 0 0 0 3px var(--accent-soft-strong)
  }
  /* Two-way segmented toggle (mirrors the results view switcher). */
  .mfb-mode {
    display: inline-flex;
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    overflow: hidden;
  }
  .mfb-seg {
    height: 20px;
    padding: 0 8px;
    border: none;
    background: transparent;
    color: var(--text-dim);
    font-size: var(--fs-xs);
    cursor: pointer;
  }
  .mfb-seg + .mfb-seg {
    border-inline-start: 1px solid var(--border);
  }
  .mfb-seg.on {
    background: var(--surface);
    color: var(--accent-text);
    font-weight: 600;
  }
  .mfb-dot {
    inline-size: 7px;
    block-size: 7px;
    border-radius: 50%;
    flex-shrink: 0;
    background: var(--status-idle);
  }
  .mfb-dot.is-ok {
    background: var(--status-working);
  }
  .mfb-dot.is-err {
    background: var(--status-exited);
  }
  .mfb-input.invalid {
    border-color: var(--danger);
  }
  .mfb-run:disabled {
    opacity: var(--disabled-opacity);
    cursor: default;
  }
  .mfb-run {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    height: 22px;
    padding: 0 8px;
    border-radius: var(--radius-s);
    border: 1px solid var(--border);
    background: var(--surface-2);
    color: var(--text);
    font-size: var(--fs-s);
    cursor: pointer;
  }
  .mfb-run:hover {
    border-color: var(--accent-line);
    color: var(--accent-text);
  }
  .mfb-chips {
    flex: 1 0 100%;
    display: flex;
    flex-wrap: wrap;
    gap: 4px;
    align-items: center;
  }
  .mfb-chip {
    height: 18px;
    padding: 0 6px;
    border-radius: 999px;
    border: 1px solid var(--border);
    background: transparent;
    color: var(--text-dim);
    font-size: var(--fs-xs);
    cursor: pointer;
  }
  .mfb-chip:hover {
    color: var(--accent-text);
    border-color: var(--accent-line);
  }
  .mfb-more {
    color: var(--text-dim);
    font-size: var(--fs-xs);
  }
</style>
