<script lang="ts">
  import RoomSettingsModal from './RoomSettingsModal.svelte';
  import { announceShown } from '../../lib/announce.svelte';
  import { onDestroy, onMount, tick } from 'svelte';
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
  import { usePageActive } from '../../lib/pageActive.svelte';
  import { parseRoomInvite } from './room-state';
  import { recallRoom } from './room-access';
  import { openHostedRoom } from './room-window';
  import StartRoomModal from './StartRoomModal.svelte';
  import { ws } from '../../lib/stores/workspace.svelte';
  import { useResourceSync } from '../../lib/resourceSync.svelte';
  import type { RoomSnapshot } from '../../lib/api/room-types';
  let settingsOpen = $state(false);
  const pageActive = usePageActive();
  let rooms = $state.raw<RoomSnapshot[]>([]);
  let loading = $state(true), error = $state(''), joinOpen = $state(false), link = $state(''), joinError = $state('');
  let opening = $state(''), joining = $state(false);
  let loadSeq = 0;
  let destroyed = false;
  onDestroy(() => { destroyed = true; ++loadSeq; });
  /** Opening the room's window is an action: its failure is a toast whose
   *  action tries again (the room list itself stays as loaded). */
  async function openRoom(id: string) {
    if (opening) return;
    const isDestroyed = () => typeof destroyed === 'boolean' && destroyed;
    opening = id;
    try { await openHostedRoom(id); }
    catch (e) { if (!isDestroyed()) toasts.push('error', 'Couldn’t open the room', loadErrorText(e), 12000, {action: {label: 'Open again', run: () => openRoom(id)}}); }
    finally { if (!isDestroyed()) opening = ''; }
  }
  onMount(() => { void load(); });
  /** Start a room on a running session: pick one (up to 8, newest first). */
  let startFor = $state('');
  async function startRoom() {
    const live = ws.sessions.filter((s) => s.status !== 'exited').slice(0, 8);
    if (!live.length) { toasts.info('No running session', 'Start a session in Agents, then start a room on it.'); router.go('agents'); return; }
    if (live.length === 1) { startFor = live[0].id; return; }
    const { value } = await confirmer.choose('Which session do you want to share?', { title: 'Start a room', options: live.map((s) => ({ label: s.title, value: s.id })) });
    if (value && !destroyed) startFor = value;
  }
  // ⌘K verbs while the lobby is open.
  $effect(() => {
    if (!pageActive()) return;
    return registry.register('rooms', [
      { id: 'rooms.join', title: 'Join room…', group: 'Rooms', keywords: 'invite link connect session room', run: () => (joinOpen = true) },
      { id: 'rooms.recaps', title: 'Open recap archives', group: 'Rooms', keywords: 'room recap summary history', run: () => router.go('rooms/recaps') },
      ...(auth.isRoot ? [{ id: 'rooms.settings', title: 'Room connection settings…', group: 'Rooms', keywords: 'relay host server', run: () => (settingsOpen = true) }] : []),
      ...rooms.filter((r) => recallRoom(r.room_id)).map((r) => ({
        id: `rooms.open.${r.room_id}`, title: `Open room ${r.session_title ?? 'Session room'}`, group: 'Rooms', keywords: 'room session', run: () => void openRoom(r.room_id),
      })),
    ]);
  });
  async function load() {
    const seq = ++loadSeq;
    loading = true; error = '';
    try {
      const next = await api.get<RoomSnapshot[]>('/rooms');
      if (destroyed || seq !== loadSeq) return;
      rooms = next;
    }
    catch (e) { if (!destroyed && seq === loadSeq) error = loadErrorText(e); }
    finally { if (!destroyed && seq === loadSeq) loading = false; }
  }
  /** A room started, joined or ended elsewhere: read again behind the list.
   *  A failure keeps the rooms shown; the next cue or a reconnect reads again. */
  async function refresh(): Promise<boolean | void> {
    const seq = ++loadSeq;
    try {
      const next = await api.bg.get<RoomSnapshot[]>('/rooms');
      if (destroyed || seq !== loadSeq) return;
      rooms = next; error = ''; loading = false;
    } catch (e) {
      if (destroyed || seq !== loadSeq) return;
      // It overtook the first load, whose answer is now ignored: say so.
      if (loading) { loading = false; error = loadErrorText(e); }
      return false;
    }
  }
  useResourceSync({ kinds: ['room'], refetch: refresh });
  let review = $state<ReturnType<typeof parseRoomInvite> | null>(null);
  let invitationInput = $state<HTMLInputElement>();
  let hostLine = $state<HTMLParagraphElement>();
  function cancelJoin() {
    joinOpen = false;
    link = joinError = '';
    review = null;
  }
  async function editLink() {
    review = null;
    joinError = '';
    await tick();
    invitationInput?.focus();
  }
  async function reviewLink() {
    joinError = '';
    try {
      review = parseRoomInvite(link);
    } catch (e) {
      joinError = e instanceof TypeError ? 'Paste the complete invitation link, starting with https://.' : loadErrorText(e);
      invitationInput?.focus();
      return;
    }
    await tick();
    hostLine?.focus();
  }
  async function join() {
    const invitation = review;
    if (!invitation || joining) return;
    joinError = ''; joining = true;
    try {
      if ('__OTTO_DESKTOP__' in window) {
        const { invoke } = await import('#desktop/core');
        const opened = await invoke<string>('open_room_window', {url: invitation.url});
        cancelJoin();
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
    {#snippet actions()}<button class="btn small" onclick={() => router.go('rooms/recaps')}>Recap archives</button>{#if auth.isRoot}<button class="btn small" onclick={() => settingsOpen = true}>Connection settings…</button>{/if}<button class="btn small" class:primary={rooms.length > 0} data-keep onclick={() => joinOpen = true}>Join room…</button>{/snippet}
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
{#if joinOpen}<Modal title="Join a room" onclose={cancelJoin} dismissable={!joining}>
  {#if review}
    <p class="destination" tabindex="-1" bind:this={hostLine}>Connect to {review.origin}?</p>
    <p class="destination">Room <bdi dir="ltr">{review.roomId}</bdi></p>
    <p>Your display name and room activity will be shared with this host and admitted participants.</p>
  {:else}
    <label>Invitation link <input bind:this={invitationInput} dir="ltr" type="url" bind:value={link} oninput={() => joinError = ''} placeholder="https://host/#/room/…" autocomplete="off" spellcheck="false" /></label>
    <p>You will see the destination before connecting.</p>
  {/if}
  {#if joinError}<p class="form-error" use:announceShown={{ text: joinError, assertive: true }}>{joinError}</p>{/if}
  {#snippet footer()}
    <button class="btn" disabled={joining} onclick={cancelJoin}>Cancel</button>
    {#if review}
      <button class="btn" disabled={joining} onclick={editLink}>Edit link</button>
      <button class="btn primary" disabled={joining} onclick={join}>{joining ? 'Joining…' : 'Join'}</button>
    {:else}
      <button class="btn primary" disabled={!link.trim()} onclick={reviewLink}>Continue</button>
    {/if}
  {/snippet}
</Modal>{/if}
<style>
  .rooms-page { display: flex; flex-direction: column; height: 100%; min-width: 0; }
  label { display: grid; gap: 8px; } input { width: 100%; }
  .room-list { display: grid; gap: 12px; grid-template-columns: repeat(auto-fit, minmax(min(280px, 100%), 1fr)); }
  article { border: 1px solid var(--border); border-radius: var(--radius-m); padding: 16px; background: var(--surface); }
  h2 { font-size: var(--fs-l); margin: 0; } p { color: var(--text-dim); line-height: 1.5; }
  .destination { color: var(--text); overflow-wrap: anywhere; font-weight: 600; }
  .form-error { color: var(--danger); }
</style>
