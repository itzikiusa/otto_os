<script lang="ts">
  import { onDestroy, onMount } from 'svelte';
  import { announceShown } from '../../lib/announce.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import Modal from '../../lib/components/Modal.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import SavedElsewhere from '../../lib/components/SavedElsewhere.svelte';
  import { loadErrorText } from '../../lib/loadError';
  import { api } from '../../lib/api/client';
  import { router } from '../../lib/router.svelte';
  import { useResourceSync } from '../../lib/resourceSync.svelte';
  import type { RoomConnectionCheck, RoomSettings, RoomSettingsUpdate } from '../../lib/api/room-types';
  import { connectionVerdict, reachLine, type ConnectionVerdict } from './room-reach';
  let {onclose}: {onclose: () => void} = $props();
  let loading = $state(true), busy = $state(false), error = $state(''), loaded = $state(false), loadError = $state('');
  let origin = $state(''), stun = $state(''), turn = $state(''), secret = $state(''), configured = $state(false), relayOnly = $state(false), clearSecret = $state(false);
  // The saved version the form was filled from, and one saved in another window under unsaved edits.
  let saved: RoomSettings | null = $state.raw(null);
  let newer: RoomSettings | null = $state.raw(null);
  let owed = false;
  let loadSeq = 0;
  let loadAbort: AbortController | null = null;
  /** What the last check found, for the saved version it was made with. */
  let checked = $state.raw<{of: RoomSettings | null; verdict: ConnectionVerdict; addresses: RoomConnectionCheck['addresses']} | null>(null);
  let checking = $state(false), checkError = $state('');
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
  const dirty = $derived(!!saved && (!sameAs(saved) || !!secret || clearSecret));
  const result = $derived(checked && checked.of === saved ? checked : null);
  /** Ask this window's own browser engine which ways lead out, with the saved servers. */
  async function check() {
    if (checking) return;
    checking = true; checkError = ''; checked = null;
    const of = saved;
    try {
      const c = await api.get<RoomConnectionCheck>('/room-settings/check');
      if (typeof RTCPeerConnection === 'undefined') { checkError = 'This window can’t use voice or screens. Check in the Otto app or in another browser.'; return; }
      // Loaded on use: the Rooms page must not carry the call code.
      const { findRoutes } = await import('./room-media');
      const found = await findRoutes({iceServers: c.ice_servers, iceTransportPolicy: c.relay_only ? 'relay' : 'all'});
      const lookup = c.ice_servers.some(s => s.urls.some(url => url.startsWith('stun')));
      checked = {of, addresses: c.addresses, verdict: connectionVerdict({reaches: c.addresses.map(a => a.reach), lookup, relayConfigured: c.relay_configured, relayWithoutSecret: !c.relay_configured && !!of?.turn_urls.length, relayOnly: c.relay_only, ...found})};
    } catch (e) { checkError = `Couldn’t check the connection. ${loadErrorText(e)}`; }
    finally { checking = false; }
  }
  function makeReachable() {
    onclose();
    router.go('settings/daemon');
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
    <section class="check-now" aria-label="Connection check">
      <div class="check-row">
        <p>See who can open your invitations, and whether voice and screens will work.</p>
        <button class="btn" disabled={checking || dirty || busy} onclick={check}>{checking ? 'Checking…' : 'Check connection'}</button>
      </div>
      {#if dirty}<p>Save your changes first. The check uses the saved settings.</p>{/if}
      {#if checkError}<p class="form-error" use:announceShown={{ text: checkError, assertive: true }}>{checkError}</p>{/if}
      {#if result}
        {@const onlyHere = result.addresses.every(a => a.reach === 'this_mac')}
        <ul use:announceShown={`${result.addresses.map(a => reachLine(a.reach)).join(' ')} ${result.verdict.text}`}>
          <li class={onlyHere ? 'bad' : 'good'}><Icon name={onlyHere ? 'warning' : 'check'} size={14} />
            <div><strong>Invitations</strong>
              {#if result.addresses.length > 1}<span>For each invitation you choose one of these:</span>{/if}
              {#each result.addresses as address (address.reach)}<span>{reachLine(address.reach)}</span>
                {#if address.reach !== 'this_mac'}<bdi class="mono" dir="ltr">{address.origin}</bdi>{/if}{/each}
              {#if onlyHere}<button class="btn small" onclick={makeReachable}>Make it reachable…</button>{/if}</div></li>
          <li class={result.verdict.tone}><Icon name={result.verdict.tone === 'good' ? 'check' : 'warning'} size={14} />
            <div><strong>Voice and screens</strong><span>{result.verdict.text}</span></div></li>
        </ul>
      {/if}
    </section>
    <div class="fields">
      <label>Address for invitations <input class="input mono" dir="ltr" type="url" bind:value={origin} placeholder="https://otto.example.com" aria-describedby="room-address-help" /></label>
      <p id="room-address-help">Leave this empty to use this Mac’s address on the local network, or its Tailscale address when you choose that for an invitation. Fill it in only if you gave Otto a public web address.</p>
      <details>
        <summary>Advanced</summary>
        <div class="fields">
          <p>Voice and screens go straight from one computer to the other when they can. Some networks block that. A relay server then passes them on.</p>
          <label>STUN servers, one per line <textarea class="input mono grow" style:--min-rows={3} dir="ltr" spellcheck="false" bind:value={stun} placeholder="stun:stun.example.com:3478"></textarea></label>
          <label>TURN servers (relay), one per line <textarea class="input mono grow" style:--min-rows={3} dir="ltr" spellcheck="false" bind:value={turn} placeholder="turns:turn.example.com:5349"></textarea></label>
          <label>TURN shared secret <input class="input" type="password" bind:value={secret} autocomplete="new-password" placeholder={configured ? 'Saved in Keychain — leave empty to keep' : 'Not configured'} disabled={clearSecret} /></label>
          {#if configured}<label class="check"><input type="checkbox" bind:checked={clearSecret} /> Remove the saved TURN secret</label>{/if}
          <label class="check"><input type="checkbox" bind:checked={relayOnly} /> Send voice and screens only through the relay server</label>
          <p>The secret stays in this Mac’s Keychain. Guests get a password that works for a short time.</p>
        </div>
      </details>
    </div>
  {/if}
  {#if error}<p class="form-error" use:announceShown={{ text: error, assertive: true }}>{error}</p>{/if}
  {#snippet footer()}<button class="btn" onclick={onclose} disabled={busy}>Cancel</button><button class="btn primary" disabled={!loaded || loading || busy} onclick={save}>{busy ? 'Saving…' : 'Save settings'}</button>{/snippet}
</Modal>
<style>
  p { line-height: 1.5; color: var(--text-dim); } .fields, label { display: grid; gap: 8px; } .fields { gap: 16px; } label { font-size: var(--fs-s); } input, textarea { width: 100%; } .check { display: flex; align-items: center; gap: 8px; } .check input { width: auto; } .form-error { color: var(--danger); }
  p { margin: 0; font-size: var(--fs-s); }
  .check-now { display: grid; gap: 12px; margin-block-end: 16px; padding: 12px; border: 1px solid var(--border); border-radius: var(--radius-m); background: var(--surface); }
  .check-row { display: flex; align-items: center; justify-content: space-between; gap: 12px; flex-wrap: wrap; } .check-row p { flex: 1 1 220px; }
  ul { display: grid; gap: 12px; margin: 0; padding: 0; list-style: none; } li { display: flex; gap: 8px; line-height: 1.45; font-size: var(--fs-s); }
  li div { display: grid; gap: 4px; justify-items: start; min-width: 0; } bdi { color: var(--text-dim); overflow-wrap: anywhere; }
  li.good > :global(svg) { color: var(--success); } li.partly > :global(svg) { color: var(--warning); } li.bad > :global(svg) { color: var(--danger); }
  summary { cursor: pointer; font-size: var(--fs-s); font-weight: 500; } details .fields { margin-block-start: 12px; }
</style>
