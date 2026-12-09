<script lang="ts">
  // One WHERE / HAVING / ON condition tree, recursive: groups with AND/OR and
  // NOT (#317), typed conditions, verbatim expressions (#157). Used by the
  // clause panel and the join-condition dialog.
  import Icon from '../../../lib/components/Icon.svelte';
  import Self from './CondGroupEditor.svelte';
  import { addCond, colMenu, removeRow, STAR, type ColOption } from './clause-ui';
  import { parseKey } from './canvas-model';
  import { CMP, OPS, opsFor, splitList, valueKind, type AggFn, type CondGroup, type Condition, type Dialect, type GroupItem, type Op } from './sql-builder';

  let { g, depth = 0, having = false, cols, aggs, dialect }: {
    g: CondGroup;
    depth?: number;
    having?: boolean;
    cols: ColOption[];
    aggs: { fn: AggFn; label: string }[];
    dialect: Dialect;
  } = $props();

  const colOpts = $derived(cols.map((o) => ({ key: o.key, label: o.key })));
  const typeByKey = $derived(new Map(cols.map((o) => [o.key, o.type])));
  const refKey = (r: GroupItem): string => ('kind' in r ? String(r.n) : `${r.alias}.${r.column}`);

  function removeAt(i: number): void {
    g.items.splice(i, 1);
  }
  /** Compare with another column instead of a value (and back). */
  function toggleRight(c: Condition): void {
    if (c.right) delete c.right;
    else if (cols[0]) c.right = { alias: cols[0].alias, column: cols[0].column };
  }
  function setOp(c: Condition, op: Op): void {
    c.op = op;
    if (!CMP.has(op)) delete c.right;
  }
  /** Row name for a condition's Remove button ("Remove condition on users.id"). */
  function condName(c: Condition): string {
    const col = c.target.ref.column === '*' ? 'rows' : refKey(c.target.ref);
    return c.target.fn ? `${c.target.fn}(${col})` : col;
  }
  function condKind(c: Condition): ReturnType<typeof valueKind> {
    if (c.target.fn && c.target.fn !== 'MIN' && c.target.fn !== 'MAX') return 'number';
    return valueKind(typeByKey.get(refKey(c.target.ref)));
  }
  function setCondCol(c: Condition, key: string): void {
    c.target = { ...c.target, ref: key === '*' ? { alias: c.target.ref.alias, column: '*' } : parseKey(key) };
    const allowed = opsFor(condKind(c));
    if (!allowed.includes(c.op)) c.op = allowed[0];
  }
  /** HAVING aggregate change: only COUNT takes `*`; others need a column. */
  function setHavingFn(c: Condition, fn: AggFn): void {
    let ref = c.target.ref;
    if (fn !== 'COUNT' && ref.column === '*') {
      const r = cols.find((o) => valueKind(o.type) === 'number') ?? cols[0];
      if (r) ref = { alias: r.alias, column: r.column };
    }
    c.target = { ref, fn };
  }
  function setListText(c: Condition, text: string): void {
    c.value = text;
    c.values = splitList(text);
  }
  const placeholderFor = (k: ReturnType<typeof valueKind>): string =>
    k === 'number' ? '0' : k === 'time' ? '2026-01-01' : k === 'bool' ? 'true' : 'value';
</script>

