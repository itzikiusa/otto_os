<script lang="ts">
  // Start a room, on a session or without one: the room opens and a view-only
  // invitation is already copied, with one line saying who can open it.
  import { onDestroy } from 'svelte';
  import Modal from '../../lib/components/Modal.svelte';
  import { announce, announceShown } from '../../lib/announce.svelte';
  import { api, baseUrl } from '../../lib/api/client';
  import { COPY_FAILED_BODY, copyText } from '../../lib/clipboard';
  import { loadErrorText } from '../../lib/loadError';
  import { router } from '../../lib/router.svelte';
  import { auth } from '../../lib/stores/auth.svelte';
  import type { RoomCredential, RoomInvite, RoomReach } from '../../lib/api/room-types';
  import { rememberRoom } from './room-access';
  import { aimInvite, reachLine, rememberReach } from './room-reach';
  import RoomInviteReach from './RoomInviteReach.svelte';
  import { openHostedRoom } from './room-window';
  let { sessionId, onclose }: {sessionId?: string; onclose: () => void} = $props();
  let name = $state((auth.me?.display_name ?? '').slice(0, 80));
  let busy = $state(false);
  let error = $state('');
  let created: RoomCredential | null = $state(null);
  let opened = $state(false);
  let invitation: RoomInvite | null = $state(null);
  let inviteError = $state('');
  let copied = $state(false), copyFailed = $state(false);
  let doneEl = $state<HTMLButtonElement | null>(null);
  let destroyed = false;
  onDestroy(() => { destroyed = true; });
  // The pressed button is gone by then: keep the keyboard in the sheet.
  $effect(() => { if (opened) doneEl?.focus({preventScroll: true}); });
  async function start() {
    if (busy) return;
    const targetSession = sessionId;
    busy = true; error = '';
    try {
      // Retain a successful creation when native window opening fails. Retry
      // opens that same room, rather than creating an inaccessible duplicate.
      if (!created) {
        const res = await api.post<RoomCredential>(targetSession ? `/sessions/${encodeURIComponent(targetSession)}/room` : '/rooms', {name: name.trim()});
        // Remembered even when this sheet is gone: Rooms can then still open it.
        rememberRoom(baseUrl(), res);
        if (destroyed || sessionId !== targetSession) return;
        created = res;
      }
      // Copied before the room's window takes the focus: a window without it
      // may not write to the clipboard.
      if (!invitation) await invite(created.room_id);
      if (destroyed || sessionId !== targetSession) return;
      await openHostedRoom(created.room_id);
      if (destroyed || sessionId !== targetSession) return;
      opened = true;
    } catch (e) {
      if (destroyed || sessionId !== targetSession) return;
      // Lead with what failed (content.md §4): the room may exist already and
      // only its native window failed, which Retry reopens.
      error = `${created ? 'Couldn’t open the room window.' : 'Couldn’t start this room.'} ${loadErrorText(e)}`;
    }
    finally { if (!destroyed) busy = false; }
  }
  /** A failed invitation never stops the room: another can be made inside it. */
  async function invite(roomId: string) {
    inviteError = '';
    try { invitation = aimInvite(await api.post<RoomInvite>(`/rooms/${encodeURIComponent(roomId)}/invites`, {role: 'viewer'})); }
    catch (e) { inviteError = loadErrorText(e); return; }
    copied = await copyText(invitation.url);
  }
  async function copyAgain() {
    const link = invitation;
    if (!link) return;
    const done = await copyText(link.url);
    // Another address was picked meanwhile: its own copy answers.
    if (link !== invitation) return;
    copied = done;
    copyFailed = !done;
  }
  /** The link was copied already, so the copy follows the choice. */
  async function pick(reach: RoomReach) {
    if (!invitation) return;
    rememberReach(reach);
    invitation = aimInvite(invitation, reach);
    await copyAgain();
    if (copied) announce(`${reachLine(reach)} The new link is copied.`);
  }
  function makeReachable() {
    onclose();
    router.go('settings/daemon');
  }
</script>
<Modal title={opened ? 'Your room is open' : sessionId ? 'Start a session room' : 'Start a room'} {onclose} dismissable={!busy}>
  {#if opened}
    {#if invitation}
      {@const line = copied ? 'The invitation is copied. Send it to the person you want in the room.' : 'Copy this invitation and send it to the person you want in the room.'}
      <p use:announceShown={`${line} ${reachLine(invitation.reach)}`}>{line}</p>
      <label>Invitation link <input class="input mono" dir="ltr" readonly value={invitation.url} onfocus={(e) => e.currentTarget.select()} /></label>
      <RoomInviteReach {invitation} onpick={(reach) => void pick(reach)} />
      {#if invitation.reach === 'this_mac' && auth.isRoot}<p class="dim">You can let other computers in. Otto restarts for that and this room ends, so start it again afterwards.</p>{/if}
      <p class="dim">One person can use it, within ten minutes, and can only look. You let them in from the room.</p>
      {#if copyFailed}<p class="form-error" use:announceShown={{ text: COPY_FAILED_BODY, assertive: true }}>{COPY_FAILED_BODY}</p>{/if}
    {:else}
      {@const line = `Couldn’t create the invitation. ${inviteError}`}
      <p class="form-error" use:announceShown={{ text: line, assertive: true }}>{line}</p>
      <p>To try again, choose Invite someone in the room.</p>
    {/if}
  {:else}
    {#if sessionId}
      <p>Invite up to three people to this terminal and its available history. You decide who enters and who can type.</p>
      <p>Anyone you give control can run commands with this session’s permissions. Chat stays separate from the agent.</p>
    {:else}
      <p>Talk, chat and share screens with up to three people. You decide who enters.</p>
    {/if}
    <label>Your display name <input dir="auto" maxlength="80" bind:value={name} autocomplete="nickname" disabled={!!created}
      onkeydown={(e) => { if (e.key === 'Enter' && !e.isComposing && name.trim()) void start(); }} /></label>
    <p class="dim after">An invitation to look is copied for you when the room opens.</p>
    {#if error}<p class="form-error" use:announceShown={{ text: error, assertive: true }}>{error}</p>{/if}
  {/if}
  {#snippet footer()}
    {#if opened}
      {#if invitation?.reach === 'this_mac' && auth.isRoot}<button class="btn" onclick={makeReachable}>Make it reachable…</button>{/if}
      {#if invitation}<button class="btn" class:primary={!copied} onclick={copyAgain}>{copied ? 'Copy again' : 'Copy invitation'}</button>{/if}
      <button class="btn" class:primary={copied || !invitation} bind:this={doneEl} onclick={onclose}>Done</button>
    {:else}
      <button class="btn" onclick={onclose} disabled={busy}>Cancel</button>
      <button class="btn primary" disabled={busy || !name.trim()} onclick={start}>{busy ? 'Opening…' : created ? 'Open room' : 'Start room'}</button>
    {/if}
  {/snippet}
</Modal>
<style>
  p { line-height: 1.5; margin-block: 0 16px; }
  label { display: grid; gap: 8px; }
  input { width: 100%; }
  .dim { color: var(--text-dim); font-size: var(--fs-s); margin-block: 0 8px; }
  .after { margin-block-start: 12px; }
  .form-error { color: var(--danger); margin-block-start: 12px; }
</style>
