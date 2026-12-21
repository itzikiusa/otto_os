<script lang="ts">
  import { onMount, untrack } from 'svelte';
  import type { RoomSnapshot, RoomAction, RoomEvent } from '../../lib/api/room-types';
  import { RoomMediaClient, type RoomMediaState } from './room-media';
  import LocalMicTest from './LocalMicTest.svelte';
  import PresentationPreview from './PresentationPreview.svelte';
  import RoomScreens from './RoomScreens.svelte';
  import { announce } from '../../lib/announce.svelte';
  let {room, send, connected}: {room: RoomSnapshot; send: (action: RoomAction) => boolean; connected: boolean} = $props();
  let media = $state<RoomMediaClient | null>(null);
  let mediaState = $state<RoomMediaState>({audioJoined: false, muted: true, presenting: false, error: null, connection: 'idle', relayConfigured: false});
  let streams = $state<ReadonlyMap<string, MediaStream>>(new Map());
  let busy = $state(false), localError = $state(''), devices = $state<MediaDeviceInfo[]>([]), microphone = $state('');
  const host = $derived(room.members?.find(m => m.id === room.host_member_id));
  const viewers = $derived(room.members?.filter(m => m.id !== room.member_id && m.connected && m.admission === 'admitted').length ?? 0);
  const self = $derived(room.members?.find(m => m.id === room.member_id));
  // a11y-6-01: announced at the edge; the visible lines are inserted with their text.
  const mediaError = $derived(localError || mediaState.error || '');
  const mediaConnecting = $derived(mediaState.connection === 'connecting');
  $effect(() => { if (mediaError) announce(mediaError, { assertive: true }); });
  $effect(() => { if (mediaConnecting) announce('Connecting voice and screens…'); });
  onMount(() => {
    media = new RoomMediaClient({memberId: room.member_id, send, onState: value => mediaState = value, onStreams: value => streams = value});
    return () => media?.dispose();
  });
  // Tracks only the media client and `connected`: every snapshot already reaches
  // the client through handleEvent, and annotation/chat traffic re-creates `room`
  // without touching media state, so tracking it rebuilt the audio mix per event.
  $effect(() => { const client = media; if (!client) return; if (connected) untrack(() => client.update(room)); else client.disconnect(); });
  export function handleEvent(event: RoomEvent) { if (event.type === 'snapshot') media?.update(event.room); media?.handleEvent(event); }
  export function getRecapAudioSources() { return media?.getRecapAudioSources() ?? new Map(); }
  export function getPresentationStreams() { return streams; }
  async function act(action: () => Promise<void>) {
    busy = true; localError = '';
    try { await action(); } catch (e) { localError = e instanceof Error ? e.message : 'Media couldn’t start. Session and chat remain available.'; }
    finally { busy = false; }
  }
  async function unmute() {
    await media?.unmute(microphone || undefined);
    devices = (await navigator.mediaDevices?.enumerateDevices() ?? []).filter(d => d.kind === 'audioinput');
  }
  function onMicrophoneChange() {
    if (!mediaState.muted && connected && !busy && !self?.room_muted) void act(unmute);
  }
</script>
<div class="media-controls" aria-label="Room voice and screens">
  <div class="controls">
    {#if mediaState.audioJoined}
      <span>{self?.room_muted ? 'Muted by host' : self?.microphone_error ? 'Microphone unavailable' : mediaState.muted ? 'Microphone off' : 'Microphone on'}</span>
      <button class="btn small" disabled={!connected || busy || self?.room_muted} onclick={() => mediaState.muted ? act(unmute) : media?.mute()}>{mediaState.muted ? 'Turn microphone on' : 'Mute microphone'}</button>
      <button class="btn small" onclick={() => media?.leaveAudio()}>Leave audio</button>
      {#if devices.length > 1}<label>Microphone <select bind:value={microphone} onchange={onMicrophoneChange}><option value="">System default</option>{#each devices as device}<option value={device.deviceId}>{device.label || 'Microphone'}</option>{/each}</select></label>{/if}
    {:else}<button class="btn small" disabled={!connected || busy} onclick={() => act(async () => { await media?.joinAudio(); })}>Join audio</button><LocalMicTest />{/if}
    {#if connected && host?.connected && (room.member_id === room.host_member_id || self?.presenter_allowed)}
      {#key [room.room_id, self?.generation, host.id, host.generation].join('/')}
        <PresentationPreview hostFreeze={room.presentations?.some(p => p.member_id === room.member_id && p.frozen_by_host)} {viewers} presenting={mediaState.presenting} stop={() => media?.stopPresentation()} publish={async stream => {await media?.startPresentation(stream);}} />
      {/key}
    {:else}<button class="btn small" disabled={!connected || self?.presenter_requested} onclick={() => send({type: 'request_present'})}>{self?.presenter_requested ? 'Presentation requested' : 'Request to present'}</button>{/if}
    {#if room.member_id === room.host_member_id}<button class="btn small" onclick={() => send({type: 'annotations_enabled', enabled: room.annotations_enabled === false})}>{room.annotations_enabled === false ? 'Allow annotations' : 'Disable annotations'}</button>{/if}
  </div>
  <p>Chat · {connected ? 'connected' : 'reconnecting'}　 Audio · {!connected ? 'paused' : !mediaState.audioJoined ? 'join to resume' : mediaState.audioProgress ?? 'connecting'}　 Video · {!connected ? 'paused' : !room.presentations?.length ? 'off' : streams.size ? `${streams.size} of ${room.presentations.length} ready` : mediaState.connection === 'failed' ? 'interrupted' : 'waiting for frames'}</p>
  {#if !mediaState.relayConfigured}<p>A media relay is not configured. Voice and screen sharing may not connect across networks. Session and chat remain available.</p>{/if}
  {#if mediaError}<p class="alert-text">{mediaError}</p>{/if}
</div>
<RoomScreens {room} {streams} {connected} {send} onSubscriptions={subscriptions => media?.setSubscriptions(subscriptions)} />
<style>
  .media-controls { max-height:35%; overflow:auto; padding: 8px 12px; border-bottom: 1px solid var(--border); background: var(--surface); }
  .controls { display: flex; align-items: center; flex-wrap: wrap; gap: 8px; }
  p { margin-block: 8px 0; font-size: var(--fs-s); color: var(--text-dim); line-height: 1.4; } .alert-text { color: var(--danger); }
  label { display: flex; gap: 8px; align-items: center; } span, label { font-size: var(--fs-s); }
</style>
