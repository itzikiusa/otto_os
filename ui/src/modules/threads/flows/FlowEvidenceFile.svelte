<script lang="ts">
  import { authedResponse } from '../../../lib/api/client';
  import LoadState from '../../../lib/components/LoadState.svelte';
  import Modal from '../../../lib/components/Modal.svelte';
  import { downloadBlob } from '../../../lib/downloadBlob';
  import { loadErrorText } from '../../../lib/loadError';

  let { path, name, onclose }: { path: string; name: string; onclose: () => void } = $props();
  const previewBytes = 128 * 1024;
  let file = $state.raw<Blob | null>(null);
  let text = $state<string | null>(null);
  let error = $state<string | null>(null);
  let refresh = $state(0);

  // Agent-created evidence is untrusted. Render UTF-8 as plain text only,
  // even for a misleading extension or content type. Never navigate to a
  // blob URL or give one a browsing context in the desktop app.
  $effect(() => {
    void refresh;
    file = null;
    text = null;
    error = null;
    const ctl = new AbortController();
    const signal = ctl.signal;
    void authedResponse(path, { signal }).then(async res => {
      const blob = await res.blob();
      const bytes = new Uint8Array(await blob.slice(0, previewBytes).arrayBuffer());
      if (signal.aborted) return;
      file = blob;
      if (bytes.includes(0)) return;
      try {
        text = new TextDecoder('utf-8', { fatal: true }).decode(bytes, { stream: blob.size > previewBytes });
      } catch { /* Non-UTF-8 evidence is still available to download. */ }
    }).catch(e => { if (!signal.aborted) error = loadErrorText(e); });
    return () => ctl.abort();
  });
</script>

<Modal title={name} width={720} {onclose}>
  <LoadState what="the evidence file" loading={!file && !error} {error} onretry={() => refresh++}>
    {#if file?.size === 0}
      <p>This file is empty.</p>
    {:else if text === null}
      <p>Download the file to open it in a compatible app.</p>
    {:else}
      {#if file && file.size > previewBytes}<p>Previewing the first 128 KiB. Download to see the whole file.</p>{/if}
      <pre dir="auto">{text}</pre>
    {/if}
  </LoadState>
  {#snippet footer()}
    <button class="btn" type="button" onclick={onclose}>Close</button>
    <button class="btn primary" type="button" disabled={!file} onclick={() => { if (file) downloadBlob(file, name); }}>Download</button>
  {/snippet}
</Modal>

<style>
  pre { margin: 0; white-space: pre-wrap; overflow-wrap: anywhere; max-block-size: 58dvh; overflow-y: auto; font: var(--fs-s)/1.5 var(--font-mono); }
</style>
