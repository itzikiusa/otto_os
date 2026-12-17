<script lang="ts">
  // The Memory view (DAP readMemory: a hex dump at an address or an
  // expression's address, a page at a time) and the Disassembly view (DAP
  // disassemble around the selected frame's instruction pointer). Shown in
  // the Debug tool window for adapters that advertise them (lldb-dap, CodeLLDB).
  import { tick, untrack } from 'svelte';
  import EmptyState from '../../../lib/components/EmptyState.svelte';
  import Icon from '../../../lib/components/Icon.svelte';
  import LoadState from '../../../lib/components/LoadState.svelte';
  import { ListWindow } from '../../../lib/listWindow.svelte';
  import { api } from '../../../lib/api/client';
  import type {
    IdeDebugDisassembleResp, IdeDebugEvaluateResp, IdeDebugReadMemoryResp, IdeDebugSessionSnapshot,
  } from '../../../lib/api/types/ide';
  import { loadErrorText } from '../../../lib/loadError';
  import { lowLevel } from './ideLowLevel.svelte';
  import {
    MEMORY_PAGE, addressOfResult, disasmRows, hexRows, literalAddress, sameAddress,
    type DisasmRow, type HexRow,
  } from './ideMemoryModel';

  interface Props { dbg: IdeDebugSessionSnapshot }
  let { dbg }: Props = $props();

  const base = $derived(`/ide/debug/sessions/${encodeURIComponent(dbg.id)}`);
  const paused = $derived(dbg.state === 'paused');
  const frame = $derived(dbg.stack_frames.find((f) => f.id === dbg.active_frame_id) ?? dbg.stack_frames[0]);
  const ip = $derived(frame?.instruction_pointer_reference ?? null);
  /** Changes on every stop and frame selection: both views read again. */
  const stopKey = $derived(paused ? `${dbg.id}:${dbg.stop_seq ?? 0}:${dbg.active_frame_id ?? ''}` : '');

  let draft = $state(untrack(() => lowLevel.address));
  let address = $state<string | null>(null);
  let offset = $state(0);
  let rows = $state.raw<HexRow[]>([]);
  let instructions = $state.raw<DisasmRow[]>([]);
  const hexLw = new ListWindow('tbody tr:not(.tw-spacer)', { min: 48, overscan: 12, rowH: 20 });
  const asmLw = new ListWindow('tbody tr:not(.tw-spacer)', { min: 48, overscan: 12, rowH: 20 });
  const hexWin = $derived(hexLw.range(rows.length));
  const asmWin = $derived(asmLw.range(instructions.length));
  let loading = $state(false);
  let error = $state<string | null>(null);
  let bodyEl = $state<HTMLDivElement>();

  let reqSeq = 0;
  let destroyed = false;
  $effect(() => () => {
    destroyed = true;
    reqSeq++;
  });

  async function readMemory(): Promise<void> {
    if (typeof destroyed === 'boolean' && destroyed) return;
    if (!address || !paused) { if (typeof reqSeq === 'number') reqSeq++; loading = false; return; }
    const seq = typeof reqSeq === 'number' ? ++reqSeq : 0;
    const stale = () => (typeof destroyed === 'boolean' && destroyed) || (typeof reqSeq === 'number' && seq !== reqSeq);
    loading = true; error = null;
    try {
      const r = await api.post<IdeDebugReadMemoryResp>(`${base}/memory`, { memory_reference: address, offset, count: MEMORY_PAGE });
      if (stale()) return;
      rows = hexRows(r.address, r.data, r.unreadable_bytes);
    } catch (e) { if (!stale()) { rows = []; error = loadErrorText(e); } }
    finally { if (!stale()) loading = false; }
  }

  async function goTo(input: string): Promise<void> {
    const text = input.trim();
    if (!text || (typeof destroyed === 'boolean' && destroyed)) return;
    const seq = typeof reqSeq === 'number' ? ++reqSeq : 0;
    const stale = () => (typeof destroyed === 'boolean' && destroyed) || (typeof reqSeq === 'number' && seq !== reqSeq);
    error = null;
    let addr = literalAddress(text);
    if (!addr) {
      loading = true;
      try {
        const r = await api.post<IdeDebugEvaluateResp>(`${base}/evaluate`, { expression: text, frame_id: dbg.active_frame_id ?? undefined, context: 'watch' });
        if (stale()) return;
        addr = addressOfResult(r);
        if (!addr) { error = `${text} = ${r.result}: not an address. Try &${text}.`; rows = []; return; }
      } catch (e) { if (!stale()) { error = loadErrorText(e); rows = []; } return; }
      finally { if (!stale()) loading = false; }
    }
    lowLevel.address = text;
    address = addr;
    offset = 0;
    await readMemory();
  }

  async function disassemble(): Promise<void> {
    if (typeof destroyed === 'boolean' && destroyed) return;
    if (!ip || !paused) { if (typeof reqSeq === 'number') reqSeq++; loading = false; instructions = []; return; }
    const seq = typeof reqSeq === 'number' ? ++reqSeq : 0;
    const targetIp = ip;
    const stale = () => (typeof destroyed === 'boolean' && destroyed) || (typeof reqSeq === 'number' && seq !== reqSeq);
    loading = true; error = null;
    try {
      const r = await api.post<IdeDebugDisassembleResp>(`${base}/disassemble`, { memory_reference: targetIp, instruction_offset: -16, instruction_count: 48 });
      if (stale()) return;
      instructions = disasmRows(r.instructions);
    } catch (e) { if (!stale()) { instructions = []; error = loadErrorText(e); } }
    finally { if (!stale()) loading = false; }
    if (stale()) return;
    const curIdx = instructions.findIndex((row) => row.kind === 'ins' && sameAddress(row.ins.address, targetIp));
    if (curIdx >= 0 && bodyEl) {
      const targetTop = Math.max(0, curIdx * asmLw.rowH - (bodyEl.clientHeight || 300) / 2);
      bodyEl.scrollTop = targetTop;
      asmLw.rel = targetTop;
    }
    await tick();
    if (!stale()) bodyEl?.querySelector('tr[aria-current="true"]')?.scrollIntoView({ block: 'center' });
  }

  function page(delta: number): void { offset += delta * MEMORY_PAGE; void readMemory(); }

  $effect(() => {
    const key = stopKey;
    const view = lowLevel.view;
    untrack(() => {
      if (!key) return;
      if (view === 'disassembly') void disassemble();
      else if (address) void readMemory();
      else if (draft.trim()) void goTo(draft);
    });
  });
