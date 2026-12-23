<script lang="ts">
  import { keyAt } from '../../../lib/eachKeys';
  // "Add join…": the keyboard path to the builder's column-to-column drag. A
  // small form (left table.column, right table.column, join type) that adds the
  // same edge a drag would — or marks the right table CROSS — no pointer needed.
  import { untrack } from 'svelte';
  import Modal from '../../../lib/components/Modal.svelte';
  import { announce } from '../../../lib/announce.svelte';
  import { nid, type JoinType } from './model';
  import type { CanvasEdge, CardTable } from './canvas-model';

  interface Props {
    tables: CardTable[];
    edges: CanvasEdge[];
    /** Cards no join reaches yet: the right side defaults to one. */
    unreached: CardTable[];
    joinTypes: JoinType[];
    onedge: (e: CanvasEdge) => void;
    oncross: (uid: string) => void;
    onclose: () => void;
  }
  let { tables, edges, unreached, joinTypes, onedge, oncross, onclose }: Props = $props();

  function firstCol(t: CardTable | undefined, prefer?: string): string {
    const cols = t?.columns ?? [];
    return (prefer && cols.find((c) => c.name === prefer)?.name) || cols[0]?.name || '';
  }
  // Seeded once from the canvas when the form opens.
  const [left0, right0] = untrack(() => [tables[0], unreached[0] ?? tables.find((t) => t.uid !== tables[0]?.uid)]);
  let jLeft = $state(left0?.uid ?? '');
  let jRight = $state(right0?.uid ?? '');
  let jLeftCol = $state(firstCol(left0, left0?.pk[0]));
  let jRightCol = $state(firstCol(right0, firstCol(left0, left0?.pk[0])));
  let jType = $state<JoinType>('INNER');
  let joinError = $state<string | null>(null);
  const jLeftT = $derived(tables.find((t) => t.uid === jLeft));
  const jRightT = $derived(tables.find((t) => t.uid === jRight));
  $effect(() => {
    if (joinError) announce(joinError, { assertive: true });
  });

  function addJoin(): void {
    if (jLeft === jRight) {
      joinError = 'Pick two different tables.';
      return;
    }
    if (jType === 'CROSS') {
      oncross(jRight);
      return;
    }
    if (!jLeft || !jRight || !jLeftCol || !jRightCol) return;
    const dup = edges.some(
      (e) =>
        (e.fromUid === jLeft && e.fromCol === jLeftCol && e.toUid === jRight && e.toCol === jRightCol) ||
        (e.fromUid === jRight && e.fromCol === jRightCol && e.toUid === jLeft && e.toCol === jLeftCol),
    );
    if (dup) {
      joinError = 'These columns are already joined.';
      return;
    }
    onedge({ id: nid('edge'), fromUid: jLeft, fromCol: jLeftCol, toUid: jRight, toCol: jRightCol, type: jType });
  }
</script>

<Modal title="Add join" width={440} {onclose}>
  <div class="join-form">
    <div class="join-side">
      <div class="field">
        <label for="qb-join-lt">Left table</label>
        <select id="qb-join-lt" class="input" bind:value={jLeft} onchange={() => { jLeftCol = firstCol(jLeftT); joinError = null; }}>
          {#each tables as t (t.uid)}<option value={t.uid}>{t.alias}</option>{/each}
        </select>
      </div>
      <div class="field">
        <label for="qb-join-lc">Left column</label>
        <select id="qb-join-lc" class="input mono" bind:value={jLeftCol} disabled={!jLeftT?.columns || jType === 'CROSS'} onchange={() => (joinError = null)}>
          {#if !jLeftT?.columns}<option value="">Loading columns…</option>{/if}
          {#each jLeftT?.columns ?? [] as c, ci (keyAt(c.name, ci))}<option value={c.name}>{c.name}</option>{/each}
        </select>
      </div>
    </div>
    <div class="join-side">
      <div class="field">
        <label for="qb-join-rt">Right table</label>
        <select id="qb-join-rt" class="input" bind:value={jRight} onchange={() => { jRightCol = firstCol(jRightT, jLeftCol); joinError = null; }}>
          {#each tables as t (t.uid)}<option value={t.uid}>{t.alias}</option>{/each}
        </select>
      </div>
      <div class="field">
        <label for="qb-join-rc">Right column</label>
        <select id="qb-join-rc" class="input mono" bind:value={jRightCol} disabled={!jRightT?.columns || jType === 'CROSS'} onchange={() => (joinError = null)}>
          {#if !jRightT?.columns}<option value="">Loading columns…</option>{/if}
          {#each jRightT?.columns ?? [] as c, ci (keyAt(c.name, ci))}<option value={c.name}>{c.name}</option>{/each}
        </select>
      </div>
    </div>
    <div class="field">
      <label for="qb-join-type">Join type</label>
      <select id="qb-join-type" class="input" bind:value={jType}>
        {#each [...joinTypes, 'CROSS'] as t (t)}<option value={t}>{t === 'FULL' ? 'FULL OUTER' : t} JOIN</option>{/each}
      </select>
    </div>
    {#if jType === 'CROSS'}<p class="join-hint">Every row of the right table with every row of the left — no condition.</p>{/if}
    {#if joinError}<p class="join-err">{joinError}</p>{/if}
  </div>
  {#snippet footer()}
    <button class="btn" onclick={onclose}>Cancel</button>
    <button class="btn primary" onclick={addJoin} disabled={jType !== 'CROSS' && (!jLeftCol || !jRightCol)}>Add join</button>
  {/snippet}
</Modal>

<style>
  .join-form {
    display: flex;
    flex-direction: column;
  }
  .join-side {
    display: grid;
    grid-template-columns: 1fr 1fr;
    gap: 12px;
  }
  .join-hint,
  .join-err {
    margin: 0;
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  .join-err {
    color: var(--danger);
  }
</style>
