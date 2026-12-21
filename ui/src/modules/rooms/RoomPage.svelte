<script lang="ts">
  import { formatTime } from '../../lib/intlCache';
  import { onMount } from 'svelte';
  import PageHeader from '../../lib/components/PageHeader.svelte';
  import PageBody from '../../lib/components/PageBody.svelte';
  import EmptyState from '../../lib/components/EmptyState.svelte';
  import Terminal from '../../lib/components/Terminal.svelte';
  import type { RoomSearchFrame } from '../../lib/api/types';
  import { PRIMARY_SCROLLBACK } from '../../lib/components/termFlow';
  import SessionLinks from './SessionLinks.svelte';
  import LocalMicTest from './LocalMicTest.svelte';
  import Modal from '../../lib/components/Modal.svelte';
  import RoomRecap from './RoomRecap.svelte';
  import RoomMedia from './RoomMedia.svelte';
  import RoomParticipants from './RoomParticipants.svelte';
  import RoomChat from './RoomChat.svelte';
  import DetailPane from '../../lib/components/side/DetailPane.svelte';
  import LazyMount from '../../lib/components/LazyMount.svelte';
  import { lazyComponent } from '../../lib/lazy-component.svelte';
  // The Chat view pulls in the conversation renderer — load it on first use.
  import { RoomComposer } from './roomComposer.svelte';
  const RoomConversationLazy = lazyComponent(() => import('./RoomConversation.svelte'));
  import { confirmer } from '../../lib/confirm.svelte';
  import { ctxMenu, type MenuItem } from '../../lib/contextmenu.svelte';
  import { ui } from '../../lib/stores/ui.svelte';
  import { providerName } from '../../lib/uiCommands/frames';
  import Icon from '../../lib/components/Icon.svelte';
  import { copyTextOrThrow } from '../../lib/clipboard';
  import { announce } from '../../lib/announce.svelte';
  import { router } from '../../lib/router.svelte';
  import { viewport } from '../../lib/stores/viewport.svelte';
  import { applyRoomEvent, hostRequests, inputOwner, latestMention } from './room-state';
  import { RoomClient, joinRoom, pasteRoomImage, type RoomConnection } from './room-client';
  import { recallRoom, rememberRoom, forgetRoom, roomInvite } from './room-access';
  import type { RoomSnapshot, RoomAction, RoomEvent, RoomInvite } from '../../lib/api/room-types';
  let { roomId, guest = false }: {roomId: string; guest?: boolean} = $props();
  let mediaPanel: RoomMedia | undefined = $state();
  let room = $state<RoomSnapshot | null>(null), connection = $state<RoomConnection>('connecting');
  let recapPanel: RoomRecap | undefined = $state();
  let termRef: Terminal | undefined = $state();
  /** The shared session shown as its terminal or as the agent's Chat view
   *  (the session's own view switch). The terminal stays mounted under Chat. */
  let view = $state<'terminal' | 'chat'>('terminal');
  /** The terminal controls a session's More menu has (font, copy on select,
   *  find, redraw) — per viewer, so every member gets them. */
  function terminalItems(): MenuItem[] {
    if (!room?.session_id || !connected) return [];
    return [
      { label: 'Find in terminal', icon: 'search', hint: '⌘F', action: () => termRef?.openFind() },
      { label: 'Terminal font larger', icon: 'plus', hint: '⌘+', disabled: ui.termFontSize >= 28, action: () => ui.termZoomIn() },
      { label: 'Terminal font smaller', icon: 'minus', hint: '⌘−', disabled: ui.termFontSize <= 8, action: () => ui.termZoomOut() },
      { label: `Reset terminal font (${ui.termFontSize}px)`, icon: 'text', hint: '⌘0', action: () => ui.termZoomReset() },
      { label: 'Copy on select', checked: ui.termCopyOnSelect, action: () => ui.setTermCopyOnSelect(!ui.termCopyOnSelect) },
      { label: 'Redraw terminal', icon: 'refresh', title: 'Rebuild the screen from the session — fixes a garbled or half-drawn pane', action: () => termRef?.redraw() },
    ];
  }
  function moreMenu(anchor: HTMLElement) {
    const items: MenuItem[] = terminalItems();
    if (host) items.push({ label: endLabel(), icon: 'stop', danger: true, disabled: finishing, action: () => { if (owner && room?.session_id) ending = true; else void leave(); } });
    ctxMenu.showAt(anchor, items, { align: 'end' });
  }
  // Room windows run without the app shell, so its ⌘F / ⌘± / ⌘0 map is absent.
  function onKeydown(e: KeyboardEvent) {
    if (!e.metaKey || e.ctrlKey || e.altKey || !room?.session_id || !connected) return;
    if (view !== 'terminal' || inviteOpen || ui.overlayOpen) return;
    const k = e.key;
    if (k === 'f' && !e.shiftKey) termRef?.openFind();
    else if (k === '=' || k === '+') ui.termZoomIn();
    else if (k === '-') ui.termZoomOut();
    else if (k === '0') ui.termZoomReset();
    else return;
    e.preventDefault();
  }
  let client = $state<RoomClient | null>(null), joining = $state(false), name = $state(''), error = $state(''), ended = $state('');
  const composer = new RoomComposer();
  let roomChatDraft = $state('');
  let roomChatPending = $state<{ text: string; nonce: string } | null>(null);
  let waitingForRecap = $state(false);
  let recapForceReady = $state(false);
  $effect(() => {
    if (!waitingForRecap) { recapForceReady = false; return; }
    const timer = setTimeout(() => { recapForceReady = true; }, 10_000);
    return () => clearTimeout(timer);
  });
  function forceEndWithoutRecap() {
    waitingForRecap = false;
    recapForceReady = false;
    if (!send({type: 'end'})) finishing = false;
  }
  let ending = $state(false), closedSession = $state('');
  let finishing = $state(false), needsName = $state(false), inviteOpen = $state(false), inviteRole = $state<'viewer' | 'editor'>('viewer');
  let invitation = $state<RoomInvite | null>(null), invitationRole = $state<'viewer' | 'editor' | null>(null), inviting = $state(false), copied = $state(false);
  let inviteError = $state('');
  let inviteVersion = 0;
  let destroyed = false;
  /** People & chat: a Detail pane beside the session (a right sheet without
   *  the room for both); open on arrival where it fits inline (desktop). */
  let peopleOpen = $state(viewport.isDesktop);
  const host = $derived(room?.member_id === room?.host_member_id && !!room?.host_member_id);
  const self = $derived(room?.members?.find(m => m.id === room?.member_id));
  const owner = $derived(room?.member_id === room?.owner_member_id && !guest);
  function readMention(key: string) {
    try {return Number(sessionStorage.getItem(key)) || 0;} catch {return 0;}
  }
  const mentionKey = $derived(`otto.room.mention.${roomId}.${room?.member_id}`);
  // A local read override is valid only for this room and member.
  let seen = $derived(readMention(mentionKey));
  const mention = $derived(room && latestMention(room, seen));
  function markRead(seq: number) {
    seen = seq;
    try {sessionStorage.setItem(mentionKey,String(seq));} catch { /* memory only */ }
  }
  async function revoke(id: string) {
    if (await confirmer.ask('Anyone holding this unused link will lose the ability to request entry. No admitted participant or pending guest loses access.', {title:'Revoke invitation?', confirmLabel:'Revoke link', danger:true})) {
      if (!destroyed && connected && owner && room?.invitations?.some(row => row.id === id && !row.opened_by)) {
        send({type:'revoke_invite', id});
        resetInvite();
      }
    }
  }
  const driver = $derived(room?.members?.find(m => m.id === room?.driver_member_id));
  const connected = $derived(connection === 'connected');
  const canType = $derived(!finishing && connected && room?.admission === 'admitted' && room?.driver_member_id === room?.member_id);
  const origin = $derived(recallRoom(roomId)?.origin ?? location.origin);
  // a11y-6-01: errors and connection edges are announced where they change;
  // the visible lines are inserted with their text, so they are not live regions.
  $effect(() => { if (error) announce(error, { assertive: true }); });
  $effect(() => { if (inviteError) announce(inviteError, { assertive: true }); });
  const connectionLine = $derived(ended || needsName ? '' : connection === 'connecting' ? (room ? 'Reconnecting… Terminal access is paused.' : 'Connecting to the room…') : !connected ? 'Connection interrupted. Terminal access is paused.' : '');
  // Connection loss interrupts (assertive); connecting / reconnecting is polite.
  $effect(() => { if (connectionLine) announce(connectionLine, { assertive: connection !== 'connecting' }); });
  // Who controls the terminal: the visible row holds buttons, so it is not a live
  // region; the line is spoken here when it changes (first admission included).
  const roleLabel = $derived(host ? 'Host' : self?.role === 'editor' ? 'May be granted control' : 'View only');
  const controlLine = $derived(room?.admission === 'admitted' ? `${roleLabel} · ${inputOwner(room, connected)}` : '');
  $effect(() => { if (controlLine) announce(controlLine); });
  /** Reconnect from the interrupted banner; it stays mounted (and focused) while connecting. */
  function reconnect() { if (connection !== 'connecting') client?.connect(); }
  // Host-only: knocks and requests must reach the host on every layout, not only
  // inside the People list (a closed pane, or a sheet on a phone): the status
  // row's Review and the header's People & chat count.
  const requests = $derived(hostRequests(room));
  let announcement = $state('');
  let announced = new Set<string>();
  $effect(() => {
    const items = requests.items;
    const fresh = items.filter(item => !announced.has(item.key));
    announced = new Set(items.map(item => item.key));
    if (fresh.length) announcement = fresh.map(item => item.text).join(' ');
  });
  function reviewRequests() { peopleOpen = true; }
  function endLabel(): string {
    if (!finishing) return host ? 'End room…' : 'Leave room…';
    if (waitingForRecap) return 'Finishing recap…';
    return 'Ending…';
  }
  onMount(() => {
    if (recallRoom(roomId)) attach();
    else if (guest && roomInvite(roomId)) { needsName = true; connection = 'disconnected'; }
    // The host's credential lives only in the window that started the room; a
    // guest's comes from the invitation. Only the guest is told to ask the host.
    else { ended = guest ? 'This room credential is no longer available in this window. Ask the host for a new invitation.' : 'This room is open in the window where you started it. Switch to that window, or open it from Rooms there.'; connection = 'ended'; }
    const unguard = router.guard(async (to) => {
      if (to === `${guest ? 'room' : 'rooms'}/${roomId}` || connection === 'ended' || needsName) return true;
      return confirmer.ask('You will disconnect from this room. The underlying session keeps running.', {title: 'Leave this room view?', confirmLabel: 'Leave view'});
    });
    return () => { destroyed = true; unguard(); client?.dispose(); };
  });
  function attach() {
    const stored = recallRoom(roomId); if (!stored) return;
    client?.dispose();
    client = new RoomClient(stored.origin, stored.credential, receive, (status) => {
      connection = status;
      // End may have been queued on a socket that closed before delivery.
      if (status !== 'connected') { waitingForRecap = false; finishing = false; }
    });
    client.connect();
  }
  async function join() {
    if (destroyed || joining || !name.trim()) return;
    const invite = roomInvite(roomId);
    if (!invite) {
      // A join from the previous mount may have completed after this form opened.
      if (recallRoom(roomId)) { needsName = false; attach(); }
      return;
    }
    joining = true; error = '';
    try {
      const credential = await joinRoom(location.origin, roomId, invite, name.trim());
      if (roomInvite(roomId) !== invite) return;
      rememberRoom(location.origin, credential); // single-use invite, keep for reopen
      if (destroyed) return;
      needsName = false;
      attach();
    }
    catch (e) { error = e instanceof Error ? e.message : 'Couldn’t join. Ask the host for a fresh invitation.'; }
    finally { joining = false; }
  }
  function receive(event: RoomEvent) {
    // A late snapshot must not replace this room's permissions or media.
    if (event.type === 'snapshot' && event.room.room_id !== roomId) return;
    mediaPanel?.handleEvent(event);
    if (event.type === 'snapshot') {
      room = event.room; error = '';
      if (roomChatPending && event.room.messages?.some(m => m.member_id === event.room.member_id && m.nonce === roomChatPending!.nonce)) roomChatPending = null;
      if (room.owner_member_id === room.member_id && room.invitations && invitation && !room.invitations.some(i => !i.opened_by && i.id === invitation?.id)) resetInvite();
      if (waitingForRecap && ['stopped', 'paused'].includes(room.recap?.state ?? 'stopped')) { waitingForRecap = false; if (!send({type: 'end'})) finishing = false; }
    }
    else if (event.type === 'ended') { if (owner) closedSession = room?.session_id ?? ''; ending = inviteOpen = false; ended = event.reason; room = null; roomChatDraft = ''; roomChatPending = null; forgetRoom(roomId); }
    else if (event.type === 'error') { error = event.message; finishing = false; waitingForRecap = false; }
    else if (room) room = applyRoomEvent(room, event);
  }
  function send(action: RoomAction): boolean {
    if (!client?.send(action)) { error = 'Connection interrupted. Reconnect and try again.'; return false; }
    return true;
  }
  function terminalFrame(frame: unknown): unknown | null {
    if (!frame || typeof frame !== 'object' || !('type' in frame)) return null;
    const data = frame as {type: string; data?: string; cols?: number; rows?: number; lines?: number; window?: number; bytes?: number};
    // Backpressure controls only this viewer's output stream, never PTY authority.
    if (data.type === 'pause' || data.type === 'resume') return {type: data.type};
    // Credit flow control (same window as /ws/term, r3-10-06): no grant needed.
    if (data.type === 'credit') return {type: 'credit', window: data.window};
    if (data.type === 'ack') return {type: 'ack', bytes: data.bytes};
    if (data.type === 'scrollback' || data.type === 'resync') return {type: data.type, lines: data.lines};
    // Find-bar scrollback search: read-only, any admitted member (propagate case/regex flags).
    if (data.type === 'search') {
      const s = frame as Partial<RoomSearchFrame>;
      return {type: 'search', query: s.query ?? '', ...(s.case_sensitive !== undefined ? {case_sensitive: s.case_sensitive} : {}), ...(s.regex !== undefined ? {regex: s.regex} : {})};
    }
    if (!canType || room?.grant_epoch === undefined) return null;
    if (data.type === 'input') return {type: 'input', data: data.data, grant_epoch: room.grant_epoch};
    if (data.type === 'resize') return {type: 'resize', cols: data.cols, rows: data.rows, grant_epoch: room.grant_epoch};
    return null;
  }
  async function pasteImage(png: Blob): Promise<void> {
    if (!client || !canType || room?.grant_epoch === undefined) throw new Error('Take control of the terminal to paste an image.');
    await pasteRoomImage(client.origin, client.credential, room.grant_epoch, png);
  }
  function controlButton() {
    if (canType) send({type: 'release_control'});
    else if (!self?.control_requested) send({type: 'request_control'});
  }
  async function leave(approved = false) {
    const wasHost = host;
    const label = host ? 'End room' : 'Leave room';
    // A guest still waiting for admission has no access to lose: the confirm
    // repeats the action they clicked ("Cancel request") instead.
    const ok = approved || (room?.admission === 'pending' && !host
      ? await confirmer.ask('The host won’t see your request any more.', {title: 'Cancel your request to join?', confirmLabel: 'Cancel request'})
      : await confirmer.ask(host ? 'Everyone will lose room access. No room invitations will remain valid. The owner’s session and agent keep running.' : 'Your terminal, chat and media access will close.', {title: `${label}?`, confirmLabel: label, danger: host}));
    if (!ok || host !== wasHost || !room) return;
    if (host) {
      finishing = true;
      await recapPanel?.finishCapture();
      if (!finishing) return;
      if (room?.recap?.state === 'capturing' || room?.recap?.state === 'finalizing') {
        waitingForRecap = true;
        if (room.recap.state !== 'finalizing' && !send({type: 'recap_stop'})) { waitingForRecap = false; finishing = false; }
      } else if (!send({type: 'end'})) finishing = false;
      return;
    }
    if (!send({type: 'leave'})) return;
    composer.draft = '';
    roomChatDraft = '';
    roomChatPending = null;
    client?.dispose(); room = null; connection = 'ended'; ended = host ? 'The room has ended. The session is still running.' : 'You left the room.'; forgetRoom(roomId);
  }
  function resetInvite() {
    inviteVersion++;
    invitation = null; invitationRole = null; copied = false; inviteError = '';
  }
  async function makeInvite() {
    if (inviting) return;
    inviting = true; inviteError = ''; copied = false;
    const roleForInvite = inviteRole;
    const version = inviteVersion;
    const current = () => inviteOpen && version === inviteVersion && roleForInvite === inviteRole;
    try {
      const { api } = await import('../../lib/api/client');
      if (!current()) return;
      const link = await api.post<RoomInvite>(`/rooms/${encodeURIComponent(roomId)}/invites`, {role: roleForInvite});
      if (!current()) return;
      invitation = link;
      invitationRole = roleForInvite;
    }
    catch (e) { if (current()) inviteError = e instanceof Error ? e.message : 'Couldn’t create an invitation. Try again.'; }
    finally { inviting = false; }
  }
  let roomPageEl = $state<HTMLDivElement | null>(null);
  let inviteDoneEl = $state<HTMLButtonElement | null>(null);
  function dismissError() {
    error = '';
    const target = roomPageEl?.querySelector<HTMLElement>('.room-status button, .view-switch button, main button');
    target?.focus({preventScroll: true});
  }
  function dismissInviteError() {
    inviteError = '';
    inviteDoneEl?.focus({preventScroll: true});
  }
  async function copyInvite() {
    if (!invitation) return;
    const link = invitation;
    try {
      await copyTextOrThrow(link.url);
      if (link === invitation) { copied = true; inviteError = ''; }
    } catch {
      if (link === invitation) inviteError = 'Couldn’t copy. Select and copy the invitation link below.';
    }
  }
