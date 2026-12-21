<script lang="ts">
  import { tick } from 'svelte';
  import Modal from '../../lib/components/Modal.svelte';
  import { announce } from '../../lib/announce.svelte';
  import { downloadBlob } from '../../lib/downloadBlob';
  import { apiStream } from '../../lib/stores/apiStream.svelte';
  import { MAX_EXCERPT } from '../../lib/stores/streamAnalysis';
  import { toasts } from '../../lib/toast.svelte';

  let open = $state(false);
  let from = $state(1);
  let to = $state(1);
  let busy = $state(false);
  let first = $state<HTMLInputElement>();
  let preview = $state<HTMLElement>();
  const rows = $derived(apiStream.excerpt);
  const range = $derived(rows.length ? `#${rows[0].number}–${rows[rows.length - 1].number}` : '');
  const missing = $derived(rows.filter((row) => row.unavailable).map((row) => '#' + row.number));
  const json = $derived(JSON.stringify(rows, null, 2));
  const valid = $derived(Number.isInteger(from) && Number.isInteger(to) && from >= 1 && to >= from
    && to - from < MAX_EXCERPT && to <= apiStream.lastNumber);

  function show(): void {
    to = rows.at(-1)?.number ?? apiStream.lastNumber;
    from = rows[0]?.number ?? Math.max(1, to - 9);
    open = true;
  }

  async function pin(): Promise<void> {
    if (!valid || !apiStream.pin(from, to)) return;
    await tick();
    preview?.focus();
    announce(`Pinned ${range}. ${missing.length} unavailable.`);
  }

  async function unpin(): Promise<void> {
    apiStream.unpin();
    await tick();
    first?.focus();
    announce('Excerpt removed');
  }

  async function save(): Promise<void> {
    if (busy || !rows.length) return;
    busy = true;
    const name = `stream-${rows[0].number}-${rows[rows.length - 1].number}.json`;
    try {
      if (await downloadBlob(new Blob([json], { type: 'application/json' }), name)) {
        toasts.success('Excerpt exported', name);
      }
    } catch {
      toasts.error('Couldn’t save the excerpt', 'Check the destination and try again.');
    } finally {
      busy = false;
    }
  }
</script>

<button class="btn small ghost" onclick={show}>
  {range ? `Pinned ${range}…` : 'Pin excerpt…'}
</button>

{#if open}
  <Modal title="Stream excerpt" width={540} onclose={() => { open = false; }}>
    <div class="excerpt">
      <p>Pin up to {MAX_EXCERPT} message numbers. The live stream keeps running. Missing numbers are marked unavailable.</p>
      <div class="bounds">
        <label>First number<input bind:this={first} type="number" min="1" max={apiStream.lastNumber} class="input" bind:value={from} /></label>
        <label>Last number<input type="number" min="1" max={apiStream.lastNumber} class="input" bind:value={to} /></label>
        <button class="btn" onclick={pin} disabled={!valid || busy}>{range ? 'Replace excerpt' : 'Pin range'}</button>
      </div>
      {#if !valid}
        <p class="warning">Choose an ascending range from 1 to {apiStream.lastNumber} with at most {MAX_EXCERPT} numbers.</p>
      {/if}
      {#if rows.length}
        <h3 bind:this={preview} tabindex="-1">Pinned {range}</h3>
        {#if missing.length}<p class="warning">Unavailable · {missing.join(', ')}</p>{/if}
        <p>Review the export below. It includes timing, direction and selected numeric or boolean fields. Raw payloads and event IDs are omitted.</p>
        <textarea class="mono input" dir="ltr" rows="10" readonly aria-label="Sanitized export preview" value={json}></textarea>
      {/if}
    </div>
    {#snippet footer()}
      {#if rows.length}
        <button class="btn ghost" onclick={unpin} disabled={busy}>Unpin</button>
      {/if}
      <button class="btn" onclick={() => { open = false; }}>Close</button>
      {#if rows.length}
        <button class="btn primary" onclick={save} disabled={busy}>Export JSON…</button>
      {/if}
    {/snippet}
  </Modal>
{/if}

<style>
  .excerpt { display: grid; gap: 12px; min-inline-size: 0; grid-template-columns: minmax(0, 1fr); }
  .bounds { display: flex; align-items: end; gap: 8px; flex-wrap: wrap; }
  label { display: grid; gap: 4px; flex: 1 1 100px; min-inline-size: 0; }
  input { inline-size: 100%; min-inline-size: 0; }
  h3, p, textarea { margin: 0; }
  h3 { font-size: var(--fs-s); }
  p, label, textarea { font-size: var(--fs-s); color: var(--text); }
  .warning { color: var(--warning); overflow-wrap: anywhere; }
  textarea { padding: 10px; max-block-size: 32dvh; overflow: auto; background: var(--surface-2); border-radius: var(--radius-s); }
</style>