<div class="cgroup" class:nested={depth > 0}>
  {#if g.items.length > 0 || depth > 0}
    <div class="cg-head">
      <button class="btn small ghost not" class:active={g.not} aria-pressed={!!g.not} onclick={() => (g.not = !g.not)} title="NOT: match rows where this is false">NOT</button>
      {#if g.items.length > 1 || depth > 0}
        <div class="segmented conj" role="group" aria-label="Combine conditions with">
          <button class:active={g.conj === 'AND'} aria-pressed={g.conj === 'AND'} onclick={() => (g.conj = 'AND')} title="All must match">AND</button>
          <button class:active={g.conj === 'OR'} aria-pressed={g.conj === 'OR'} onclick={() => (g.conj = 'OR')} title="Any may match">OR</button>
        </div>
        <span class="cg-hint">{g.conj === 'AND' ? 'all of' : 'any of'}</span>
      {/if}
      {#if depth > 0}
        <span class="grow"></span>
        <button class="btn small ghost" data-qb-add="cond-{g.id}" onclick={() => addCond(g, cols, having)}><Icon name="plus" size={12} />Condition</button>
      {/if}
    </div>
  {/if}
  {#each g.items as it, i (it.id)}
    {#if it.kind === 'group'}
      <div class="cg-item">
        <Self g={it} depth={depth + 1} {having} {cols} {aggs} {dialect} />
        <button class="icon-btn cg-x" data-qb-remove="cond-{g.id}" onclick={(e) => void removeRow(e, () => removeAt(i))} aria-label="Remove condition group {i + 1}" title="Remove group"><Icon name="x" size={12} /></button>
      </div>
    {:else if it.kind === 'raw'}
      <div class="qb-row cond">
        <input dir="ltr" class="input mono val" bind:value={it.sql} placeholder={dialect === 'postgres' ? "created_at > now() - interval '7 days'" : 'created_at > now() - INTERVAL 7 DAY'} aria-label="SQL condition" title="Kept exactly as typed" spellcheck="false" />
        <button class="icon-btn" data-qb-remove="cond-{g.id}" onclick={(e) => void removeRow(e, () => removeAt(i))} aria-label="Remove expression {i + 1}" title="Remove condition"><Icon name="x" size={12} /></button>
      </div>
    {:else}
      {@const k = condKind(it)}
      {@const ar = OPS[it.op].arity}
      <div class="qb-row cond">
        {#if having}
          <select class="input fn" value={it.target.fn ?? 'COUNT'} onchange={(e) => setHavingFn(it, e.currentTarget.value as AggFn)} aria-label="Aggregate">
            {#each aggs as a (a.fn)}<option value={a.fn}>{a.label}</option>{/each}
          </select>
        {/if}
        <button class="input col-pick mono col" aria-haspopup="menu" aria-label="Column {it.target.ref.column === '*' ? '* (rows)' : refKey(it.target.ref)}" onclick={(e) => colMenu(e, having && (it.target.fn ?? 'COUNT') === 'COUNT' ? [STAR, ...colOpts] : colOpts, it.target.ref.column === '*' ? '*' : refKey(it.target.ref), (k) => setCondCol(it, k))}>{it.target.ref.column === '*' ? '* (rows)' : refKey(it.target.ref)}</button>
        <select class="input op" value={it.op} onchange={(e) => setOp(it, e.currentTarget.value as Op)} aria-label="Operator">
          {#each opsFor(k) as op (op)}<option value={op}>{OPS[op].label}</option>{/each}
        </select>
        {#if CMP.has(it.op) && !having}
          <button class="icon-btn" aria-pressed={!!it.right} onclick={() => toggleRight(it)} aria-label={it.right ? 'Compare to a value' : 'Compare to a field'} title={it.right ? 'Compare to a value' : 'Compare to another field'}><Icon name="swap" size={12} /></button>
        {/if}
        {#if it.right}
          <button class="input col-pick mono col" aria-haspopup="menu" aria-label="Right-hand field {refKey(it.right)}" onclick={(e) => colMenu(e, colOpts, refKey(it.right!), (k) => (it.right = parseKey(k)))}>{refKey(it.right)}</button>
        {:else if ar === 1}
          <input dir="ltr" class="input mono val" bind:value={it.value} placeholder={placeholderFor(k)} aria-label="Value" spellcheck="false" />
        {:else if ar === 2}
          <input dir="ltr" class="input mono val half" bind:value={it.value} placeholder={placeholderFor(k)} aria-label="From" spellcheck="false" />
          <span class="as">and</span>
          <input dir="ltr" class="input mono val half" bind:value={it.value2} placeholder={placeholderFor(k)} aria-label="To" spellcheck="false" />
        {:else if ar === 'list'}
          <input dir="ltr"
            class="input mono val"
            value={it.value ?? (it.values ?? []).join(', ')}
            oninput={(e) => setListText(it, e.currentTarget.value)}
            placeholder="a, b, 'c, d'"
            aria-label="Values, comma-separated"
            title="Comma-separated; quote an item that contains a comma"
            spellcheck="false"
          />
        {:else}
          <span class="val none"></span>
        {/if}
        <button class="icon-btn" data-qb-remove="cond-{g.id}" onclick={(e) => void removeRow(e, () => removeAt(i))} aria-label="Remove condition on {condName(it)}" title="Remove condition"><Icon name="x" size={12} /></button>
      </div>
    {/if}
  {/each}
</div>

<style>
  .cgroup {
    display: flex;
    flex-direction: column;
  }
  .cgroup.nested {
    padding-block: 4px 6px; padding-inline: 10px 0;
    border-inline-start: 2px solid var(--border-strong);
    flex: 1;
    min-width: 0;
  }
  .cg-head {
    display: flex;
    align-items: center;
    gap: 8px;
    margin-top: 4px;
  }
  .cg-head .not.active {
    color: var(--accent-text);
    border-color: var(--accent);
  }
  .cg-hint {
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .conj > button {
    height: 20px;
    padding: 0 8px;
    font-size: var(--fs-xs);
    font-weight: 600;
  }
  .cg-item {
    display: flex;
    align-items: flex-start;
    gap: 6px;
    margin-top: 6px;
  }
  .cg-x {
    margin-top: 4px;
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
  .fn {
    flex: 0 0 132px;
  }
  .col {
    flex: 2 1 130px;
  }
  .op {
    flex: 0 0 132px;
  }
  .val {
    flex: 2 1 110px;
  }
  .val.half {
    flex: 1 1 70px;
  }
  .val.none {
    flex: 2 1 110px;
  }
  .as {
    font-size: var(--fs-xs);
    color: var(--text-dim);
    font-weight: 600;
    flex-shrink: 0;
  }
</style>
