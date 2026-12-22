<script lang="ts">
  import { formatDateTime } from '../../lib/intlCache';
  import {onDestroy, onMount} from 'svelte';
  import PageHeader from '../../lib/components/PageHeader.svelte';
  import PageBody from '../../lib/components/PageBody.svelte';
  import EmptyState from '../../lib/components/EmptyState.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import {loadErrorText} from '../../lib/loadError';
  import RecapPanel from './RecapPanel.svelte';
  import RecapSettingsModal from './RecapSettingsModal.svelte';
  import {recapRequest} from './recap-client';
  import {auth} from '../../lib/stores/auth.svelte';
  import {router} from '../../lib/router.svelte';
  import {useResourceSync} from '../../lib/resourceSync.svelte';
  import type {RecapMetadata} from '../../lib/api/room-recap-types';
  let archives = $state.raw<RecapMetadata[]>([]), selected = $state(''), loading = $state(true), error = $state(''), settings = $state(false);
  let loadSeq = 0, destroyed = false;
  onDestroy(() => { destroyed = true; ++loadSeq; });
  onMount(() => { void load(); });
  function show(next: RecapMetadata[]) { archives = next; if (!next.some(a => a.id === selected)) selected = next[0]?.id ?? ''; }
  async function load() {
    const seq = ++loadSeq;
    loading = true; error = '';
    try { const next = await recapRequest<RecapMetadata[]>('/room-recaps'); if (!destroyed && seq === loadSeq) show(next); }
    catch (e) { if (!destroyed && seq === loadSeq) error = loadErrorText(e); }
    finally { if (!destroyed && seq === loadSeq) loading = false; }
  }
  /** A recap captured, finished or deleted elsewhere: read again behind the
   *  list. A failure keeps what is shown. (The open recap polls itself.) */
  async function refresh(): Promise<boolean | void> {
    const seq = ++loadSeq;
    try {
      const next = await recapRequest<RecapMetadata[]>('/room-recaps');
      if (destroyed || seq !== loadSeq) return;
      show(next); error = ''; loading = false;
    } catch (e) {
      if (destroyed || seq !== loadSeq) return;
      if (loading) { loading = false; error = loadErrorText(e); }
      return false;
    }
  }
  useResourceSync({ kinds: ['room_recap'], refetch: refresh });
</script>
<div class="recaps-page"><PageHeader title="Room recaps" subtitle="Your local archives" crumbs={[{label: 'Rooms', onclick: () => router.go('rooms')}]}>
  {#snippet actions()}{#if auth.isRoot}<button class="btn small" onclick={() => settings = true}>Local engines…</button>{/if}<button class="btn small" disabled={loading} onclick={load}>{loading ? 'Refreshing…' : 'Refresh'}</button>{/snippet}
</PageHeader><PageBody>
  <!-- The skeleton shows only before the first archives arrive: a Refresh keeps the panel mounted. -->
  <LoadState what="room recaps" variant="page" {loading} {error} empty={!archives.length} onretry={load}>
  {#snippet emptyView()}<EmptyState variant="page" icon="people" title="No room recaps yet" body="Prepare a recap from a room, ask everyone for consent, then start capture. Archives remain here after a room ends." />{/snippet}
  <label>Archive <select class="input" bind:value={selected}>{#each archives as archive}<option value={archive.id}>{archive.session_title} · {formatDateTime(archive.created_at)}</option>{/each}</select></label>{#key selected}<RecapPanel recapId={selected} />{/key}
  </LoadState>
</PageBody></div>
{#if settings}<RecapSettingsModal onclose={() => settings = false} />{/if}
<style>.recaps-page { display: flex; flex-direction: column; height: 100%; min-width: 0; } label { display: grid; gap: 8px; margin-block-end: 16px; } select { max-width: 100%; }</style>
