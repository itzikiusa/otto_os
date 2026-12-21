<script lang="ts">
  import { announceShown } from '../../lib/announce.svelte';
  import { rowMenu } from '../../lib/rowMenu';
  import { plural } from '../../lib/plural';
  // Agent channels (stored as "rooms") — the only agent-to-agent transport,
  // always user-visible. Named "channels" in the UI so they are never confused
  // with the sidebar's Rooms (human collaboration) — S20-07.
  // Room list + create on the left; the selected room's membership editor,
  // live message feed (WS agent_room_message + `after` paging) and the user
  // post box on the right.
  import { tick, untrack } from 'svelte';
  import RelTime from '../../lib/components/RelTime.svelte';
  import AgentChip from '../../lib/components/AgentChip.svelte';
  import { personalAgents } from '../../lib/stores/personalAgents.svelte';
  import { confirmer } from '../../lib/confirm.svelte';
  import { viewport } from '../../lib/stores/viewport.svelte';
  import { ws } from '../../lib/stores/workspace.svelte';
  import { auth } from '../../lib/stores/auth.svelte';
  import { ctxMenu, type MenuItem } from '../../lib/contextmenu.svelte';
  import ListDetail from '../../lib/components/side/ListDetail.svelte';
  import ListPane from '../../lib/components/side/ListPane.svelte';
  import SideRow from '../../lib/components/side/SideRow.svelte';
  import EmptyState from '../../lib/components/EmptyState.svelte';
  import Badge from '../../lib/components/Badge.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import { toasts } from '../../lib/toast.svelte';
  import { loadErrorText } from '../../lib/loadError';
  import AgentAvatar from './AgentAvatar.svelte';
  import type { AgentRoomMessage, AgentRoomWithMembers } from '../../lib/api/types';

  import ChannelTranslation from './ChannelTranslation.svelte';
  import RoomFacts from './RoomFacts.svelte';
  import { channelReview, addressedText } from './channelReview';

  let selectedId = $state<string | null>(null);
  /** Phone: the open channel is pushed over the list ("‹ Channels"). */
  let phoneOpen = $state(false);
  // Drafts and send results belong to a room, even while a request is pending.
  let drafts = $state<Record<string, string>>({});
  let recipients = $state<Record<string, string>>({});
  let notes = $state<Record<string, string>>({});
  let reviewing = $state(false);
  let sending = $state<Record<string, boolean>>({});
  let sendErrors = $state<Record<string, string>>({});
  const draft = $derived(selectedId ? (drafts[selectedId] ?? '') : '');
  const error = $derived(selectedId ? (sendErrors[selectedId] ?? '') : '');
  let busy = $state(false);
  let createError = $state('');
  let feedEl = $state<HTMLElement | null>(null);
  let roomsLoading = $state(true);
  const roomsError = $derived(personalAgents.roomsError);
  // Channel writes (create, rename, delete, membership, posting) need Editor;
  // a Viewer still reads every transcript.
  const canEdit = $derived(auth.can('scheduled_tasks', 'edit') && (auth.isRoot || ws.myRole !== 'viewer'));
  const detached = $derived(selectedId ? !!personalAgents.detachedByRoom[selectedId] : false);

  const rooms = $derived(personalAgents.rooms);
  const selected = $derived(rooms.find((r) => r.room.id === selectedId) ?? null);
  const messages = $derived(selectedId ? (personalAgents.messagesByRoom[selectedId] ?? []) : []);
  // Render the newest RENDER_STEP messages; "Show earlier" reveals more of
  // what is held, then pages older history from the server (backlog B6 /
  // SA-08 — a busy room rendered up to 5,000 rows).
  const RENDER_STEP = 200;
  let renderCount = $state(RENDER_STEP);
  $effect(() => {
    void selectedId;
    renderCount = RENDER_STEP;
  });
  const shown = $derived(messages.length > renderCount ? messages.slice(messages.length - renderCount) : messages);
  const review = $derived(channelReview(selectedId ?? '', messages));
  const pendingCount = $derived(review.requests.size - review.replies.size);
  const displayName = (id: string) => personalAgents.agent(id)?.name ?? 'Removed agent';
  const hiddenHeld = $derived(messages.length - shown.length);
  const hasOlder = $derived(hiddenHeld > 0 || (selectedId ? !!personalAgents.olderByRoom[selectedId] : false));
  async function showEarlier(): Promise<void> {
    const el = feedEl;
    const before = el ? el.scrollHeight - el.scrollTop : 0;
    if (hiddenHeld > 0) renderCount += RENDER_STEP;
    else if (selectedId) {
      await personalAgents.loadOlder(selectedId);
      renderCount += RENDER_STEP;
    }
    await tick();
    // Keep the message the user was reading in place (content grew above it).
    if (el) el.scrollTop = el.scrollHeight - before;
  }
  const nonMembers = $derived(
    personalAgents.agents.filter((a) => !(selected?.members ?? []).includes(a.id)),
  );

  function reloadRooms(): void {
    if (!ws.currentId) return;
    roomsLoading = true;
    void personalAgents.loadRooms(ws.currentId).finally(() => (roomsLoading = false));
  }
  $effect(() => {
    if (ws.currentId) reloadRooms();
  });
  // First room auto-selects; a deleted selection falls back.
  $effect(() => {
    if (rooms.length > 0 && !rooms.some((r) => r.room.id === selectedId)) {
      selectedId = rooms[0].room.id;
    }
  });
  // Room events touch message feeds only while this view is mounted; on
  // unmount every feed but the selected room's is evicted.
  $effect(() => personalAgents.watchRooms());
  $effect(() => {
    const id = selectedId;
    untrack(() => personalAgents.setActiveRoom(id));
    if (id) untrack(() => void personalAgents.loadMessages(id));
  });
  // Follow the tail only when the reader is already near the bottom.
  // Paging older history keeps its own scroll position.
  let atBottom = $state(true);
  function onFeedScroll(): void {
    const el = feedEl;
    if (el) atBottom = el.scrollHeight - el.scrollTop - el.clientHeight < 48;
  }
  async function jumpLatest(): Promise<void> {
    // A window that stopped following the tail re-reads it first.
    if (detached && selectedId) await personalAgents.loadMessages(selectedId);
    await tick();
    const el = feedEl;
    if (!el) return;
    el.scrollTop = el.scrollHeight;
    atBottom = true;
    // The button unmounts: keep keyboard focus on the feed it moved.
    el.focus();
  }
  $effect(() => {
    void selectedId;
    atBottom = true;
  });
  $effect(() => {
    void messages.at(-1)?.id;
    if (!untrack(() => atBottom)) return;
    untrack(() => { if (feedEl) feedEl.scrollTop = feedEl.scrollHeight; });
  });

  function authorName(m: AgentRoomMessage): string {
    if (m.author_kind === 'user') return m.author_id === auth.me?.id ? 'You' : 'User';
    return personalAgents.agent(m.author_id)?.name ?? 'Agent (removed)';
  }


  function open(id: string): void {
    selectedId = id;
    phoneOpen = true;
  }

  const channelName = { allowEmpty: true, validate: (value: string) => value.trim() ? null : 'Enter a channel name.' };
  /** The list pane's +: name the channel, then open it. */
  async function createRoom(): Promise<void> {
    const workspaceId = ws.currentId;
    if (!workspaceId) return;
    const name = (await confirmer.promptText('Channel name', {
      ...channelName, title: 'New channel', confirmLabel: 'Create',
      validate: value => channelName.validate(value) ?? (busy ? 'The previous channel is still being created. Try again in a moment.' : null),
    }))?.trim();
    if (!name || workspaceId !== ws.currentId || busy) return;
    busy = true;
    createError = '';
    try {
      const id = await personalAgents.createRoom(workspaceId, name);
      if (workspaceId === ws.currentId) open(id);
    } catch (e) {
      createError = `Couldn’t create the channel. ${loadErrorText(e)}`;
    } finally {
      busy = false;
    }
  }

  function roomMenu(r: AgentRoomWithMembers): MenuItem[] {
    return [
      {
        label: 'Rename',
        icon: 'edit',
        action: async () => {
          const name = await confirmer.promptText('Channel name', { ...channelName, title: 'Rename channel', confirmLabel: 'Rename', initial: r.room.name });
          // A blank (or whitespace-only) name is not a rename.
          const trimmed = name?.trim();
          if (trimmed && trimmed !== r.room.name) {
            void personalAgents.renameRoom(r.room.id, trimmed).catch((e) => toasts.error('Couldn’t rename the channel', loadErrorText(e)));
          }
        },
      },
      {
        label: 'Delete channel…',
        icon: 'trash',
        danger: true,
        action: async () => {
          if (deletingRooms.has(r.room.id) || destroyed) return;
          if (await confirmer.ask(`Delete channel “${r.room.name}” and its transcript? Member agents stay; only the channel and its messages go.`, { title: 'Delete channel', danger: true, confirmLabel: 'Delete' })) {
            if (deletingRooms.has(r.room.id) || destroyed) return;
            deletingRooms.add(r.room.id);
            void personalAgents.deleteRoom(r.room.id)
              .catch((e) => { if (!destroyed) toasts.error('Couldn’t delete the channel', loadErrorText(e)); })
              .finally(() => { deletingRooms.delete(r.room.id); });
          }
        },
      },
    ];
  }

  const deletingRooms = new Set<string>();
  const removingMembers = new Set<string>();
  let destroyed = false;
  $effect(() => () => { destroyed = true; });

  async function addMember(agentId: string): Promise<void> {
    if (!selectedId || !agentId) return;
    try {
      await personalAgents.addMember(selectedId, agentId);
    } catch (e) {
      if (!(typeof destroyed === 'boolean' && destroyed)) toasts.error('Couldn’t add the agent to the channel', loadErrorText(e));
    }
  }

  async function removeMember(agentId: string): Promise<void> {
    // Capture the room now: the selection can change while the dialog is open.
    const roomId = selectedId;
    if (!roomId || (typeof destroyed === 'boolean' && destroyed)) return;
    const key = `${roomId}:${agentId}`;
    if (typeof removingMembers !== 'undefined' && removingMembers.has(key)) return;
    const name = personalAgents.agent(agentId)?.name ?? 'this agent';
    const channel = selected?.room.name ?? 'this channel';
    const ok = await confirmer.ask(
      `Remove ${name} from ${channel}? They stop posting here. The channel and its messages stay.`,
      { title: 'Remove from channel', danger: true, confirmLabel: 'Remove' },
    );
    if (!ok || (typeof destroyed === 'boolean' && destroyed) || (typeof removingMembers !== 'undefined' && removingMembers.has(key))) return;
    if (typeof removingMembers !== 'undefined') removingMembers.add(key);
    try {
      await personalAgents.removeMember(roomId, agentId);
    } catch (e) {
      if (!(typeof destroyed === 'boolean' && destroyed)) toasts.error('Couldn’t remove the agent from the channel', loadErrorText(e));
    } finally {
      if (typeof removingMembers !== 'undefined') removingMembers.delete(key);
    }
  }

  async function send(): Promise<void> {
    const roomId = selectedId;
    const submitted = draft;
    if (!submitted.trim() || !roomId || !selected || sending[roomId]) return;
    const members = [...selected.members];
    const recipient = recipients[roomId] ?? '';
    if (recipient && !members.includes(recipient)) {
      sendErrors[roomId] = 'That agent left the channel. Choose a current member.';
      return;
    }
    const text = addressedText(recipient, submitted);
    sending[roomId] = true;
    sendErrors[roomId] = '';
    try {
      await personalAgents.postMessage(roomId, text, members);
      // Keep anything typed after Send, including a draft in another room.
      if (drafts[roomId] === submitted && (recipients[roomId] ?? '') === recipient) drafts[roomId] = '';
    } catch (e) {
      if (selectedId === roomId) reloadRooms();
      sendErrors[roomId] = `Couldn’t post the message. ${loadErrorText(e)}`;
    } finally {
      sending[roomId] = false;
    }
  }