</script>
<svelte:window onkeydown={onKeydown} />
<div class="room-page" bind:this={roomPageEl}>
  <!-- Always mounted so a screen reader hears each new knock or request once. -->
  <div class="sr-only" aria-live="polite">{host ? announcement : ''}</div>
  <PageHeader title={room?.session_title ?? 'Session room'} subtitle={room ? `${room.provider ? `${providerName(room.provider)} · ` : ''}${room.members?.filter(m => m.admission === 'admitted').length ?? 1}/4 people` : ''}>
    {#snippet actions()}{#if room?.admission === 'admitted'}
      <button class="icon-btn" class:on={peopleOpen} data-keep aria-pressed={peopleOpen} aria-keyshortcuts="Alt+Meta+B" title="{peopleOpen ? 'Hide' : 'Show'} people & chat (⌥⌘B)" aria-label={host && requests.total ? `People & chat, ${requests.total} ${requests.total === 1 ? 'request' : 'requests'}` : 'People & chat'} onclick={() => (peopleOpen = !peopleOpen)}><Icon name="people" size={14} />{#if host && requests.total}<span class="count" aria-hidden="true">{requests.total}</span>{/if}</button>
      {#if host}
        <button class="icon-btn" data-keep aria-haspopup="menu" title="More room actions" aria-label="More room actions" onclick={(e) => moreMenu(e.currentTarget)}><Icon name="more" size={14} /></button>
        {#if owner}<button class="btn small primary" disabled={!connected} onclick={() => { resetInvite(); inviteOpen = true; }}>Invite someone…</button>{/if}
      {:else}
        {#if room.session_id && connected}<button class="icon-btn" data-keep aria-haspopup="menu" title="Terminal options" aria-label="Terminal options" onclick={(e) => moreMenu(e.currentTarget)}><Icon name="more" size={14} /></button>{/if}
        <button class="btn small" disabled={finishing} onclick={() => leave()}>{endLabel()}</button>
      {/if}
    {/if}{/snippet}
  </PageHeader>
  <PageBody fill padded={false}>
    {#if needsName}<div class="join-form"><h2>Join this session</h2><p>Connecting to <strong>{origin}</strong></p><p>The host will see your display name and decide whether to admit you. Admitted participants can see your messages and shared media.</p>
      <LocalMicTest /><form onsubmit={(event) => { event.preventDefault(); void join(); }}><label>Your display name <input dir="auto" bind:value={name} maxlength="80" autocomplete="nickname" /></label>
        {#if error}<p class="alert-text">{error}</p>{/if}<button type="submit" class="btn primary" disabled={joining || !name.trim()}>{joining ? 'Requesting entry…' : 'Request entry'}</button>
      </form></div>
    {:else if ended && closedSession && !guest}<div class="join-form"><h2>Room closed</h2><p>Room invitations have expired. Your session remains available.</p><SessionLinks sessionId={closedSession} /><button class="btn" onclick={() => router.go('rooms')}>Back to Rooms</button></div>
    {:else if ended}<EmptyState variant="page" icon="people" title={guest ? 'Room closed' : 'Open in another window'} body={ended} actionLabel={guest ? undefined : 'Back to Rooms'} onaction={guest ? undefined : () => router.go('rooms')} />
    {:else if !room}{#if error}<p class="error">{error}</p>{/if}
      {#if connection === 'connecting'}<div><EmptyState variant="page" icon="people" title="Connecting to the room…" body="Joining the host’s session. This usually takes a few seconds." /></div>
      {:else}<EmptyState variant="page" icon="people" tone="error" title="Connection interrupted" body="Terminal access is paused until your room connection is restored." actionLabel="Retry" onaction={() => client?.connect()} />{/if}
    {:else if room.admission === 'pending'}{#if error}<div class="error">{error}<button class="btn small" onclick={dismissError}>Dismiss</button></div>{/if}<EmptyState variant="page" icon="people" title="Waiting for the host" body="Your request has been sent. Terminal content, people and messages remain private until you are admitted." actionLabel="Cancel request" onaction={leave} />
    {:else}
      <!-- One banner for the whole outage (announced by connectionLine): Reconnect
           stays mounted while the attempt runs, so its focus is never dropped. -->
      {#if mention && !peopleOpen}<button class="btn small" onclick={() => peopleOpen = true}>Unread mention · Open chat</button>{/if}
      {#if !connected}<div class={connection === 'connecting' ? 'room-status' : 'error'}>{connection === 'connecting' ? 'Reconnecting… Terminal access is paused.' : 'Connection interrupted. Terminal access is paused.'}<button class="btn small" aria-disabled={connection === 'connecting'} onclick={reconnect}>{connection === 'connecting' ? 'Reconnecting…' : 'Reconnect'}</button></div>{/if}
      <div class="room-status"><span>{controlLine}</span>
        {#if host && requests.total}<span class="requests"><strong>{requests.summary}</strong><button class="btn small" onclick={reviewRequests}>Review</button></span>{/if}
        {#if host && !canType && connected && self?.role !== 'viewer'}<button class="btn small" onclick={() => send({type: 'grant_control', generation: self?.generation, member_id: room!.member_id})}>{owner ? 'Take back control' : 'Take control'}</button>{/if}
        <!-- One always-mounted Release ↔ Request button: the echo of either action
             swaps its label and action instead of unmounting the focused control. -->
        {#if host && !owner && room.driver_member_id !== room.owner_member_id}
          <button class="btn small" disabled={!connected || finishing} onclick={() => send({type:'release_control'})}>Return control to owner</button>
        {:else if !host && (!owner || !canType) && (canType || self?.role === 'editor')}<button class="btn small" aria-disabled={!canType && self?.control_requested} onclick={controlButton}>{canType ? 'Release control' : self?.control_requested ? 'Control requested' : 'Request control'}</button>{/if}
      </div>
      {#if waitingForRecap}<div class="room-status"><span>Finishing recap before ending the room…</span>{#if recapForceReady}<button class="btn small danger" onclick={forceEndWithoutRecap}>End room now</button>{/if}</div>{/if}
      {#if error}<div class="error">{error}<button class="btn small" onclick={dismissError}>Dismiss</button></div>{/if}
      <RoomRecap bind:this={recapPanel} {room} {connected} {send} audioSources={() => mediaPanel?.getRecapAudioSources() ?? new Map()} screenStreams={() => mediaPanel?.getPresentationStreams() ?? new Map()} />
<div class="room-workspace"><main><RoomMedia bind:this={mediaPanel} {room} {send} {connected} />{#if room.session_id && client && connected}<div class="view-switch" role="group" aria-label="Session view"><button class="btn small" aria-pressed={view === 'terminal'} onclick={() => view = 'terminal'}>Terminal</button><button class="btn small" aria-pressed={view === 'chat'} onclick={() => view = 'chat'}>Chat</button></div>{/if}
          <div class="session-area">{#if view === 'chat' && room.session_id && client && connected}<div class="chat-pane"><LazyMount lazy={RoomConversationLazy} what="the conversation" variant="panel" props={{ origin: client.origin, credential: client.credential, sessionId: room.session_id, grantEpoch: canType && room.grant_epoch !== undefined ? room.grant_epoch : null, composer }} /></div>{/if}
          <div class="terminal-pane" aria-hidden={view === 'chat' ? 'true' : undefined} inert={view === 'chat'}>{#if room.session_id && client && connected}<Terminal bind:this={termRef} sessionId={room.session_id} socketFactory={() => client!.terminal()} transformFrame={terminalFrame} onImagePaste={pasteImage} readOnly={!canType} readOnlyReason={self?.role === 'viewer' ? 'View only. The host decides who can control the terminal.' : `${driver?.name ?? 'The host'} currently controls the terminal.`} showToolbar={false} scrollback={PRIMARY_SCROLLBACK} preferDom />{/if}</div></div></main>
        <DetailPane module="rooms" pane="people" title="People & chat" open={peopleOpen} onclose={() => (peopleOpen = false)} ontoggle={() => (peopleOpen = !peopleOpen)} testid="room-people">
          <div class="people"><RoomParticipants {room} {send} disabled={!connected} /></div>
          <RoomChat
            messages={room.messages ?? []} memberId={room.member_id} {mention} onread={markRead}
            speechOnly={room.recap?.speech_only}
            {send}
            {connected}
            recapState={room.recap?.state ?? null}
            draft={roomChatDraft}
            ondraft={(next) => (roomChatDraft = next)}
            pending={roomChatPending}
            onpending={(next) => (roomChatPending = next)}
          />
        </DetailPane>
      </div>
    {/if}
  </PageBody>
</div>
{#if ending && host && owner && room?.session_id}<Modal title="End room?" onclose={() => ending = false}>
  <p>Everyone loses access to this room. Room invitations expire. Your session and agent keep running. To keep the room open, transfer hosting in People first.</p>
  <SessionLinks sessionId={room.session_id} />
  {#snippet footer()}<button class="btn" onclick={() => ending=false}>Cancel</button><button class="btn danger" disabled={!connected} onclick={() => {ending=false; void leave(true);}}>End room</button>{/snippet}
</Modal>{/if}
{#if inviteOpen && owner}<Modal title="Invite someone" onclose={() => inviteOpen = false}>
  <p>Unused links last ten minutes. All room invitations expire when this room ends. Viewers follow the session and chat. Presenters share an approved region. Editors can request control, and only the controller can type.</p>
  {#if room?.invitations?.length}
    <details><summary>Invitation activity ({room.invitations.length})</summary>
    {#each room.invitations as row (row.id)}
      <div class="room-status"><span>{row.role === 'editor' ? 'Editor' : 'Viewer'} · {row.id.slice(0,6)} · {row.opened_by ? `Used by ${row.opened_name} to request entry` : `Unused · expires ${formatTime(row.expires_at)}`}</span>
        {#if !row.opened_by}<button class="btn small danger" disabled={!connected} onclick={() => revoke(row.id)}>Revoke…</button>{/if}
      </div>
    {/each}</details>
  {/if}
  <label>Maximum access <select bind:value={inviteRole} onchange={resetInvite}><option value="viewer">View only</option><option value="editor">May be granted control</option></select></label>
  {#if invitation}<label>Invitation link {invitation.id?.slice(0,6)} ({invitationRole === 'editor' ? 'May be granted control' : 'View only'}) <input dir="ltr" readonly value={invitation.url} aria-label="Invitation link" /></label><p>Expires {formatTime(invitation.expires_at)}.</p>{/if}
  {#if inviteError}<p class="alert-text">{inviteError}<button class="btn small" type="button" onclick={dismissInviteError}>Dismiss</button></p>{/if}
  {#snippet footer()}<button class="btn" bind:this={inviteDoneEl} onclick={() => inviteOpen = false}>Done</button>{#if invitation}<button class="btn primary" onclick={copyInvite}>{copied ? 'Copied' : 'Copy invitation'}</button>{:else}<button class="btn primary" disabled={inviting} onclick={makeInvite}>{inviting ? 'Creating…' : 'Create invitation'}</button>{/if}{/snippet}
</Modal>{/if}
<style>
  .room-page { height: 100%; min-width: 0; display: flex; flex-direction: column; background: var(--bg); color: var(--text); }
  .join-form { padding: 24px; max-width: 680px; overflow: auto; } h2 { font-size: var(--fs-l); } p { line-height: 1.5; }
  form, label { display: grid; gap: 8px; } form { gap: 16px; } form button { justify-self: start; } input { width: 100%; }
  .room-status, .error { display: flex; flex-wrap: wrap; align-items: center; justify-content: space-between; gap: 8px; padding: 8px 16px; border-bottom: 1px solid var(--border); font-size: var(--fs-s); }
  .room-status { background: var(--surface); }
  .requests { display: inline-flex; align-items: center; gap: 8px; color: var(--warning); }
  .count { display: inline-block; margin-inline-start: 6px; min-width: 18px; padding-inline: 4px; border-radius: var(--radius-l); background: var(--warning-soft); color: var(--text); font-size: var(--fs-xs); } .error, .alert-text { color: var(--danger); }
  .room-workspace { flex: 1; min-height: 0; display: flex; }
  main { flex: 1; min-width: 0; min-height: 0; display: flex; flex-direction: column; } .terminal-pane { flex: 1; min-height: 160px; }
  /* Chat is drawn OVER the terminal: the terminal keeps its real size while
     hidden (display:none gave it zero width — it shrank its font to fit 80
     columns and came back tiny, and could resize the shared PTY grid). */
  .session-area { position: relative; flex: 1; min-height: 160px; display: flex; flex-direction: column; }
  .chat-pane { position: absolute; inset: 0; z-index: var(--z-sticky); display: flex; flex-direction: column; background: var(--bg); }
  .view-switch { display: flex; gap: 4px; padding: 6px 12px 0; } .view-switch [aria-pressed='true'] { background: var(--accent-soft); color: var(--accent-text); }
  .people { flex: 0 1 auto; min-height: 0; overflow: auto; max-height: 45%; border-bottom: 1px solid var(--separator); }
  .on { color: var(--accent-text); }
  @media (max-width: 640px) { .join-form { padding: 16px; } }
</style>
