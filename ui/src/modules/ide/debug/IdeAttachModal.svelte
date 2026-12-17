<script lang="ts">
  // "Attach to process…": a running Go, Python, JVM, Node.js or native program
  // of the person's own, by PID (the picker), debug port or core file.
  // Stop detaches; the program keeps running.
  import { onDestroy, onMount } from 'svelte';
  import Modal from '../../../lib/components/Modal.svelte';
  import LoadState from '../../../lib/components/LoadState.svelte';
  import EmptyState from '../../../lib/components/EmptyState.svelte';
  import { api } from '../../../lib/api/client';
  import type { IdeProcessInfo, IdeProcessListResp } from '../../../lib/api/types/ide';
  import { loadErrorText } from '../../../lib/loadError';
  import { ide } from '../ideStore.svelte';
  import {
    ATTACH_KINDS, MODE_LABEL, attachKindFor, attachLaunch, filterProcesses, portFromCommand,
    type AttachKind, type AttachMode,
  } from './ideAttach';

  interface Props { onclose: () => void }
  let { onclose }: Props = $props();

  let kind = $state<AttachKind>(attachKindFor(ide.activeTab?.language));
  let mode = $state<AttachMode>(attachKindFor(ide.activeTab?.language).modes[0]);
  let processes = $state.raw<IdeProcessInfo[]>([]);
  let loading = $state(false);
  let loadError = $state<string | null>(null);
  let filter = $state('');
  let pid = $state<number | null>(null);
  let port = $state('');
  let coreFile = $state('');
  let executable = $state('');

  const shown = $derived.by(() => {
    const list = filterProcesses(processes, filter);
    return mode === 'port' ? list.filter((p) => portFromCommand(kind.id, p.command) !== null) : list;
  });
  const launch = $derived(attachLaunch(mode, { pid, port, coreFile, executable, cwd: ide.target.root }));

  let loadSeq = 0;
  let loadAbort: AbortController | null = null;
  async function load(): Promise<void> {
    const seq = ++loadSeq;
    loadAbort?.abort();
    const ac = new AbortController();
    loadAbort = ac;
    loading = true;
    loadError = null;
    try {
      const resp = await api.get<IdeProcessListResp>('/ide/debug/processes', ac.signal);
      if (seq !== loadSeq || ac.signal.aborted) return;
      processes = resp.processes;
    } catch (e) {
      if (seq !== loadSeq || ac.signal.aborted) return;
      loadError = loadErrorText(e);
    } finally {
      if (seq === loadSeq) {
        loading = false;
        if (loadAbort === ac) loadAbort = null;
      }
    }
  }
  onMount(() => { void load(); });
  onDestroy(() => {
    loadSeq++;
    loadAbort?.abort();
    loadAbort = null;
  });

  function pickKind(e: Event): void {
    kind = ATTACH_KINDS.find((k) => k.id === (e.currentTarget as HTMLSelectElement).value) ?? kind;
    if (!kind.modes.includes(mode)) mode = kind.modes[0];
    pid = null;
  }

  function pick(p: IdeProcessInfo): void {
    if (mode === 'port') port = String(portFromCommand(kind.id, p.command) ?? '');
    else pid = p.pid;
  }

  function attach(): void {
    if (typeof launch === 'string') return;
    onclose();
    void ide.startDebug({ language: kind.language, launch });
  }
</script>

