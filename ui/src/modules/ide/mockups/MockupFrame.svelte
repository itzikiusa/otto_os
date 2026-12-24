<script lang="ts">
  import { announceShown } from '../../../lib/announce.svelte';
  import { onMount } from 'svelte';
  import type { ScratchMockup, ScratchPin } from '../../../lib/api/types';
  import { loadErrorText } from '../../../lib/loadError';
  import { readMember } from '../../../lib/scratches/mockupFiles';
  import { memberLink, type Destination } from './mockupPaths';

  interface Props {
    item: ScratchMockup;
    entry: string;
    source: string;
    fragment: string;
    scripts: boolean;
    placing: boolean;
    locate: ScratchPin | null;
    onlink: (to: Destination) => void;
    onpin: (pin: ScratchPin) => void;
    onescape: () => void;
    onready: (scripts: boolean, missing: string[]) => void;
    onblocked: () => void;
    onerror: (msg: string) => void;
    /** Reads another file of the mockup; by default one of the scratch file. */
    read?: (file: string, signal: AbortSignal) => Promise<Blob>;
  }
  let { item, entry, source, fragment, scripts, placing, locate, onlink, onpin, onescape, onready, onblocked, onerror, read = (file, signal) => readMember(item.path, file, signal) }: Props = $props();
  let frame: HTMLIFrameElement;
  let port = $state.raw<MessagePort | null>(null);
  let ready = $state(false);
  $effect(() => { if (ready) port?.postMessage({ type: 'mode', placing }); });
  $effect(() => { if (ready) port?.postMessage({ type: 'anchor', fragment }); });
  $effect(() => {
    if (ready) port?.postMessage({ type: 'locate', pin: locate ? { x: locate.x, y: locate.y, label: locate.label } : null });
  });

  onMount(() => {
    const request = new AbortController();
    const members = new Set([...item.pages, ...item.assets]);
    const id = () => crypto.getRandomValues(new Uint32Array(5)).join('-');
    const key = id();
    const nonce = id();
    let rendered = '';
    let supplied = false;
    let hasScripts = false;
    let missing: string[] = [];
    let timeout: ReturnType<typeof setTimeout>;
    function receive(event: MessageEvent) {
      // The existing preview asset does a one-shot document transfer.
      // Never follow a window navigation with a second file transfer.
      if (event.source !== frame?.contentWindow || event.origin !== 'null' || !event.ports[0]) return;
      if (!supplied && event.data?.previewReady === key) {
        supplied = true;
        event.ports[0].postMessage(rendered);
        event.ports[0].close();
        rendered = '';
      } else if (supplied && event.data?.mockupReady === nonce) {
        window.removeEventListener('message', receive);
        port = event.ports[0];
        port.onmessage = ({ data }) => {
          if (data?.type === 'ready') {
            clearTimeout(timeout);
            ready = true;
            onready(hasScripts, missing);
          }
          if (!ready) return;
          if (data?.type === 'escape') onescape();
          if (data?.type === 'link' && typeof data.href === 'string') {
            const dest = memberLink(entry, data.href, members);
            if (dest) onlink(dest);
            else onblocked();
          }
          if (placing && data?.type === 'pin') {
            const pin = data.pin;
            if (pin && [pin.x, pin.y].every(v => Number.isFinite(v) && v >= 0 && v <= 1) && typeof pin.label === 'string') {
              onpin({ x: pin.x, y: pin.y, label: pin.label.slice(0, 160) });
            }
          }
        };
      }
    }
    function dispose() {
      window.removeEventListener('message', receive);
      clearTimeout(timeout);
      request.abort();
      port?.close();
    }
    void import('./mockupDocument').then(async ({ renderMockup }) => {
      const result = await renderMockup(source, item, entry, scripts, file => read(file, request.signal), nonce);
      if (request.signal.aborted) return;
      rendered = result.document;
      hasScripts = result.hasScripts;
      missing = result.missing;
      window.addEventListener('message', receive);
      timeout = setTimeout(() => onerror('Preview didn’t start. Reload this page or inspect its source.'), 12000);
      const origin = location.protocol === 'tauri:' ? 'otto-preview://localhost' : '';
      frame.src = origin + '/file-preview.html#' + key;
    }).catch(e => { if (!request.signal.aborted) onerror(loadErrorText(e)); });
    return dispose;
  });
</script>

<iframe bind:this={frame} sandbox="allow-scripts" referrerpolicy="no-referrer"
  title={'Preview of ' + (entry || item.path)} data-testid="mockup-frame" class:ready></iframe>
{#if !ready}<span use:announceShown={'Preparing preview'}>Preparing preview…</span>{/if}

<style>
  iframe { display: block; inline-size: 100%; block-size: 100%; border: 0; background: Canvas; color-scheme: light; visibility: hidden; }
  iframe.ready { visibility: visible; }
  span { position: absolute; inset: 0; display: grid; place-items: center; color: var(--text-dim); }
</style>