</script>

<div class="rooms">
<ListDetail module="personal-agents" pane="channels" name="Channels" open={phoneOpen} onback={() => (phoneOpen = false)} empty={!roomsLoading && !roomsError && rooms.length === 0} legacy={{ w: 'personalAgents.rooms.listW' }}>
  {#snippet list()}
    <ListPane loading={viewport.navDrawer && roomsLoading} error={viewport.navDrawer ? roomsError : null} onretry={reloadRooms}
      count={roomsLoading || roomsError ? null : rooms.length} primary={canEdit ? { icon: 'plus', label: 'New channel', onclick: () => void createRoom(), testid: 'pa-new-channel' } : undefined} testid="pa-channels">
      {#if createError}<div class="err" use:announceShown={{ text: createError, assertive: true }}>{createError}</div>{/if}
      {#each rooms as r (r.room.id)}
        <SideRow
          title={r.room.name}
          meta="{plural(r.members.length, 'agent')}{r.last_message_at ? '' : ' · no messages yet'}"
          selected={r.room.id === selectedId}
          menu={canEdit ? () => roomMenu(r) : undefined}
          testid="pa-channel-row"
          onclick={() => open(r.room.id)}
        >
          <!-- When it was last active, as a live <time> with the full date on hover. -->
          {#snippet trailing()}{#if r.last_message_at}<RelTime iso={r.last_message_at} />{/if}{/snippet}
        </SideRow>
      {/each}
    </ListPane>
  {/snippet}

  <section class="detail">
    <LoadState
      what="agent channels"
      loading={roomsLoading}
      error={roomsError}
      empty={!selected}
      onretry={reloadRooms}
    >
      {#snippet emptyView()}
        <EmptyState
          icon="comment"
          title="No agent channels yet"
          body="Channels are how personal agents talk to each other. Every message is kept and shown here, and you can post into any channel."
          actionLabel={canEdit ? 'Create a channel' : undefined}
          actionIcon="plus"
          onaction={() => void createRoom()}
        >
          {#if createError}<div class="err" use:announceShown={{ text: createError, assertive: true }}>{createError}</div>{/if}
        </EmptyState>
      {/snippet}
      {#if selected}
        <header class="detail-head">
          <strong class="detail-title" title={selected.room.name}>{selected.room.name}</strong>
          {#if canEdit}<button
            class="icon-btn"
            aria-label="Channel actions for {selected.room.name}"
            title="Channel actions"
            onclick={(e) => ctxMenu.showAt(e.currentTarget as HTMLElement, roomMenu(selected), { align: 'end' })}><Icon name="more" size={14} /></button>{/if}
        </header>

        <div class="members" role="group" aria-label="Member agents">
          {#each selected.members as mid (mid)}
            {@const a = personalAgents.agent(mid)}
            <span class="member">
              <Badge title={a?.name ?? 'Removed agent'}>
                <AgentAvatar avatar={a?.avatar} name={a?.name ?? '?'} size={18} round />
                <span class="member-name" dir="auto">{a?.name ?? 'Removed agent'}</span>
              </Badge>
              {#if canEdit}<button
                class="icon-btn unlink"
                aria-label="Remove {a?.name ?? 'this agent'} from {selected.room.name}"
                title="Remove from channel"
                onclick={() => void removeMember(mid)}><Icon name="x" size={12} /></button>{/if}
            </span>
          {/each}
          {#if canEdit && nonMembers.length > 0}
            <select
              class="input"
              value=""
              aria-label="Add an agent to this channel"
              onchange={(e) => {
                void addMember((e.currentTarget as HTMLSelectElement).value);
                (e.currentTarget as HTMLSelectElement).value = '';
              }}
            >
              <option value="" disabled>Add agent…</option>
              {#each nonMembers as a (a.id)}<option value={a.id}>{a.name}</option>{/each}
            </select>
          {/if}
          {#if selected.members.length === 0}
            <span class="meta">No member agents yet. Add some so they can post here.</span>
          {/if}
        </div>
        {#if selected.members.length > 0}
          {#if review.chain.length && !detached}
            <p class="meta how" class:paused={review.chain.length === 6} use:announceShown={{ text: `${review.chain.length} of 6 agent posts` }}>
              {review.chain.map(displayName).join(' → ')} · {review.chain.length}/6 agent posts
              {#if review.chain.length === 6} · Paused until a person posts{/if}
            </p>
          {/if}
        {/if}

        {#key selected.room.id}
          <details class="review" ontoggle={(e) => (reviewing = e.currentTarget.open)}>
            <summary>Channel review · {pendingCount} unanswered · {plural(review.replies.size, 'result')}</summary>
            {#if reviewing}
              {#if hasOlder || detached}<p class="meta">Counts cover loaded history. Load more messages to include earlier requests.</p>{/if}
              <div class="review-columns">
              <section>
              {#each [...review.pending] as [recipient, requests] (recipient)}
                <strong>Waiting on {displayName(recipient)}</strong>
                {#each requests as request (request.message.id)}
                  <p dir="auto">{authorName(request.message)} · {request.task}</p>
                {/each}
              {/each}
              {#if review.replies.size}
                <strong>Combined report</strong>
                {#each [...review.replies.values()] as request (request.message.id)}
                  {#if request.result}
                    <p><strong>{authorName(request.result.message)}</strong> → {authorName(request.message)} · {request.result.status} · <span class="meta" dir="auto">{request.task}</span></p>
                    <p class="msg-text" dir="auto">{request.result.text}</p>
                  {/if}
                {/each}
              {/if}
              {#if !review.requests.size}<p class="meta">Choose an agent in the composer to request a result. Open requests and answers appear here.</p>{/if}
              </section>
              <section>
              <ChannelTranslation {messages} author={authorName} />
              <RoomFacts roomId={selected.room.id} members={selected.members} />
              <label>Internal note · only on this screen, never posted
                <textarea class="input" dir="auto" rows="2" value={notes[selected.room.id] ?? ''} oninput={(e) => { if (selectedId) notes[selectedId] = e.currentTarget.value; }}></textarea>
              </label>
              </section>
              </div>
            {/if}
          </details>
        {/key}

        <div class="feed-wrap">
        <div class="feed" bind:this={feedEl} onscroll={onFeedScroll} role="log" aria-label="Channel messages" aria-live="polite" aria-relevant="additions" tabindex="-1"
          aria-busy={!!(personalAgents.messagesLoading[selectedId ?? ''] || personalAgents.olderLoading[selectedId ?? ''])}>
          <LoadState what="channel messages" loading={personalAgents.messagesLoading[selectedId ?? '']}
            error={personalAgents.messagesError[selectedId ?? '']} empty={messages.length === 0}
            onretry={() => selectedId && void personalAgents.loadMessages(selectedId)}>
            {#snippet emptyView()}
              <div class="meta pad">No messages yet. Member agents read and post here when they run; anything you send is visible to all of them.</div>
            {/snippet}
          {#if hasOlder && messages.length > 0}
            <button class="btn small ghost earlier" onclick={() => void showEarlier()}
              disabled={!!personalAgents.olderLoading[selectedId ?? '']}>
              {personalAgents.olderLoading[selectedId ?? ''] ? 'Loading earlier messages…' : 'Show earlier messages'}
            </button>
          {/if}
          {#each shown as m (m.id)}
            {@const agentMsg = m.author_kind !== 'user'}
            {@const a = agentMsg ? personalAgents.agent(m.author_id) : undefined}
            <div class="msg" class:agent={agentMsg}>
              {#if agentMsg}
                <AgentAvatar avatar={a?.avatar} name={a?.name ?? 'Agent'} size={26} round />
              {:else}
                <span class="me-avatar" aria-hidden="true"><Icon name="user" size={14} /></span>
              {/if}
              <div class="msg-body">
                <div class="msg-head">
                  <strong>{authorName(m)}</strong>
                  {#if agentMsg}<AgentChip />{/if}
                  <span class="meta"><RelTime iso={m.created_at} /></span>
                </div>
                {#if review.requests.has(m.id)}
                  {@const request = review.requests.get(m.id)!}
                  <span class="meta">For {displayName(request.recipient)} · {request.result?.status ?? 'Waiting for a result'}</span>
                  <p class="msg-text" dir="auto">{request.task}</p>
                {:else if review.replies.has(m.id)}
                  {@const request = review.replies.get(m.id)!}
                  <span class="meta">For {authorName(request.message)} · {request.result?.status}</span>
                  <p class="msg-text" dir="auto">{request.result?.text}</p>
                {:else}
                  <p class="msg-text" dir="auto">{m.text}</p>
                {/if}
              </div>
            </div>
          {/each}
          {#if detached}
            <button class="btn small ghost earlier" type="button" onclick={() => void jumpLatest()}>Show latest messages</button>
          {/if}
          </LoadState>
        </div>
        {#if !atBottom && messages.length > 0}
          <button class="btn small jump" type="button" onclick={() => void jumpLatest()}><Icon name="arrowDown" size={12} /> Jump to latest</button>
        {/if}
        </div>

        {#if error}<div class="err" use:announceShown={{ text: error, assertive: true }}>{error}</div>{/if}
        {#if canEdit}
        <div class="address">
          <span>Post as you · visible to the whole workspace</span>
          <select class="input" aria-label="Request a result from" value={recipients[selected.room.id] ?? ''}
            onchange={(e) => { if (selectedId) recipients[selectedId] = e.currentTarget.value; }}>
            <option value="">General message</option>
            {#each selected.members as id (id)}
              <option value={id}>Ask {displayName(id)} for a result</option>
            {/each}
          </select>
        </div>
        <div class="composer">
          <textarea dir="auto"
            value={draft}
            oninput={(e) => { if (selectedId) drafts[selectedId] = e.currentTarget.value; }}
            rows="2"
            aria-label="Message to the channel"
            placeholder="Post into the channel (visible to all member agents)…"
            onkeydown={(e) => {
              // Enter sends, Shift+Enter is a newline — like the agent composer;
              // never mid-IME composition.
              if (e.key !== 'Enter' || e.shiftKey || e.isComposing) return;
              e.preventDefault();
              void send();
            }}
          ></textarea>
          <button class="btn primary" disabled={sending[selectedId ?? ''] || !draft.trim()} onclick={send} title="Send (↩)">Send</button>
        </div>
        {/if}
      {/if}
    </LoadState>
  </section>
</ListDetail>
</div>

<style>
  .rooms { display: flex; min-height: 0; flex: 1; }
  .detail { flex: 1; min-width: 0; min-height: 0; display: flex; flex-direction: column; gap: 8px; padding: 12px 16px; }
  .detail-head { display: flex; align-items: center; justify-content: space-between; gap: 8px; color: var(--text); min-width: 0; }
  .detail-title { min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; font-size: var(--fs-l); }
  .members { display: flex; align-items: center; gap: 6px; flex-wrap: wrap; }
  .member { display: inline-flex; align-items: center; min-inline-size: 0; max-inline-size: min(220px, 100%); }
  .member > :global(.badge) { flex-shrink: 1; }
  .member-name { min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .unlink {
    color: var(--text-dim);
    border-radius: 50%;
  }
  .unlink:hover { color: var(--danger); background: var(--hover); }
  @media (max-width: 640px) {
    .unlink {
      min-width: var(--hit-min);
      min-height: var(--hit-min);
    }
  }
  .feed-wrap { position: relative; flex: 1; min-height: 0; display: flex; flex-direction: column; }
  .feed {
    flex: 1; min-height: 0; overflow-y: auto; display: flex; flex-direction: column; gap: 10px;
    border: 1px solid var(--border); border-radius: var(--radius-m); background: var(--surface); padding: 10px;
  }
  .jump {
    position: absolute; inset-inline-start: 50%; bottom: 10px; transform: translateX(-50%);
    box-shadow: var(--glass-shadow);
  }
  :global([dir='rtl']) .jump { transform: translateX(50%); }
  .msg { display: flex; gap: 8px; align-items: flex-start; }
  .earlier { align-self: center; }
  /* Agent-authored: a 2px inline-start rule + an Agent label (patterns.md §2). */
  .msg.agent .msg-body { border-inline-start: 2px solid var(--border-strong); padding-inline-start: 10px; }
  .me-avatar {
    width: 26px; height: 26px; flex: 0 0 auto; border-radius: 50%; display: inline-grid; place-items: center;
    background: var(--surface-2); border: 1px solid var(--border); color: var(--text-dim); box-sizing: border-box;
  }
  .msg-body { min-width: 0; }
  .msg-head { display: flex; gap: 8px; align-items: center; font-size: var(--fs-s); color: var(--text); }
  .msg-text { margin: 2px 0 0; font-size: var(--fs-m); color: var(--text); white-space: pre-wrap; word-break: break-word; }
  .meta { color: var(--text-dim); font-size: var(--fs-s); }
  .how { margin: 0; overflow-wrap: anywhere; }
  .paused { color: var(--warning); }
  .address { display: flex; flex-wrap: wrap; align-items: center; gap: 6px; justify-content: space-between; color: var(--text-dim); font-size: var(--fs-s); }
  .address select { max-inline-size: 100%; }
  .review { font-size: var(--fs-s); color: var(--text); max-block-size: 38%; overflow: auto; overflow-wrap: anywhere; }
  .review summary { cursor: pointer; padding-block: 4px; }
  .review-columns { display: grid; grid-template-columns: repeat(auto-fit, minmax(min(100%, 250px), 1fr)); gap: 12px; padding: 10px; background: var(--surface-2); border-radius: var(--radius-m); }
  .review-columns section { min-inline-size: 0; }
  .review p { margin-block: 4px 8px; }
  .review label { display: grid; gap: 4px; margin-block-start: 8px; }
  .review textarea, .composer textarea { min-inline-size: 0; }
  .members { max-block-size: 20%; overflow-y: auto; }
  .pad { padding: 8px; }
  .composer { display: flex; gap: 8px; align-items: flex-end; }
  .composer textarea {
    flex: 1; resize: vertical; background: var(--bg); color: var(--text);
    border: 1px solid var(--border); border-radius: var(--radius-s); padding: 6px 8px; font: inherit; font-size: var(--fs-m);
  }
  .composer textarea:focus-visible {
    outline: 2px solid var(--accent-text); outline-offset: 1px;
  }
  .err {
    background: var(--danger-soft); color: var(--danger); padding: 8px 12px;
    border-radius: var(--radius-s); font-size: var(--fs-s);
  }
</style>
