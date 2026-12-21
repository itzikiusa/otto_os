<script lang="ts">
  import { formatDateTime } from '../../lib/intlCache';
  import {onMount} from 'svelte';
  import PageHeader from '../../lib/components/PageHeader.svelte';
  import PageBody from '../../lib/components/PageBody.svelte';
  import EmptyState from '../../lib/components/EmptyState.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import {loadErrorText} from '../../lib/loadError';
  import RecapPanel from './RecapPanel.svelte';
  import type {Review} from './recap-review';
  // Review notes live only for this page, including while switching modes.
  const reviews = new Map<string, Review>();
  import RecapSettingsModal from './RecapSettingsModal.svelte';
  import {recapRequest} from './recap-client';
  import {auth} from '../../lib/stores/auth.svelte';
  import {router} from '../../lib/router.svelte';
  import type {RecapMetadata} from '../../lib/api/room-recap-types';
  let transcriptOnly = $state(!!(navigator as Navigator & {connection?: {saveData?: boolean}}).connection?.saveData);
  let archives = $state.raw<RecapMetadata[]>([]), selected = $state(''), loading = $state(true), error = $state(''), settings = $state(false);
  onMount(() => { void load(); });
  async function load() { loading = true; error = ''; try { archives = await recapRequest<RecapMetadata[]>('/room-recaps'); if (!archives.some(a => a.id === selected)) selected = archives[0]?.id ?? ''; } catch (e) { error = loadErrorText(e); } finally { loading = false; } }
</script>
<div class="recaps-page"><PageHeader title="Room recaps" subtitle="Your local archives" crumbs={[{label: 'Rooms', onclick: () => router.go('rooms')}]}>
  {#snippet actions()}{#if auth.isRoot}<button class="btn small" onclick={() => settings = true}>Local engines…</button>{/if}<button class="btn small" disabled={loading} onclick={load}>{loading ? 'Refreshing…' : 'Refresh'}</button>{/snippet}
</PageHeader><PageBody>
  <!-- The skeleton shows only before the first archives arrive: a Refresh keeps the panel mounted. -->
  <LoadState what="room recaps" variant="page" {loading} {error} empty={!archives.length} onretry={load}>
  {#snippet emptyView()}<EmptyState variant="page" icon="people" title="No room recaps yet" body="Prepare a recap from a room, ask everyone for consent, then start capture. Archives remain here after a room ends." />{/snippet}
  <label>Archive <select bind:value={selected}>{#each archives as archive}<option value={archive.id}>{archive.session_title} · {formatDateTime(archive.created_at)}</option>{/each}</select></label><label class="mode"><input type="checkbox" bind:checked={transcriptOnly} /> Transcript only · reduce bandwidth</label>{#key selected + String(transcriptOnly)}<RecapPanel {reviews} recapId={selected} {transcriptOnly} />{/key}
  </LoadState>
</PageBody></div>
{#if settings}<RecapSettingsModal onclose={() => settings = false} />{/if}
<style>.mode {display:flex;align-items:center;}.recaps-page { display: flex; flex-direction: column; height: 100%; min-width: 0; } label { display: grid; gap: 8px; margin-block-end: 16px; } select { max-width: 100%; }</style>
