<script lang="ts">
  import { announceShown } from '../../../lib/announce.svelte';
  import { loadErrorText } from '../../../lib/loadError';
  import { toasts } from '../../../lib/toast.svelte';
  import type { SarifImportResult, SecurityManageAction } from '../../../lib/api/types';
  import { importSummary, readSarif } from './securityReportActions';
  import { importFailure, importingNote } from './importExplain';

  // SARIF import: the file picker, the in-flight explanation and an honest
  // outcome. The daemon saves the whole report or nothing; the browser cannot
  // cancel that write, so nothing here offers to.
  let { manage, onsaved, busy = $bindable() }: {
    manage: (command: SecurityManageAction) => Promise<unknown>;
    onsaved: (scanId: string) => Promise<void>;
    busy: boolean;
  } = $props();
  let input = $state<HTMLInputElement>();
  let note = $state<{ title: string; body: string } | null>(null);
  let failure = $state<{ title: string; body: string } | null>(null);

  export function pick() { failure = null; input?.click(); }

  async function onchange(event: Event) {
    const el = event.currentTarget as HTMLInputElement;
    const file = el.files?.[0];
    const parsed = readSarif(el);
    if (!parsed || !file) return;
    busy = true;
    failure = null;
    try {
      let sarif: unknown;
      try { sarif = await parsed; }
      catch (e) { failure = { title: 'Import refused', body: loadErrorText(e) + ' Nothing was saved.' }; return; }
      note = importingNote(file);
      try {
        const result = await manage({ action: 'import_sarif', sarif } as SecurityManageAction) as SarifImportResult;
        const info = importSummary(result);
        if (info) toasts[info.partial ? 'warn' : 'success'](info.title, info.body);
        await onsaved(result.scan_id);
      } catch (e) { failure = importFailure(e); }
    } finally { note = null; busy = false; }
  }
</script>

<input hidden type="file" accept=".sarif,.json,application/sarif+json" bind:this={input} {onchange} />
{#if note}
  <p class="sec-import" data-testid="security-import-note" use:announceShown={note.title}><strong>{note.title}</strong> {note.body}</p>
{:else if failure}
  <p class="sec-import" data-testid="security-import-failure" use:announceShown={{ text: failure.title + '. ' + failure.body, assertive: true }}>
    <strong>{failure.title}</strong> {failure.body}
    <button type="button" class="btn small ghost" onclick={() => failure = null}>Dismiss</button>
  </p>
{/if}

<style>
  .sec-import { margin: 0 0 var(--sp-3); font-size: var(--fs-s); line-height: 1.5; overflow-wrap: anywhere; }
  .sec-import strong { font-weight: 600; }
</style>
