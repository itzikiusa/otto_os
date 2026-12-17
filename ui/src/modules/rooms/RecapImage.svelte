<script lang="ts">
  import {onDestroy, untrack} from 'svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import {loadErrorText} from '../../lib/loadError';
  import {recapBlob} from './recap-client';
  let {recapId, imageId, title}: {recapId: string; imageId: string; title: string} = $props();
  let url = $state(''), busy = $state(false), error = $state('');
  let live = true;
  let loadGen = 0;
  let loadAbort: AbortController | null = null;
  let lastKey = untrack(() => `${recapId}\0${imageId}`);

  function revokeUrl(): void {
    if (url) {
      URL.revokeObjectURL(url);
      url = '';
    }
  }

  $effect(() => {
    const key = `${recapId}\0${imageId}`;
    if (key === lastKey) return;
    lastKey = key;
    loadGen++;
    loadAbort?.abort();
    loadAbort = null;
    untrack(() => revokeUrl());
    busy = false;
    error = '';
  });

  onDestroy(() => {
    live = false;
    loadGen++;
    loadAbort?.abort();
    loadAbort = null;
    revokeUrl();
  });

  // A failure stays on screen (LoadState's alert + Retry) until a retry answers,
  // so the focused Retry is not unmounted while the sample loads again.
  async function load() {
    const hasGen = typeof loadGen === 'number';
    const gen = hasGen ? ++loadGen : 0;
    const rid = recapId;
    const iid = imageId;
    const hasAbort = typeof loadAbort !== 'undefined';
    if (hasAbort) loadAbort?.abort();
    const ac = typeof AbortController !== 'undefined' ? new AbortController() : null;
    if (hasAbort) loadAbort = ac;
    busy = true;
    try {
      const blob = await recapBlob(`/room-recaps/${encodeURIComponent(rid)}/images/${encodeURIComponent(iid)}`, ac?.signal);
      const nextUrl = URL.createObjectURL(blob);
      if (!live || (hasGen && gen !== loadGen) || ac?.signal.aborted || recapId !== rid || imageId !== iid) {
        URL.revokeObjectURL?.(nextUrl);
        return;
      }
      if (typeof revokeUrl === 'function') revokeUrl();
      url = nextUrl;
      error = '';
    } catch (e) {
      if (!live || (hasGen && gen !== loadGen) || ac?.signal.aborted) return;
      error = loadErrorText(e);
    } finally {
      if (!hasGen || gen === loadGen) {
        busy = false;
        if (hasAbort && loadAbort === ac) loadAbort = null;
      }
    }
  }
</script>
{#if url}<img src={url} alt={`Recorded sample: ${title}`} />
{:else if error}<LoadState what="this screen sample" variant="compact" loading={busy} {error} empty onretry={load} />
{:else}<button class="btn small" disabled={busy} onclick={load}>{busy ? 'Loading sample…' : 'Show screen sample'}</button>{/if}
<style>img { display: block; max-width: 100%; max-height: 420px; object-fit: contain; }</style>
