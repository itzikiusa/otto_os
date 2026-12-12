<script lang="ts">
  import RoomSettingsModal from './RoomSettingsModal.svelte';
  import { announceShown } from '../../lib/announce.svelte';
  import { onMount } from 'svelte';
  import PageHeader from '../../lib/components/PageHeader.svelte';
  import PageBody from '../../lib/components/PageBody.svelte';
  import EmptyState from '../../lib/components/EmptyState.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import {loadErrorText} from '../../lib/loadError';
  import Modal from '../../lib/components/Modal.svelte';
  import { auth } from '../../lib/stores/auth.svelte';
  import { api } from '../../lib/api/client';
  import { confirmer } from '../../lib/confirm.svelte';
  import { toasts } from '../../lib/toast.svelte';
  import { router } from '../../lib/router.svelte';
  import { registry } from '../../lib/commands.svelte';
  import { parseRoomInvite } from './room-state';
  import { recallRoom } from './room-access';
  import { openHostedRoom } from './room-window';
  import StartRoomModal from './StartRoomModal.svelte';
  import { ws } from '../../lib/stores/workspace.svelte';
  import type { RoomSnapshot } from '../../lib/api/room-types';
  let settingsOpen = $state(false);
  let rooms = $state<RoomSnapshot[]>([]);
  let loading = $state(true), error = $state(''), joinOpen = $state(false), link = $state(''), joinError = $state('');
  let opening = $state(''), joining = $state(false);
  /** Opening the room's window is an action: its failure is a toast whose
   *  action tries again (the room list itself stays as loaded). */
  async function openRoom(id: string) {
    opening = id;
    try { await openHostedRoom(id); }
    catch (e) { toasts.push('error', 'Couldn’t open the room', loadErrorText(e), 12000, {action: {label: 'Open again', run: () => openRoom(id)}}); }
    finally { opening = ''; }
  }
  onMount(() => { void load(); });
  /** Start a room on a running session: pick one (up to 8, newest first). */
  let startFor = $state('');
  async function startRoom() {
    const live = ws.sessions.filter((s) => s.status !== 'exited').slice(0, 8);
    if (!live.length) { toasts.info('No running session', 'Start a session in Agents, then start a room on it.'); router.go('agents'); return; }
    if (live.length === 1) { startFor = live[0].id; return; }
    const { value } = await confirmer.choose('Which session do you want to share?', { title: 'Start a room', options: live.map((s) => ({ label: s.title, value: s.id })) });
    if (value) startFor = value;
  }
  // ⌘K verbs while the lobby is open.
  $effect(() =>
    registry.register('rooms', [
      { id: 'rooms.join', title: 'Join room…', group: 'Rooms', keywords: 'invite link connect session room', run: () => (joinOpen = true) },
      { id: 'rooms.recaps', title: 'Open recap archives', group: 'Rooms', keywords: 'room recap summary history', run: () => router.go('rooms/recaps') },
      ...(auth.isRoot ? [{ id: 'rooms.settings', title: 'Room connection settings…', group: 'Rooms', keywords: 'relay host server', run: () => (settingsOpen = true) }] : []),
      ...rooms.filter((r) => recallRoom(r.room_id)).map((r) => ({
        id: `rooms.open.${r.room_id}`, title: `Open room ${r.session_title ?? 'Session room'}`, group: 'Rooms', keywords: 'room session', run: () => void openRoom(r.room_id),
      })),
    ]),
  );
  async function load() {
    loading = true; error = '';
    try { rooms = await api.get<RoomSnapshot[]>('/rooms'); }
    catch (e) { error = loadErrorText(e); }
    finally { loading = false; }
  }
  async function join() {
    joinError = ''; joining = true;
    try {
      const invitation = parseRoomInvite(link);
      if (!await confirmer.ask(`Connect to ${invitation.origin}? Your display name and room activity will be shared with this host and admitted participants.`, {title: 'Join room', confirmLabel: 'Join'})) return;
      if ('__TAURI_INTERNALS__' in window) {
        const { invoke } = await import('@tauri-apps/api/core');
        const opened = await invoke<string>('open_room_window', {url: invitation.url});
        joinOpen = false; link = '';
        // A host on this network serves a self-signed certificate the native
        // window cannot accept, so the room opens in the default browser.
        if (opened === 'browser') toasts.push('info', 'Room opened in your browser', 'This host is on your local network. If the browser warns about its certificate, confirm the address matches and continue.', 12000);
      } else { window.location.assign(invitation.url); }
    } catch (e) { joinError = loadErrorText(e) || 'Couldn’t open this room. Try again.'; }
    finally { joining = false; }
  }
