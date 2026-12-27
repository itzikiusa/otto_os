<script lang="ts">
  // The room's stage: the session and every shared screen, one tab each, or two
  // screens side by side. The session stays mounted under a screen, so its
  // terminal keeps its real size.
  import { untrack, type Snippet } from 'svelte';
  import type { RoomPresentation, RoomSnapshot, RoomAction, RoomSubscriptionTier } from '../../lib/api/room-types';
  import EmptyState from '../../lib/components/EmptyState.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import Tabs, { type TabItem } from '../../lib/components/Tabs.svelte';
  import RoomAnnotations from './RoomAnnotations.svelte';
  import { announce, announceShown } from '../../lib/announce.svelte';
  import { followTab, recentScreens, SESSION, visibleScreens } from './room-tabs';
  import { lsGet, lsSet } from '../../lib/storage';
  import { viewport } from '../../lib/stores/viewport.svelte';
  let { room, streams, connected = true, typing = false, send, onSubscriptions, onsession, session }: {
    room: RoomSnapshot; streams: ReadonlyMap<string, MediaStream>; connected?: boolean;
    /** This member can type in the terminal: a new screen must not cover it. */
    typing?: boolean;
    send: (action: RoomAction) => boolean;
    onSubscriptions: (subscriptions: {sourceId: string; generation: number; tier: RoomSubscriptionTier}[]) => void;
    /** Whether the session is what shows now. */
    onsession?: (showing: boolean) => void;
    /** Absent in a room without a session. */
    session?: Snippet;
  } = $props();
  let shown = $state(SESSION), hidden = $state(document.hidden);
  /** Screens that started while another tab was open. */
  let unseen = $state.raw<ReadonlySet<string>>(new Set());
  let known: string[] = [];
  /** The screens, last looked at first: two side by side are the first two. */
  let recent = $state.raw<string[]>([]);
  /** Kept on this computer, for every room. */
  const SIDE_KEY = 'otto_room_side_by_side';
  let sideBySide = $state(lsGet(SIDE_KEY) === '1');
  const sources = $derived(room.presentations ?? []);
  const source = $derived(sources.find(s => s.id === shown));
  const onView = $derived(visibleScreens(shown, recent, sources, sideBySide));
  const paired = $derived(onView.length > 1);
  const host = $derived(room.member_id === room.host_member_id);
  const alone = $derived((room.members ?? []).filter(m => m.admission === 'admitted').length < 2);
  const membersById = $derived.by(() => {
    const map = new Map<string, string>();
    for (const m of room.members ?? []) map.set(m.id, m.name);
    return map;
  });
  function screenName(s: RoomPresentation): string {
    return s.member_id === room.member_id ? 'Your screen' : `${membersById.get(s.member_id) ?? 'Participant'}’s screen`;
  }
  const tabs = $derived<TabItem[]>([
    ...(session ? [{ id: SESSION, label: 'Session' }] : []),
    ...sources.map(s => ({ id: s.id, label: screenName(s), title: s.title, signal: unseen.has(s.id) ? 'subtle' as const : undefined })),
  ]);
  $effect(() => {
    const now = sources, withSession = !!session;
    untrack(() => {
      const fresh = now.filter(s => !known.includes(s.id) && s.member_id !== room.member_id);
      const beside = sideBySide ? recent.find(id => id !== shown && now.some(s => s.id === id)) : undefined;
      const next = followTab(shown, known, now, {session: withSession, me: room.member_id, typing, beside});
      known = now.map(s => s.id);
      if (fresh.length || unseen.size) unseen = new Set([...unseen, ...fresh.map(s => s.id)].filter(id => id !== next && known.includes(id)));
      look(next);
      for (const s of fresh) announce(`${membersById.get(s.member_id) ?? 'Someone'} is sharing a screen.`);
    });
  });
  $effect(() => { onsession?.(!source); });
  function look(id: string) {
    shown = id;
    recent = recentScreens(recent, id, sources, room.member_id);
  }
  // A screen on view, in its own tab or next to another, is not news any more.
  $effect(() => {
    const now = onView;
    untrack(() => { if (now.some(id => unseen.has(id))) unseen = new Set([...unseen].filter(id => !now.includes(id))); });
  });
  function toggleSide() {
    sideBySide = !sideBySide;
    lsSet(SIDE_KEY, sideBySide ? '1' : '0');
  }
  $effect(() => { const listener = () => hidden = document.hidden; document.addEventListener('visibilitychange', listener); return () => document.removeEventListener('visibilitychange', listener); });
  // Only push subscription updates when the effective subscription set changes
  // (unrelated room snapshots like chat or annotations stay silent). Reset on
  // disconnect so reconnecting replays subscription demand.
  // The open screen comes in full, two side by side share that; the others as a
  // small picture, so that a tab shows something at once and a recap can sample
  // them. A phone gets only what is on view.
  let lastSubsKey = '';
  $effect(() => {
    if (!connected) { lastSubsKey = ''; return; }
    // Your own screen takes nothing from the connection, so it shares nothing.
    const incoming = sources.filter(s => onView.includes(s.id) && s.member_id !== room.member_id).length;
    const open: RoomSubscriptionTier = incoming > 1 ? 'grid' : 'full';
    const next = sources.map(s => ({sourceId: s.id, generation: s.generation, tier: (hidden ? 'hidden' : onView.includes(s.id) ? open : viewport.isPhone ? 'hidden' : 'preview') as RoomSubscriptionTier}));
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
{#snippet sideToggle()}<button class="btn small pair-toggle" aria-pressed={sideBySide} title="Show two screens at the same time" onclick={toggleSide}><Icon name="columns" size={12} /> Side by side</button>{/snippet}
{#if sources.length}<Tabs {tabs} value={shown} onchange={look} label={session ? 'Session and shared screens' : 'Shared screens'} idBase="room" testid="room-tabs"
  trailing={source && sources.length > 1 ? sideToggle : undefined} />{/if}
<div class="stage">
  {#if session}
    <div class="under" id="room-panel-{SESSION}" role={sources.length ? 'tabpanel' : undefined} aria-labelledby={sources.length ? `room-tab-${SESSION}` : undefined}
      aria-hidden={source ? 'true' : undefined} inert={!!source}>{@render session()}</div>
  {:else if !sources.length}
    <EmptyState variant="page" icon="people" title={alone ? 'Nobody else is here yet' : 'No screen is shared'}
      body={!alone ? 'Talk, chat or share a screen. A shared screen opens here.' : host ? 'Send an invitation. You let each person in. Then talk, chat or share a screen.' : 'You can chat now. A shared screen opens here.'} />
  {/if}
  {#if source}<div class="screens"><div class="views">
    {#each sources.filter(s => onView.includes(s.id)) as s (s.id)}
      <!-- One tab is open; the screen next to it is a region with its tab's name. -->
      <div class="screen" role={s.id === shown ? 'tabpanel' : 'region'} id="room-panel-{s.id}" aria-labelledby="room-tab-{s.id}">
        <div class="head"><strong title={s.title}>{paired ? `${screenName(s)} · ${s.title}` : s.title}</strong>
          {#if host && s.member_id !== room.member_id}<button class="btn small" onclick={() => send({type: 'stop_present', source_id: s.id})}>Stop this screen</button>{/if}
        </div>
        {#if streams.has(s.id)}
          <RoomAnnotations {room} source={s} {send}>
            <video use:streamVideo={streams.get(s.id)} muted autoplay playsinline aria-label={screenName(s)}></video>
          </RoomAnnotations>
        {:else}<p class="waiting" use:announceShown={`Waiting for the picture of ${screenName(s)}…`}>Waiting for the picture…</p>{/if}
      </div>
    {/each}
  </div></div>{/if}
</div>
<style>
  .stage { position: relative; flex: 1; min-height: 160px; min-width: 0; display: flex; flex-direction: column; }
  .under { flex: 1; min-height: 0; min-width: 0; display: flex; flex-direction: column; }
  /* Drawn over the session, like its Chat: display:none would resize the terminal. */
  .screens { position: absolute; inset: 0; z-index: var(--z-sticky); container-type: size; background: var(--bg); }
  .views { display: flex; block-size: 100%; }
  .screen { flex: 1 1 0; min-width: 0; min-height: 0; display: flex; flex-direction: column; overflow: auto; }
  .screen + .screen { border-inline-start: 1px solid var(--border); }
  /* A tall stage (a phone, a narrow window): one above the other is larger. */
  @container (orientation: portrait) {
    .views { flex-direction: column; }
    .screen + .screen { border-inline-start: 0; border-block-start: 1px solid var(--border); }
  }
  .pair-toggle { display: inline-flex; align-items: center; gap: 4px; }
  .pair-toggle[aria-pressed='true'] { background: var(--accent-soft); color: var(--accent-text); }
  .head { display: flex; align-items: center; gap: 8px; padding: 6px 12px; }
  strong { flex: 1; min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; font-size: var(--fs-s); }
  /* The picture takes all the room there is; marks follow it, whatever its shape. */
  .screen :global(.media-stage) { flex: 1 1 0; aspect-ratio: auto; min-height: 120px; }
  video { position: absolute; inset: 0; width: 100%; height: 100%; object-fit: contain; display: block; }
  .waiting { margin: auto; padding: 16px; color: var(--text-dim); }
</style>