<Modal title="Attach to process" width={620} {onclose}>
  <div class="att" data-testid="ide-attach-modal">
    <div class="att-row">
      <label class="att-field">
        <span>Debugger</span>
        <select class="input" value={kind.id} onchange={pickKind} data-testid="ide-attach-kind">
          {#each ATTACH_KINDS as k (k.id)}<option value={k.id}>{k.label}</option>{/each}
        </select>
      </label>
      {#if kind.modes.length > 1}
        <div class="segmented" role="group" aria-label="Attach to">
          {#each kind.modes as m (m)}
            <button type="button" class:active={mode === m} aria-pressed={mode === m} onclick={() => (mode = m)} data-testid={`ide-attach-mode-${m}`}>{MODE_LABEL[m]}</button>
          {/each}
        </div>
      {/if}
    </div>

    {#if mode === 'core'}
      <label class="att-field">
        <span>Core file</span>
        <input class="input mono" dir="ltr" bind:value={coreFile} placeholder="/path/to/core" data-testid="ide-attach-core" />
      </label>
      <label class="att-field">
        <span>Executable (optional, for symbols)</span>
        <input class="input mono" dir="ltr" bind:value={executable} placeholder="/path/to/program" />
      </label>
    {:else}
      {#if mode === 'port'}
        <label class="att-field">
          <span>Debug port on this Mac</span>
          <input class="input mono att-port" dir="ltr" inputmode="numeric" bind:value={port} placeholder="5005" data-testid="ide-attach-port" />
        </label>
        <p class="att-help">Start the program with <code dir="ltr">{kind.portHelp}</code>. Debuggers already listening:</p>
      {/if}
      <input class="input" type="search" dir="ltr" aria-label="Filter processes" placeholder="Filter by name, PID or command…" bind:value={filter} />
      <div class="att-list" role="listbox" aria-label="Processes">
        <LoadState what="processes" {loading} error={loadError} empty={shown.length === 0} onretry={() => void load()} variant="compact" rows={4}>
          {#snippet emptyView()}
            <EmptyState icon="search" title={mode === 'port' ? 'No program listens for a debugger' : 'No matching process'} body={mode === 'port' ? 'Enter its port above.' : 'Change the filter.'} variant="panel" />
          {/snippet}
          {#each shown as p (p.pid)}
            {@const sel = mode === 'port' ? port === String(portFromCommand(kind.id, p.command)) : pid === p.pid}
            <button type="button" class="att-proc" class:selected={sel} role="option" aria-selected={sel} title={p.command} onclick={() => pick(p)} ondblclick={() => { pick(p); attach(); }}>
              <span class="att-pid mono">{p.pid}</span>
              <span class="att-name">{p.name}</span>
              <span class="att-cmd mono" dir="ltr">{mode === 'port' ? `:${portFromCommand(kind.id, p.command)}  ` : ''}{p.command}</span>
            </button>
          {/each}
        </LoadState>
      </div>
    {/if}
  </div>

  {#snippet footer()}
    <button type="button" class="btn ghost" onclick={onclose}>Cancel</button>
    <button type="button" class="btn primary" disabled={typeof launch === 'string'} title={typeof launch === 'string' ? launch : undefined} onclick={attach} data-testid="ide-attach-go">Attach</button>
  {/snippet}
</Modal>

<style>
  .att { display: flex; flex-direction: column; gap: 10px; min-block-size: 0; }
  .att-row { display: flex; align-items: flex-end; gap: 10px; flex-wrap: wrap; }
  .att-field { display: flex; flex-direction: column; gap: 4px; font-size: var(--fs-xs); color: var(--text-dim); }
  .att-port { inline-size: 120px; }
  .att-help { margin: 0; font-size: var(--fs-xs); color: var(--text-dim); }
  .att-help code { font-size: var(--fs-xs); overflow-wrap: anywhere; }
  .att-list { display: flex; flex-direction: column; gap: 1px; max-block-size: 320px; min-block-size: 120px; overflow-y: auto; border: 1px solid var(--border); border-radius: var(--radius-s); padding: 2px; }
  .att-proc { display: grid; grid-template-columns: 64px minmax(80px, 160px) 1fr; gap: 8px; align-items: center; padding-block: 4px; padding-inline: 8px; border: 1px solid transparent; border-radius: var(--radius-s); background: transparent; color: var(--text); font-size: var(--fs-xs); text-align: start; cursor: pointer; min-inline-size: 0; }
  .att-proc:hover { background: var(--hover); }
  .att-proc.selected { background: var(--accent-soft); border-color: var(--accent-line); color: var(--accent-text); }
  .att-pid { color: var(--text-dim); }
  .att-name, .att-cmd { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; min-inline-size: 0; }
  .att-cmd { color: var(--text-dim); }
  @media (max-width: 640px) { .att-proc { grid-template-columns: 56px 1fr; } .att-cmd { grid-column: 1 / -1; } }
</style>