</script>
<div class="rooms-page">
  <PageHeader title="Rooms" subtitle="Work together in a session">
    {#snippet actions()}<button class="btn small" onclick={() => router.go('rooms/recaps')}>Recap archives</button>{#if auth.isRoot}<button class="btn small" onclick={() => settingsOpen = true}>Connection settings…</button>{/if}<button class="btn small primary" onclick={() => joinOpen = true}>Join room…</button>{/snippet}
  </PageHeader>
  <PageBody>
    <LoadState what="rooms" variant="page" {loading} {error} empty={!rooms.length} onretry={load}>
    {#snippet emptyView()}<EmptyState variant="page" icon="people" title="Bring someone into your session" body="Share a running session. You control admission and terminal access." actionLabel="Start a room" onaction={() => void startRoom()} />{/snippet}
    <div class="room-list">{#each rooms as room (room.room_id)}
      <article><h2>{room.session_title ?? 'Session room'}</h2><p>{room.members?.filter(m => m.admission === 'admitted').length ?? 1} of 4 people</p>
        {#if recallRoom(room.room_id)}<button class="btn" disabled={!!opening} onclick={() => openRoom(room.room_id)}>{opening === room.room_id ? 'Opening…' : 'Open room'}</button>
        {:else}<p>Its window is where you started the room.</p>{#if room.session_id}<button class="btn" onclick={() => ws.navigateToSession(room.session_id ?? '')}>Open session</button>{/if}{/if}
      </article>
    {/each}</div>
    </LoadState>
  </PageBody>
</div>
{#if startFor}<StartRoomModal sessionId={startFor} onclose={() => { startFor = ''; void load(); }} />{/if}
{#if settingsOpen}<RoomSettingsModal onclose={() => settingsOpen = false} />{/if}
{#if joinOpen}<Modal title="Join a room" onclose={() => joinOpen = false}>
  <label>Invitation link <input dir="ltr" type="url" bind:value={link} oninput={() => joinError = ''} placeholder="https://host/#/room/…" autocomplete="off" spellcheck="false" /></label>
  <p>You will see the destination before connecting.</p>
  {#if joinError}<p class="form-error" use:announceShown={{ text: joinError, assertive: true }}>{joinError}</p>{/if}
  {#snippet footer()}<button class="btn" onclick={() => joinOpen = false}>Cancel</button><button class="btn primary" disabled={!link.trim() || joining} onclick={join}>{joining ? 'Joining…' : 'Continue'}</button>{/snippet}
</Modal>{/if}
<style>
  .rooms-page { display: flex; flex-direction: column; height: 100%; min-width: 0; }
  label { display: grid; gap: 8px; } input { width: 100%; }
  .room-list { display: grid; gap: 12px; grid-template-columns: repeat(auto-fit, minmax(min(280px, 100%), 1fr)); }
  article { border: 1px solid var(--border); border-radius: var(--radius-m); padding: 16px; background: var(--surface); }
  h2 { font-size: var(--fs-l); margin: 0; } p { color: var(--text-dim); line-height: 1.5; }
  .form-error { color: var(--danger); }
</style>
