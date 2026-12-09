<script lang="ts">
  // The clause panel under the canvas (visual-builder.md 2.2): one tab row —
  // Columns · Filters · Group · Sort · SQL — with Distinct and Limit at its
  // end. HAVING lives in Group; the SQL tab is the live, read-only preview.
  import Icon from '../../../lib/components/Icon.svelte';
  import Tabs from '../../../lib/components/Tabs.svelte';
  import CondGroupEditor from './CondGroupEditor.svelte';
  import { addCond, addGroup, addRaw, colMenu, countConds, removeRow, STAR, type ColOpt, type ColOption } from './clause-ui';
  import { highlightSql } from './sql-highlight';
  import { parseKey, toQuery, type CanvasEdge, type CardTable, type Clauses } from './canvas-model';
  import { defaultAggAlias, mergeGroupBy, nid, suggestGroupBy, valueKind, type AggFn, type Dialect, type GroupItem, type OrderItem, type SelectItem, type validate } from './sql-builder';

  let { tables, edges, clauses = $bindable(), cols, aggs, dialect, sql, issues, oncopy }: {
    tables: CardTable[];
    edges: CanvasEdge[];
    clauses: Clauses;
    cols: ColOption[];
    aggs: { fn: AggFn; label: string }[];
    dialect: Dialect;
    sql: string;
    issues: ReturnType<typeof validate>;
    oncopy: () => void;
  } = $props();

  type ClauseTab = 'columns' | 'filters' | 'group' | 'sort' | 'sql';
  /** The SQL preview first; a clause tab once the person picks one. */
  let clauseTab = $state<ClauseTab>('sql');
  const tabs = $derived([
    { id: 'columns' as const, label: 'Columns', count: clauses.select.length || undefined },
    { id: 'filters' as const, label: 'Filters', count: countConds(clauses.where) || undefined },
    { id: 'group' as const, label: 'Group', count: clauses.groupBy.length + countConds(clauses.having) || undefined },
    { id: 'sort' as const, label: 'Sort', count: clauses.orderBy.length || undefined },
    { id: 'sql' as const, label: 'SQL', count: issues.length ? `⚠ ${issues.length}` : undefined, title: issues.length ? 'Issues in the SQL' : undefined },
  ]);
  const sqlTokens = $derived(highlightSql(sql));

  const refKey = (r: GroupItem): string => ('kind' in r ? String(r.n) : `${r.alias}.${r.column}`);
  const colOpts = $derived<ColOpt[]>(cols.map((o) => ({ key: o.key, label: o.key })));

  // ── SELECT list ─────────────────────────────────────────────────────────
  function addColumnItem(): void {
    const c = cols[0];
    if (c) clauses.select = [...clauses.select, { kind: 'column', id: nid('s'), ref: { alias: c.alias, column: c.column } }];
  }
  function addAggregate(): void {
    clauses.select = [...clauses.select, { kind: 'aggregate', id: nid('s'), fn: 'COUNT', ref: null, as: 'count' }];
    // First aggregate on plain columns with no GROUP BY yet: group by those
    // columns (the SQL would be rejected otherwise). Visible, editable.
    if (!clauses.groupBy.length) clauses.groupBy = suggestGroupBy(toQuery(dialect, tables, edges, clauses));
  }
  function addExpression(): void {
    clauses.select = [...clauses.select, { kind: 'expr', id: nid('s'), sql: '', as: '' }];
  }
  function move<T>(list: T[], i: number, d: number): T[] {
    const j = i + d;
    if (j < 0 || j >= list.length) return list;
    const next = list.slice();
    [next[i], next[j]] = [next[j], next[i]];
    return next;
  }
  const moveSelect = (i: number, d: number): void => void (clauses.select = move(clauses.select, i, d));
  const moveOrder = (i: number, d: number): void => void (clauses.orderBy = move(clauses.orderBy, i, d));
  function removeSelect(id: string): void {
    clauses.select = clauses.select.filter((s) => s.id !== id);
    clauses.orderBy = clauses.orderBy.filter((o) => !(o.target.kind === 'select' && o.target.id === id));
  }
  function setAggFn(it: Extract<SelectItem, { kind: 'aggregate' }>, fn: AggFn): void {
    const wasDefault = !it.as || it.as === defaultAggAlias(it.fn, it.ref);
    it.fn = fn;
    if (fn !== 'COUNT' && !it.ref) {
      const r = cols.find((o) => valueKind(o.type) === 'number') ?? cols[0];
      if (r) it.ref = { alias: r.alias, column: r.column };
    }
    if (wasDefault) it.as = defaultAggAlias(fn, it.ref);
  }
  function setAggArg(it: Extract<SelectItem, { kind: 'aggregate' }>, key: string): void {
    const wasDefault = !it.as || it.as === defaultAggAlias(it.fn, it.ref);
    it.ref = key === '*' ? null : parseKey(key);
    if (wasDefault) it.as = defaultAggAlias(it.fn, it.ref);
  }
  function selectLabel(s: SelectItem): string {
    if (s.as?.trim()) return s.as.trim();
    if (s.kind === 'column') return refKey(s.ref);
    if (s.kind === 'aggregate') return `${s.fn}(${s.ref ? refKey(s.ref) : '*'})`;
    return s.sql.trim() || 'expression';
  }

  // ── GROUP BY / ORDER BY ─────────────────────────────────────────────────
  function addGroupBy(key: string): void {
    if (!key || clauses.groupBy.some((r) => refKey(r) === key)) return;
    clauses.groupBy = [...clauses.groupBy, parseKey(key)];
  }
  function removeGroupBy(i: number): void {
    clauses.groupBy = clauses.groupBy.filter((_, j) => j !== i);
  }
  const orderKey = (o: OrderItem): string => (o.target.kind === 'select' ? `sel:${o.target.id}` : `col:${refKey(o.target.ref)}`);
  function setOrderTarget(o: OrderItem, key: string): void {
    o.target = key.startsWith('sel:') ? { kind: 'select', id: key.slice(4) } : { kind: 'column', ref: parseKey(key.slice(4)) };
  }
  function addOrder(): void {
    const agg = clauses.select.find((s) => s.kind === 'aggregate');
    const c = cols[0];
    const target: OrderItem['target'] | null = agg ? { kind: 'select', id: agg.id } : c ? { kind: 'column', ref: { alias: c.alias, column: c.column } } : null;
    if (target) clauses.orderBy = [...clauses.orderBy, { id: nid('o'), target, dir: agg ? 'DESC' : 'ASC', nulls: 'default' }];
  }
  const sortOpts = $derived<ColOpt[]>([
    ...clauses.select.map((s) => ({ key: `sel:${s.id}`, label: `${selectLabel(s)} (output)` })),
    ...cols.map((o) => ({ key: `col:${o.key}`, label: o.key })),
  ]);
  const sortLabel = (o: OrderItem): string => sortOpts.find((x) => x.key === orderKey(o))?.label ?? orderKey(o).slice(4);
