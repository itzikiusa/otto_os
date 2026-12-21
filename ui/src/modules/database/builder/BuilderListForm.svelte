<script lang="ts">
  import { keyAt } from '../../../lib/eachKeys';
  // The builder on a phone (visual-builder.md section 11): no canvas, the same
  // model as a list. Each table row opens a sheet with its columns and its
  // join type; joins come from the FK suggestions or Add join…; the clause
  // tabs and Run stay as on the desktop.
  import Icon from '../../../lib/components/Icon.svelte';
  import Modal from '../../../lib/components/Modal.svelte';
  import type { CanvasEdge, CardTable } from './canvas-model';
  import type { JoinType } from './sql-builder';

  let { tables, edges, joinTypes, suggestions, isSelected, ontoggle, onjointype, onremove, onsuggest, onaddjoin, onaddtable }: {
    tables: CardTable[];
    edges: CanvasEdge[];
    joinTypes: JoinType[];
    suggestions: { label: string }[];
    isSelected: (alias: string, column: string) => boolean;
    ontoggle: (alias: string, column: string) => void;
    onjointype: (edgeId: string, type: JoinType) => void;
    onremove: (uid: string) => void;
    onsuggest: (i: number) => void;
    onaddjoin: () => void;
    onaddtable: () => void;
  } = $props();

  let openUid = $state<string | null>(null);
  const open = $derived(tables.find((t) => t.uid === openUid));
  /** The edges that bring card `ti` into the query (to a card placed before it). */
  function joinsOf(ti: number): CanvasEdge[] {
    const t = tables[ti];
    const before = new Set(tables.slice(0, ti).map((x) => x.uid));
    return edges.filter((e) => (e.fromUid === t.uid && before.has(e.toUid)) || (e.toUid === t.uid && before.has(e.fromUid)));
  }
  const aliasOf = (uid: string): string => tables.find((t) => t.uid === uid)?.alias ?? '';
  const nSel = (t: CardTable): number => (t.columns ?? []).filter((c) => isSelected(t.alias, c.name)).length;
</script>

<section class="lf" aria-label="Tables" data-testid="qb-list-form">
  <header class="lf-head">
    <h3 class="section-title">Tables</h3>
    <span class="grow"></span>
    <button class="btn small" onclick={onaddtable}><Icon name="plus" size={12} />Table</button>
  </header>
  {#if !tables.length}
    <p class="lf-hint">Add a table to start.</p>
  {/if}
  {#each tables as t, ti (t.uid)}
    {@const js = ti ? joinsOf(ti) : []}
    <button class="lf-row" onclick={() => (openUid = t.uid)} aria-label="{t.table} {t.alias}: {ti === 0 ? 'FROM table' : js.length ? `${js[0].type} join` : 'not joined'}, {nSel(t)} of {t.columns?.length ?? 0} columns">
      <span class="lf-name mono">{t.table}{t.alias !== t.table ? ` ${t.alias}` : ''}</span>
      <span class="lf-meta">{ti === 0 ? 'FROM' : js.length ? js[0].type : 'not joined'} · {nSel(t)} of {t.columns?.length ?? 0} columns</span>
      <Icon name="chevronRight" size={12} />
    </button>
    {#if js.length}
      <p class="lf-on mono">on {js.map((e) => `${aliasOf(e.fromUid)}.${e.fromCol} = ${aliasOf(e.toUid)}.${e.toCol}`).join(' and ')}</p>
    {/if}
  {/each}
  {#if suggestions.length || tables.length > 1}
    <div class="lf-joins">
      {#each suggestions as s, i (s.label)}
        <button class="btn small ghost" onclick={() => onsuggest(i)}><Icon name="merge" size={12} />Join {s.label}</button>
      {/each}
      {#if tables.length > 1}<button class="btn small ghost" onclick={onaddjoin}><Icon name="merge" size={12} />Add join…</button>{/if}
    </div>
  {/if}
</section>

{#if open}
  {@const ti = tables.indexOf(open)}
  {@const js = ti > 0 ? joinsOf(ti) : []}
  <Modal title="{open.table}{open.alias !== open.table ? ` ${open.alias}` : ''}" width={480} onclose={() => (openUid = null)}>
    {#if js.length}
      <label class="lf-type">Join
        <select class="input" value={js[0].type} onchange={(e) => onjointype(js[0].id, e.currentTarget.value as JoinType)}>
          {#each joinTypes as jt (jt)}<option value={jt}>{jt === 'FULL' ? 'FULL OUTER' : jt} JOIN</option>{/each}
        </select>
      </label>
    {/if}
    <ul class="lf-cols" aria-label="Columns of {open.alias}">
      {#each open.columns ?? [] as c, ci (keyAt(c.name, ci))}
        <li><label><input type="checkbox" checked={isSelected(open.alias, c.name)} onchange={() => ontoggle(open.alias, c.name)} /> <span class="mono">{c.name}</span> <span class="lf-ty mono">{c.type}</span></label></li>
      {/each}
    </ul>
    {#snippet footer()}
      <button class="btn danger" onclick={() => { onremove(open.uid); openUid = null; }}>Remove table</button>
      <span class="grow"></span>
      <button class="btn primary" onclick={() => (openUid = null)}>Done</button>
    {/snippet}
  </Modal>
{/if}

<style>
  .lf {
    flex: 1 1 auto;
    min-height: 0;
    overflow-y: auto;
    padding: 8px 12px;
  }
  .lf-head {
    display: flex;
    align-items: center;
    gap: 8px;
    min-height: 32px;
  }
  .lf-head h3 {
    margin: 0;
  }
  .grow {
    flex: 1;
  }
  .lf-hint {
    margin: 4px 0;
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  .lf-row {
    display: flex;
    align-items: center;
    gap: 8px;
    width: 100%;
    min-height: 44px;
    padding: 0 4px;
    border: none;
    border-bottom: 1px solid var(--border);
    background: transparent;
    color: var(--text);
    text-align: start;
    cursor: pointer;
  }
  .lf-name {
    font-weight: 600;
    font-size: var(--fs-s);
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .lf-meta {
    flex: 1;
    min-width: 0;
    font-size: var(--fs-xs);
    color: var(--text-dim);
    text-align: end;
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
  }
  .lf-on {
    margin: 2px 4px 6px;
    font-size: var(--fs-xs);
    color: var(--text-dim);
    overflow-wrap: anywhere;
  }
  .lf-joins {
    display: flex;
    flex-wrap: wrap;
    gap: 6px;
    margin-top: 8px;
  }
  .lf-type {
    display: flex;
    align-items: center;
    gap: 8px;
    margin-bottom: 8px;
  }
  .lf-cols {
    list-style: none;
    margin: 0;
    padding: 0;
  }
  .lf-cols label {
    display: flex;
    align-items: center;
    gap: 8px;
    min-height: 40px;
  }
  .lf-ty {
    margin-inline-start: auto;
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
</style>
