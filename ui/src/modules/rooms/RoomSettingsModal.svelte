<script lang="ts">
  import { onDestroy, onMount } from 'svelte';
  import { announceShown } from '../../lib/announce.svelte';
  import Modal from '../../lib/components/Modal.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import SavedElsewhere from '../../lib/components/SavedElsewhere.svelte';
  import { loadErrorText } from '../../lib/loadError';
  import { api } from '../../lib/api/client';
  import { useResourceSync } from '../../lib/resourceSync.svelte';
  import type { RoomSettings, RoomSettingsUpdate } from '../../lib/api/room-types';
  let {onclose}: {onclose: () => void} = $props();
  let loading = $state(true), busy = $state(false), error = $state(''), loaded = $state(false), loadError = $state('');
  let origin = $state(''), stun = $state(''), turn = $state(''), secret = $state(''), configured = $state(false), relayOnly = $state(false), clearSecret = $state(false);
  // The saved version the form was filled from, and one saved in another window under unsaved edits.
  let saved: RoomSettings | null = null;
  let newer: RoomSettings | null = $state.raw(null);
  let owed = false;
  let loadSeq = 0;
  let loadAbort: AbortController | null = null;
  onMount(() => { void load(); });
  onDestroy(() => {
    loadSeq++;
    loadAbort?.abort();
    loadAbort = null;
  });
  async function load() {
    const seq = ++loadSeq;
    loadAbort?.abort();
    const ac = new AbortController();
    loadAbort = ac;
    loading = true; error = ''; loadError = '';
    try {
      const settings = await api.get<RoomSettings>('/room-settings', ac.signal);
      if (seq !== loadSeq || ac.signal.aborted) return;
      origin = settings.public_origin; stun = settings.stun_urls.join('\n'); turn = settings.turn_urls.join('\n'); configured = settings.turn_secret_configured; relayOnly = settings.relay_only; loaded = true;
      saved = settings; newer = null;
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
  // Another window saved: an untouched form takes it, with no loading state.
  useResourceSync({ kinds: ['room_settings'], ignoreOwn: true, refetch: () => follow() });
  const sameAs = (s: RoomSettings): boolean =>
    origin === s.public_origin && stun === s.stun_urls.join('\n') && turn === s.turn_urls.join('\n') && relayOnly === s.relay_only;
  function show(s: RoomSettings) {
    origin = s.public_origin; stun = s.stun_urls.join('\n'); turn = s.turn_urls.join('\n'); relayOnly = s.relay_only; configured = s.turn_secret_configured;
    secret = ''; clearSecret = false; saved = s; newer = null;
  }
  async function follow(): Promise<void> {
    owed = busy;
    if (busy || !loaded || !saved) return;
    const seq = ++loadSeq;
    try {
      const next = await api.get<RoomSettings>('/room-settings');
      if (seq !== loadSeq) return;
      configured = next.turn_secret_configured;
      if (!secret && !clearSecret && (sameAs(saved) || sameAs(next))) show(next);
      else newer = JSON.stringify(next) === JSON.stringify(saved) ? null : next;
    } catch { /* the form stays; the next change reads it */ }
  }
  async function save() {
    if (busy) return;
    busy = true; error = '';
    const lines = (value: string) => value.split(/\r?\n/).map(v => v.trim()).filter(Boolean);
    const settings: RoomSettingsUpdate = {public_origin: origin.trim(), stun_urls: lines(stun), turn_urls: lines(turn), relay_only: relayOnly};
    if (secret || clearSecret) settings.turn_secret = clearSecret ? '' : secret;
    try { await api.put('/room-settings', settings); secret = ''; onclose(); }
    catch (e) { error = e instanceof TypeError ? loadErrorText(e) : e instanceof Error ? e.message : 'Couldn’t save room settings.'; }
    finally { busy = false; if (owed) void follow(); }
  }
</script>
<Modal title="Room connection settings" width={580} {onclose}>
  {#if !loaded}
    <!-- Never show the form until the saved values arrived: an empty form's Save would overwrite STUN/TURN with blanks. -->
    <LoadState what="room settings" variant="compact" {loading} error={loadError} empty={true} onretry={load} />
  {:else}
    {#if newer}<SavedElsewhere what="The room connection" disabled={busy} onshow={() => { if (newer) show(newer); }} />{/if}
    <p>To invite people on other computers, configure an HTTPS address that reaches this Otto daemon. An address beginning with localhost or 127.0.0.1 only works on this computer.</p>
    <div class="fields">
      <label>Public HTTPS origin <input class="input mono" dir="ltr" type="url" bind:value={origin} placeholder="https://otto.example.com" /></label>
      <label>STUN servers, one per line <textarea class="input mono grow" style:--min-rows={3} dir="ltr" spellcheck="false" bind:value={stun} placeholder="stun:stun.example.com:3478"></textarea></label>
      <label>TURN servers, one per line <textarea class="input mono grow" style:--min-rows={3} dir="ltr" spellcheck="false" bind:value={turn} placeholder="turns:turn.example.com:5349"></textarea></label>
      <label>TURN shared secret <input class="input" type="password" bind:value={secret} autocomplete="new-password" placeholder={configured ? 'Saved in Keychain — leave empty to keep' : 'Not configured'} disabled={clearSecret} /></label>
      {#if configured}<label class="check"><input type="checkbox" bind:checked={clearSecret} /> Remove the saved TURN secret</label>{/if}
      <label class="check"><input type="checkbox" bind:checked={relayOnly} /> Require the TURN relay for voice and screens</label>
    </div>
    <p>TURN helps voice and screen sharing cross different networks. The shared secret stays in the host’s Keychain; guests receive short-lived credentials.</p>
  {/if}
  {#if error}<p class="form-error" use:announceShown={{ text: error, assertive: true }}>{error}</p>{/if}
  {#snippet footer()}<button class="btn" onclick={onclose} disabled={busy}>Cancel</button><button class="btn primary" disabled={!loaded || loading || busy || !origin.trim()} title={loaded && !origin.trim() ? 'Enter the public HTTPS origin first' : undefined} onclick={save}>{busy ? 'Saving…' : 'Save settings'}</button>{/snippet}
</Modal>
<style>
  p { line-height: 1.5; color: var(--text-dim); } .fields, label { display: grid; gap: 8px; } .fields { gap: 16px; } label { font-size: var(--fs-s); } input, textarea { width: 100%; } .check { display: flex; align-items: center; gap: 8px; } .check input { width: auto; } .form-error { color: var(--danger); }
</style>
