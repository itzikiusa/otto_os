<script lang="ts">
  import type { RoomSnapshot, RoomAction, RoomSubscriptionTier } from '../../lib/api/room-types';
  import RoomAnnotations from './RoomAnnotations.svelte';
  import { announceShown } from '../../lib/announce.svelte';
  import { reconcilePin } from './room-state';
  import { viewport } from '../../lib/stores/viewport.svelte';
  let { room, streams, connected = true, send, onSubscriptions }: {room: RoomSnapshot; streams: ReadonlyMap<string, MediaStream>; connected?: boolean; send: (action: RoomAction) => boolean; onSubscriptions: (subscriptions: {sourceId: string; generation: number; tier: RoomSubscriptionTier}[]) => void} = $props();
  let pin = $state<string | null>(null), hidden = $state(document.hidden);
  const sources = $derived(room.presentations ?? []);
  const narrowPinned = $derived(viewport.isPhone && !!pin);
  const membersById = $derived.by(() => {
    const map = new Map<string, string>();
    for (const m of room.members ?? []) map.set(m.id, m.name);
    return map;
  });
  $effect(() => { pin = reconcilePin(pin, sources.map(s => s.id)); });
  $effect(() => { const listener = () => hidden = document.hidden; document.addEventListener('visibilitychange', listener); return () => document.removeEventListener('visibilitychange', listener); });
  // Only push subscription updates when the effective subscription set changes
  // (unrelated room snapshots like chat or annotations stay silent). Reset on
  // disconnect so reconnecting replays subscription demand.
  let lastSubsKey = '';
  $effect(() => {
    if (!connected) { lastSubsKey = ''; return; }
    const next = sources.map(source => ({sourceId: source.id, generation: source.generation, tier: (hidden || (narrowPinned && source.id !== pin) ? 'hidden' : pin ? source.id === pin ? 'full' : 'preview' : 'grid') as RoomSubscriptionTier}));
    const key = next.map(s => `${s.sourceId}:${s.generation}:${s.tier}`).join('|');
    if (key === lastSubsKey) return;
    lastSubsKey = key;
    onSubscriptions(next);
  });
  function streamVideo(node: HTMLVideoElement, stream: MediaStream | undefined) {
    function set(value: MediaStream | undefined) { node.srcObject = value ?? null; if (value) void node.play().catch(() => {}); }
    set(stream); return {update: set, destroy() { node.pause(); node.srcObject = null; }};
  }
</script>
{#if sources.length}<section aria-label="Shared screens">
  <header><h2>Shared screens</h2><span>Your layout is private</span>{#if pin}<button class="btn small" onclick={() => pin = null}>Show grid</button>{/if}</header>
  <div class="sources" class:pinned={!!pin}>{#each sources as source (source.id)}
    {@const presenterName = membersById.get(source.member_id)}
    <article class:focused={pin === source.id}>
      <div class="source-head"><strong>{presenterName ?? 'Participant'} · {source.title}</strong><button class="btn small pin" aria-pressed={pin === source.id} aria-label={`Pin ${presenterName ?? 'participant'}’s screen`} title={pin === source.id ? 'Unpin this screen' : 'Pin this screen'} onclick={() => pin = pin === source.id ? null : source.id}>Pin</button>
        {#if source.frozen_by_host}<span>Frozen by host</span>{/if}
        {#if room.member_id === room.host_member_id && room.member_id !== source.member_id}
          <button class="btn small" disabled={!connected} aria-pressed={!!source.frozen_by_host} onclick={() => send({type:'freeze_present', source_id:source.id, generation:source.generation, frozen:!source.frozen_by_host})}>{source.frozen_by_host ? 'Release freeze' : 'Freeze frame'}</button>
        {/if}
        {#if room.member_id === room.host_member_id || room.member_id === source.member_id}<button class="btn small" onclick={() => send({type: 'stop_present', source_id: source.id})}>Stop</button>{/if}
      </div>
      <div class="source-body">
        {#if narrowPinned && source.id !== pin}
          <div class="video-stage"><p>Hidden while another screen is pinned.</p></div>
        {:else if streams.has(source.id)}
          {#if !pin || pin === source.id}<RoomAnnotations {room} {source} {send}>
            <video use:streamVideo={streams.get(source.id)} muted autoplay playsinline aria-label={`${presenterName ?? 'Participant'}’s shared screen`}></video>
          </RoomAnnotations>
          {:else}<div class="video-stage"><video use:streamVideo={streams.get(source.id)} muted autoplay playsinline aria-label={`${presenterName ?? 'Participant'}’s shared screen`}></video></div>{/if}
        {:else}<div class="video-stage"><p use:announceShown={`Waiting for ${presenterName ?? 'the presenter'}’s screen…`}>Waiting for {presenterName ?? 'the presenter'}’s screen…</p></div>{/if}
      </div>
    </article>
  {/each}</div>
</section>{/if}
<style>
  section { padding: 12px; border-bottom: 1px solid var(--border); max-height: 60%; overflow: auto; }
  header, .source-head { display: flex; flex-wrap: wrap; align-items: center; gap: 8px; } header { margin-block-end: 8px; }
  h2 { font-size: var(--fs-m); margin: 0; } header span { color: var(--text-dim); font-size: var(--fs-s); margin-inline-end: auto; }
  .sources { display: grid; grid-template-columns: repeat(2, minmax(0, 1fr)); gap: 8px; } .sources.pinned { grid-template-columns: repeat(3, minmax(0, 1fr)); }
  article { min-width: 0; border: 1px solid var(--border); border-radius: var(--radius-m); overflow: hidden; background: var(--surface); }
  .focused { grid-column: 1 / -1; order: -1; } .source-head { padding: 8px; } strong { flex: 1; min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; font-size: var(--fs-s); }
  .video-stage { position: relative; aspect-ratio: 16/9; min-height: 120px; } video { width: 100%; height: 100%; object-fit: contain; display: block; } p { padding: 16px; color: var(--text-dim); }
  /* Pinned is a toggle state (aria-pressed), shown with the selection tint. */
  .pin[aria-pressed='true'] { background: var(--accent-soft); color: var(--accent-text); }
  @media (max-width: 640px) { .sources, .sources.pinned { grid-template-columns: minmax(0, 1fr); } .pinned article:not(.focused) .source-body { display: none; } }
</style>