</script>

<Tabs label="Query parts" idBase="qb" size="s" {tabs} value={clauseTab} onchange={(id) => (clauseTab = id)} testid="qb-clause-tabs">
  {#snippet trailing()}
    <label class="distinct"><input type="checkbox" bind:checked={clauses.distinct} disabled={!tables.length} /> Distinct</label>
    <label class="lim">Limit
      <input
        class="input mono"
        type="number"
        min="0"
        value={clauses.limit ?? ''}
        placeholder="none"
        disabled={!tables.length}
        oninput={(e) => (clauses.limit = e.currentTarget.value === '' ? null : Math.max(0, Number(e.currentTarget.value)))}
      />
    </label>
  {/snippet}
</Tabs>
  <div class="panel" class:disabled={!tables.length} role="tabpanel" id="qb-panel-columns" aria-labelledby="qb-tab-columns" hidden={clauseTab !== 'columns'}>
    <header class="sec-head">
      <span class="sec-count">{clauses.select.length ? `${clauses.select.length} output columns` : 'all (*)'}</span>
      <span class="grow"></span>
      <button class="btn small ghost" data-qb-add="select" onclick={addColumnItem} disabled={!cols.length}><Icon name="plus" size={12} />Column</button>
      <button class="btn small ghost" onclick={addAggregate} disabled={!cols.length}><Icon name="sigma" size={12} />Aggregate</button>
      <button class="btn small ghost" onclick={addExpression} disabled={!cols.length}><Icon name="function" size={12} />Expression</button>
    </header>
      {#if clauses.select.length === 0}
        <p class="sec-hint">Every column (<code>*</code>). Tick columns on the cards, or add columns and aggregates here.</p>
      {/if}
      {#each clauses.select as it, i (it.id)}
        <div class="qb-row sel-row">
          <span class="ord">{i + 1}</span>
          {#if it.kind === 'column'}
            <button class="input col-pick mono grow-2" aria-haspopup="menu" aria-label="Column {refKey(it.ref)}" onclick={(e) => colMenu(e, colOpts, refKey(it.ref), (k) => (it.ref = parseKey(k)))}>{refKey(it.ref)}</button>
          {:else if it.kind === 'aggregate'}
            <select class="input fn" value={it.fn} onchange={(e) => setAggFn(it, e.currentTarget.value as AggFn)} aria-label="Aggregate">
              {#each aggs as a (a.fn)}<option value={a.fn}>{a.label}</option>{/each}
            </select>
            <button class="input col-pick mono grow-2" aria-haspopup="menu" aria-label="Aggregate of {it.ref ? refKey(it.ref) : '* (rows)'}" onclick={(e) => colMenu(e, it.fn === 'COUNT' ? [STAR, ...colOpts] : colOpts, it.ref ? refKey(it.ref) : '*', (k) => setAggArg(it, k))}>{it.ref ? refKey(it.ref) : '* (rows)'}</button>
          {:else}
            <input dir="ltr" class="input mono grow-2" bind:value={it.sql} placeholder={dialect === 'postgres' ? "CASE WHEN total > 100 THEN 'big' END" : "IF(total > 100, 'big', 'small')"} aria-label="SQL expression" spellcheck="false" />
          {/if}
          <span class="as">AS</span>
          <input dir="ltr" class="input mono alias" bind:value={it.as} placeholder={it.kind === 'column' ? it.ref.column : 'alias'} aria-label="Output name" spellcheck="false" />
          <button class="icon-btn" onclick={() => moveSelect(i, -1)} disabled={i === 0} aria-label="Move up" title="Move up"><Icon name="chevronUp" size={12} /></button>
          <button class="icon-btn" onclick={() => moveSelect(i, 1)} disabled={i === clauses.select.length - 1} aria-label="Move down" title="Move down"><Icon name="chevronDown" size={12} /></button>
          <button class="icon-btn" data-qb-remove="select" onclick={(e) => void removeRow(e, () => removeSelect(it.id))} aria-label="Remove column {i + 1}: {selectLabel(it)}" title="Remove"><Icon name="x" size={12} /></button>
        </div>
      {/each}
  </div>

  <div class="panel" class:disabled={!tables.length} role="tabpanel" id="qb-panel-filters" aria-labelledby="qb-tab-filters" hidden={clauseTab !== 'filters'}>
    <section class="sec" aria-labelledby="qb-where">
      <header class="sec-head">
        <h3 id="qb-where" class="section-title">Where</h3>
        <span class="grow"></span>
        <button class="btn small ghost" data-qb-add="cond-{clauses.where.id}" onclick={() => addCond(clauses.where, cols, false)} disabled={!cols.length}><Icon name="plus" size={12} />Condition</button>
        <button class="btn small ghost" onclick={() => addGroup(clauses.where, cols, false)} disabled={!cols.length}><Icon name="plus" size={12} />Group</button>
        <button class="btn small ghost" onclick={() => addRaw(clauses.where)} disabled={!cols.length} title="A condition written in SQL, kept as typed"><Icon name="function" size={12} />Expression</button>
      </header>
      {#if clauses.where.items.length === 0}
        <p class="sec-hint">No filters — every row.</p>
      {:else}
        <CondGroupEditor g={clauses.where} {cols} {aggs} {dialect} />
      {/if}
    </section>
  </div>

  <div class="panel" class:disabled={!tables.length} role="tabpanel" id="qb-panel-group" aria-labelledby="qb-tab-group" hidden={clauseTab !== 'group'}>
    <section class="sec" aria-labelledby="qb-group">
      <header class="sec-head">
        <h3 id="qb-group" class="section-title">Group by</h3>
        <span class="grow"></span>
        <button class="btn small ghost" aria-haspopup="menu" aria-label="Add a GROUP BY column" onclick={(e) => colMenu(e, colOpts.filter((o) => !clauses.groupBy.some((r) => refKey(r) === o.key)), '', addGroupBy)} disabled={!cols.length}><Icon name="plus" size={12} />Column</button>
      </header>
      {#if clauses.groupBy.length === 0}
        <p class="sec-hint">No grouping. Adding an aggregate groups by the other selected columns.</p>
      {:else}
        <div class="chips">
          {#each clauses.groupBy as r, i (refKey(r))}
            <span class="chip mono">{refKey(r)}<button class="chip-x" onclick={() => removeGroupBy(i)} aria-label="Remove {refKey(r)} from GROUP BY" title="Remove"><Icon name="x" size={12} /></button></span>
          {/each}
        </div>
      {/if}
    </section>
    <section class="sec" aria-labelledby="qb-having">
      <header class="sec-head">
        <h3 id="qb-having" class="section-title">Having</h3>
        <span class="grow"></span>
        <button class="btn small ghost" data-qb-add="cond-{clauses.having.id}" onclick={() => addCond(clauses.having, cols, true)} disabled={!cols.length}><Icon name="plus" size={12} />Condition</button>
        <button class="btn small ghost" onclick={() => addRaw(clauses.having)} disabled={!cols.length} title="A condition written in SQL, kept as typed"><Icon name="function" size={12} />Expression</button>
      </header>
      {#if clauses.having.items.length === 0}
        <p class="sec-hint">Filter the groups, e.g. COUNT(*) &gt; 10.</p>
      {:else}
        <CondGroupEditor g={clauses.having} having {cols} {aggs} {dialect} />
      {/if}
    </section>
  </div>

  <div class="panel" class:disabled={!tables.length} role="tabpanel" id="qb-panel-sort" aria-labelledby="qb-tab-sort" hidden={clauseTab !== 'sort'}>
    <section class="sec" aria-labelledby="qb-order">
      <header class="sec-head">
        <h3 id="qb-order" class="section-title">Order by</h3>
        <span class="grow"></span>
        <button class="btn small ghost" data-qb-add="sort" onclick={addOrder} disabled={!cols.length}><Icon name="plus" size={12} />Sort</button>
      </header>
      {#if clauses.orderBy.length === 0}
        <p class="sec-hint">Unsorted — the engine picks the order.</p>
      {/if}
      {#each clauses.orderBy as o, i (o.id)}
        <div class="qb-row">
          <span class="ord">{i + 1}</span>
          <button class="input col-pick mono grow-2" aria-haspopup="menu" aria-label="Sort by {sortLabel(o)}" onclick={(e) => colMenu(e, sortOpts, orderKey(o), (k) => setOrderTarget(o, k))}>{sortLabel(o)}</button>
          <div class="segmented dir" role="group" aria-label="Direction">
            <button class:active={o.dir === 'ASC'} aria-pressed={o.dir === 'ASC'} onclick={() => (o.dir = 'ASC')}>Asc</button>
            <button class:active={o.dir === 'DESC'} aria-pressed={o.dir === 'DESC'} onclick={() => (o.dir = 'DESC')}>Desc</button>
          </div>
          <select class="input nulls" bind:value={o.nulls} aria-label="NULLs position" title={dialect === 'mysql' ? 'MySQL has no NULLS FIRST/LAST — emulated with an IS NULL sort key' : 'NULLS FIRST / LAST'}>
            <option value="default">NULLs: default</option>
            <option value="first">NULLs first</option>
            <option value="last">NULLs last</option>
          </select>
          <button class="icon-btn" onclick={() => moveOrder(i, -1)} disabled={i === 0} aria-label="Move up" title="Move up"><Icon name="chevronUp" size={12} /></button>
          <button class="icon-btn" onclick={() => moveOrder(i, 1)} disabled={i === clauses.orderBy.length - 1} aria-label="Move down" title="Move down"><Icon name="chevronDown" size={12} /></button>
          <button class="icon-btn" data-qb-remove="sort" onclick={(e) => void removeRow(e, () => (clauses.orderBy = clauses.orderBy.filter((x) => x.id !== o.id)))} aria-label="Remove sort {i + 1}" title="Remove"><Icon name="x" size={12} /></button>
        </div>
      {/each}
    </section>
    <label class="lim offset">Offset
      <input
        class="input mono"
        type="number"
        min="0"
        value={clauses.offset ?? ''}
        placeholder="0"
        oninput={(e) => (clauses.offset = e.currentTarget.value === '' ? null : Math.max(0, Number(e.currentTarget.value)))}
      />
    </label>
  </div>

  <div class="panel sql-pane" role="tabpanel" id="qb-panel-sql" aria-labelledby="qb-tab-sql" hidden={clauseTab !== 'sql'}>
    <button class="icon-btn sql-copy" onclick={oncopy} disabled={!sql} aria-label="Copy SQL" title="Copy SQL"><Icon name="copy" size={12} /></button>
    {#if issues.length}
      <ul class="issues">
        {#each issues as is}
          <li class:err={is.level === 'error'}>
            <Icon name="warning" size={12} />
            <span>{is.message}</span>
            {#if is.fix?.kind === 'group-by'}
              {@const refs = is.fix.refs}
              <button class="btn small ghost" onclick={() => (clauses.groupBy = mergeGroupBy(clauses.groupBy, refs))}>Group by {refs.length === 1 ? 'it' : 'them'}</button>
            {/if}
          </li>
        {/each}
      </ul>
    {/if}
    <pre class="sql mono" data-testid="qb-sql">{#if sql}{#each sqlTokens as tok}<span class={tok.c}>{tok.t}</span>{/each}{:else}<span class="sql-empty">Add a table to start.</span>{/if}</pre>
  </div>

<style>
  .panel {
    flex: 1;
    min-height: 0;
    overflow-y: auto;
    scrollbar-gutter: stable;
    padding: 6px 14px 12px;
  }
  .panel.disabled {
    opacity: var(--disabled-opacity);
    pointer-events: none;
  }
  .sec {
    padding: 6px 0 8px;
    border-bottom: 1px solid color-mix(in srgb, var(--border) 70%, transparent);
  }
  .sec:last-child {
    border-bottom: none;
  }
  .sec-head {
    display: flex;
    align-items: center;
    gap: 8px;
    min-height: 26px;
    margin-bottom: 4px;
    flex-wrap: wrap;
  }
  .sec-head h3 {
    margin: 0;
  }
  .sec-count {
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .sec-hint {
    margin: 2px 0 0;
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  .sec-hint code {
    font-family: var(--font-mono);
  }
  .distinct,
  .lim {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  .lim :global(.input) {
    width: 76px;
    height: 24px;
  }
  .lim.offset {
    margin-top: 8px;
  }
  .grow {
    flex: 1;
  }
  .qb-row {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 6px;
    margin-top: 4px;
    min-width: 0;
  }
  .qb-row :global(.input) {
    height: 26px;
    min-width: 0;
    font-size: var(--fs-s);
  }
  .col-pick {
    min-width: 120px;
    text-align: start;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    cursor: pointer;
  }
  .ord {
    width: 16px;
    flex-shrink: 0;
    text-align: end;
    font-size: var(--fs-xs);
    color: var(--text-dim);
    font-variant-numeric: tabular-nums;
  }
  .grow-2 {
    flex: 2 1 140px;
  }
  .fn {
    flex: 0 0 132px;
  }
  .alias {
    flex: 1 1 90px;
    max-width: 160px;
  }
  .as {
    font-size: var(--fs-xs);
    color: var(--text-dim);
    font-weight: 600;
    flex-shrink: 0;
  }
  .nulls {
    flex: 0 0 128px;
  }
  .dir {
    flex-shrink: 0;
  }
  .chips {
    display: flex;
    flex-wrap: wrap;
    gap: 6px;
    margin-top: 4px;
  }
  .chip-x {
    display: inline-grid;
    place-items: center;
    width: 16px;
    height: 16px;
    border: none;
    border-radius: 999px;
    background: transparent;
    color: var(--text-dim);
    cursor: pointer;
  }
  .chip-x:hover {
    background: var(--danger-soft);
    color: var(--danger);
  }
  /* ── SQL tab ── */
  .sql-pane {
    position: relative;
    display: flex;
    flex-direction: column;
    padding: 0;
  }
  .sql-pane[hidden] {
    display: none;
  }
  .sql-copy {
    position: absolute;
    inset-block-start: 6px;
    inset-inline-end: 10px;
    z-index: 1;
  }
  .issues {
    list-style: none;
    margin: 0;
    padding: 6px 12px;
    display: flex;
    flex-direction: column;
    gap: 4px;
    border-bottom: 1px solid var(--border);
    flex-shrink: 0;
  }
  .issues li {
    display: flex;
    align-items: center;
    gap: 6px;
    font-size: var(--fs-s);
    color: var(--text);
  }
  .issues li :global(svg) {
    color: var(--warning);
    flex-shrink: 0;
  }
  .issues li.err :global(svg) {
    color: var(--danger);
  }
  .issues li span {
    flex: 1;
  }
  .sql {
    flex: 1;
    min-height: 0;
    margin: 0;
    padding-block: 10px;
    padding-inline: 14px 44px;
    overflow: auto;
    font-size: var(--fs-s);
    line-height: 1.6;
    white-space: pre-wrap;
    word-break: break-word;
    user-select: text;
    color: var(--text);
    background: var(--surface-2);
  }
  .sql :global(.kw) {
    color: var(--accent-text);
    font-weight: 600;
  }
  .sql :global(.str) {
    color: var(--success);
  }
  .sql :global(.num) {
    color: var(--info);
  }
  .sql :global(.id) {
    color: var(--text);
  }
  .sql-empty {
    color: var(--text-dim);
    font-family: var(--font-ui);
  }
</style>