</script>

<section class="ll" aria-label={lowLevel.view === 'memory' ? 'Memory' : 'Disassembly'} data-testid="ide-debug-lowlevel">
  <div class="ll-bar">
    {#if dbg.supports_read_memory && dbg.supports_disassemble}
      <div class="segmented ll-tabs" role="group" aria-label="Low-level view">
        <button type="button" class:active={lowLevel.view === 'memory'} aria-pressed={lowLevel.view === 'memory'} onclick={() => lowLevel.show('memory')}>Memory</button>
        <button type="button" class:active={lowLevel.view === 'disassembly'} aria-pressed={lowLevel.view === 'disassembly'} onclick={() => lowLevel.show('disassembly')}>Disassembly</button>
      </div>
    {:else}
      <span class="ll-title">{lowLevel.view === 'memory' ? 'Memory' : 'Disassembly'}</span>
    {/if}
    {#if lowLevel.view === 'memory'}
      <form class="ll-form" onsubmit={(e) => { e.preventDefault(); void goTo(draft); }}>
        <input class="input mono ll-addr" dir="ltr" aria-label="Address or expression" placeholder="0x16fdfd5d8 or &buf" bind:value={draft} disabled={!paused} data-testid="ide-memory-address" />
        <button type="submit" class="btn small" disabled={!paused || !draft.trim()}>Go</button>
      </form>
      <button type="button" class="icon-btn" aria-label="Previous 256 bytes" title="Previous 256 bytes" disabled={!address || !paused} onclick={() => page(-1)}><Icon name="chevronLeft" size={12} /></button>
      <button type="button" class="icon-btn" aria-label="Next 256 bytes" title="Next 256 bytes" disabled={!address || !paused} onclick={() => page(1)}><Icon name="chevronRight" size={12} /></button>
    {:else if frame}
      <span class="ll-frame mono" dir="ltr" title={frame.name}>{frame.name}</span>
    {/if}
    <span class="grow"></span>
    <button type="button" class="icon-btn" aria-label="Back to the debugger" title="Back to the debugger" onclick={() => lowLevel.close()} data-testid="ide-lowlevel-close"><Icon name="x" size={12} /></button>
  </div>

  <div class="ll-body" bind:this={bodyEl}>
    {#if !paused}
      <EmptyState icon="pause" title="Pause to look at memory and instructions" body="They are read when the program stops at a breakpoint or you pause it." />
    {:else if lowLevel.view === 'memory'}
      <LoadState what="memory" {loading} {error} empty={rows.length === 0} onretry={() => void (address ? readMemory() : goTo(draft))} variant="compact" rows={6}>
        {#snippet emptyView()}
          <EmptyState icon="search" title="No address yet" body="Enter an address, an expression such as &buf, or pick View memory on a variable." />
        {/snippet}
        <table class="ll-hex mono" dir="ltr" data-testid="ide-memory-rows" {@attach hexLw.attach}>
          <tbody>
            {#if hexWin.top}<tr class="tw-spacer" aria-hidden="true"><td colspan="3" style:height="{hexWin.top}px"></td></tr>{/if}
            {#each rows.slice(hexWin.start, hexWin.end) as r (r.address)}
              <tr><th scope="row">{r.address}</th><td>{r.hex.join(' ')}</td><td class="ll-ascii">{r.ascii}</td></tr>
            {/each}
            {#if hexWin.bottom}<tr class="tw-spacer" aria-hidden="true"><td colspan="3" style:height="{hexWin.bottom}px"></td></tr>{/if}
          </tbody>
        </table>
      </LoadState>
    {:else}
      <LoadState what="disassembly" {loading} {error} empty={instructions.length === 0} onretry={() => void disassemble()} variant="compact" rows={8}>
        {#snippet emptyView()}
          <EmptyState icon="search" title="No instructions" body="The selected frame has no instruction address." />
        {/snippet}
        <table class="ll-asm mono" dir="ltr" data-testid="ide-disasm-rows" {@attach asmLw.attach}>
          <tbody>
            {#if asmWin.top}<tr class="tw-spacer" aria-hidden="true"><td colspan="4" style:height="{asmWin.top}px"></td></tr>{/if}
            {#each instructions.slice(asmWin.start, asmWin.end) as row (row.key)}
              {#if row.kind === 'source'}
                <tr class="ll-src"><td colspan="4">{row.label}</td></tr>
              {:else}
                {@const cur = sameAddress(row.ins.address, ip)}
                <tr class:is-current={cur} aria-current={cur ? 'true' : undefined}>
                  <th scope="row">{cur ? '▶ ' : ''}{row.ins.address}</th>
                  <td class="ll-bytes">{row.ins.instruction_bytes ?? ''}</td>
                  <td>{row.ins.instruction}</td>
                  <td class="ll-sym">{row.ins.symbol ?? ''}</td>
                </tr>
              {/if}
            {/each}
            {#if asmWin.bottom}<tr class="tw-spacer" aria-hidden="true"><td colspan="4" style:height="{asmWin.bottom}px"></td></tr>{/if}
          </tbody>
        </table>
      </LoadState>
    {/if}
  </div>
</section>

<style>
  .ll { flex: 1; min-block-size: 0; min-inline-size: 0; display: flex; flex-direction: column; }
  .ll-bar { display: flex; align-items: center; gap: 6px; padding-block: 4px; padding-inline: 8px; border-block-end: 1px solid var(--border); flex-wrap: wrap; }
  .ll-tabs { block-size: 22px; }
  /* The buttons fill the 22px track (the shared 22px button would hang out of it). */
  .ll-tabs button { block-size: auto; padding-block: 0; padding-inline: 8px; font-size: var(--fs-xs); }
  .ll-title { font-size: var(--fs-xs); font-weight: 600; }
  .ll-form { display: flex; align-items: center; gap: 4px; min-inline-size: 0; }
  .ll-addr { inline-size: 220px; max-inline-size: 50vw; block-size: 24px; font-size: var(--fs-xs); }
  .ll-frame { font-size: var(--fs-xs); color: var(--text-dim); overflow: hidden; text-overflow: ellipsis; white-space: nowrap; min-inline-size: 0; }
  .ll-body { flex: 1; min-block-size: 0; overflow: auto; }
  .ll-hex, .ll-asm { border-collapse: collapse; font-size: var(--fs-xs); white-space: pre; }
  .ll-hex th, .ll-asm th { font-weight: 400; color: var(--text-dim); text-align: start; padding-inline: 8px 12px; }
  .ll-hex td, .ll-asm td { padding-inline-end: 16px; color: var(--text); }
  .ll-ascii, .ll-bytes, .ll-sym { color: var(--text-dim); }
  .ll-src td { padding-block-start: 6px; color: var(--accent-text); }
  .ll-asm tr.is-current { background: var(--accent-soft); }
  .ll-asm tr.is-current th, .ll-asm tr.is-current td { color: var(--accent-text); }
  .tw-spacer td { padding: 0; border: 0; }
</style>
