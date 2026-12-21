<script lang="ts">
  // Everything a thread is connected to, in one list: linked threads, a
  // delegated thread's parent and workers, its side chat and its session
  // rooms — each with its status and its actions (open, open beside,
  // message), then "Message a thread…" and "Start a room…". Shown in the
  // header's Related threads popover; replaces the old Peers tab and the
  // pane's "To:" relay bar.
  import { untrack } from 'svelte';
  import { api, isAbortError } from '../../lib/api/client';
  import type { RoomSnapshot } from '../../lib/api/room-types';
  import { ctxMenu, type MenuItem } from '../../lib/contextmenu.svelte';
  import Badge from '../../lib/components/Badge.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import ProviderIcon, { hasProviderIcon } from '../../lib/components/ProviderIcon.svelte';
  import { router } from '../../lib/router.svelte';
  import { rel } from '../../lib/stores/now.svelte';
  import { toastError } from '../../lib/toastError';
  import { recallRoom } from '../rooms/room-access'; // ui-guards: allow — shared room credential lookup
  import { openHostedRoom } from '../rooms/room-window'; // ui-guards: allow — shared native/tab room launcher
  import DescendantDirectivePanel from './DescendantDirectivePanel.svelte';
  import {
    adoptionBadgeInfo,
    formatDirectiveSummaryLine,
    summarizeDirectiveCounts,
  } from './descendantDirectives';
  import {
    collectDescendantSnapshots,
    descendantDirectives,
  } from './descendantDirectives.svelte';
  import { collectRelated } from './relatedCollect';
  import { RELATED_KIND_LABEL, relatedStatus, type RelatedRow } from './relatedThreads';
  import { messageThread, type RelaySourceGuard } from './relatedMessage';
  import { broadcastTargets, relayTargets, anyThread } from './threadRelay';
  import { threads } from './threadsStore.svelte';
  import { transcript } from '../../lib/stores/transcript.svelte';
  import { runtimeViews } from './runtime/runtimeView.svelte';
  import {
    buildRelayWithOutputDraft,
    formatRelayProvenanceBadge,
    latestRuntimeDecision,
    latestTranscriptDecision,
    mergeConstraints,
    summarizeRelayContext,
    type RelayExcerptMode,
  } from './relayContext';

  interface Props {
    threadId: string;
    onstartroom: (sessionId: string) => void;
    /** Called after an action that moves focus away (the popover closes). */
    ondone?: () => void;
  }
  let { threadId, onstartroom, ondone }: Props = $props();

  const rows = $derived(collectRelated(threadId));
  const activeDescendants = $derived(collectDescendantSnapshots(threadId));
  const latestDirective = $derived(descendantDirectives.latestFor(threadId));
  const directiveCounts = $derived(summarizeDirectiveCounts(latestDirective));
  const directiveSummary = $derived(formatDirectiveSummaryLine(latestDirective));
  let directivePanelOpen = $state(false);

  $effect(() => {
    const snaps = activeDescendants;
    const directiveId = latestDirective?.directiveId;
    if (snaps.length > 0 && directiveId) {
      untrack(() => descendantDirectives.reconcile(threadId, snaps));
    }
  });

  let rooms = $state.raw<RoomSnapshot[]>([]);
  $effect(() => {
    const ctl = new AbortController();
    void api
      .get<RoomSnapshot[]>('/rooms', ctl.signal)
      .then((list) => { if (!ctl.signal.aborted) rooms = list; })
      .catch((e) => { if (!ctl.signal.aborted && !isAbortError(e)) rooms = []; });
    return () => ctl.abort();
  });
  const ids = $derived(new Set([threadId, ...rows.map((r) => r.id)]));
  const myRooms = $derived(rooms.filter((r) => r.session_id && ids.has(r.session_id)));
  const recent = $derived(threads.peerEvents.filter((e) => e.fromSessionId === threadId || e.toSessionId === threadId).slice(0, 3));
  const relaySource = $derived.by(() => {
    const title = anyThread(threadId)?.title ?? null;
    return (
      latestRuntimeDecision(runtimeViews.projections[threadId], { threadId, threadTitle: title }) ??
      latestTranscriptDecision(transcript.peek(threadId)?.turns ?? [], { threadId, threadTitle: title })
    );
  });
  let includeOutput = $state(false);
  let excerptMode = $state<RelayExcerptMode>('lead');
  let extraConstraint = $state('');
  const extraConstraintList = $derived(
    extraConstraint
      .split('\n')
      .map((line) => line.trim())
      .filter(Boolean),
  );
  const relayCtx = $derived.by(() => {
    if (!relaySource) return null;
    return summarizeRelayContext(
      relaySource.text,
      420,
      {
        sourceThreadId: threadId,
        sourceTurnId: relaySource.turnId,
        sourceTurnNumber: relaySource.turnNumber,
      },
      { excerptMode },
    );
  });
  const effectiveConstraints = $derived(
    relayCtx ? mergeConstraints(relayCtx.constraints, extraConstraintList) : [],
  );
  const relayMetaBadge = $derived(
    relayCtx
      ? formatRelayProvenanceBadge({
          sourceTurnId: relayCtx.sourceTurnId,
          sourceTurnNumber: relayCtx.sourceTurnNumber,
          constraints: effectiveConstraints,
          omittedChars: relayCtx.omittedChars,
        })
      : '',
  );

  function buildDraftForSource(
    source: NonNullable<typeof relaySource>,
    mode: RelayExcerptMode,
    extras: readonly string[],
  ): { draft: string; contentVersion: string; turnId: string | null; turnNumber: number | null } | null {
    const summary = summarizeRelayContext(
      source.text,
      420,
      {
        sourceThreadId: threadId,
        sourceTurnId: source.turnId,
        sourceTurnNumber: source.turnNumber,
      },
      { excerptMode: mode },
    );
    if (!summary) return null;
    const merged = mergeConstraints(summary.constraints, extras);
    const title = anyThread(threadId)?.title ?? 'This thread';
    return {
      draft: buildRelayWithOutputDraft(title, summary.snippet, {
        sourceThreadId: summary.sourceThreadId ?? threadId,
        sourceTurnId: summary.sourceTurnId,
        sourceTurnNumber: summary.sourceTurnNumber,
        sourceLink: summary.sourceLink,
        omittedChars: summary.omittedChars,
        excerptMode: summary.excerptMode,
        contentVersion: summary.contentVersion,
        constraints: merged,
      }),
      contentVersion: summary.contentVersion,
      turnId: summary.sourceTurnId ?? null,
      turnNumber: summary.sourceTurnNumber ?? null,
    };
  }

  function relayTo(target: string): void {
    const mode = excerptMode;
    const extras = [...extraConstraintList];
    const built = includeOutput && relaySource ? buildDraftForSource(relaySource, mode, extras) : null;
    const sourceGuard: RelaySourceGuard | undefined = built
      ? {
          sourceThreadId: threadId,
          sourceTurnId: built.turnId,
          sourceTurnNumber: built.turnNumber,
          contentVersion: built.contentVersion,
          readCurrent: () => {
            const title = anyThread(threadId)?.title ?? null;
            const liveSource =
              latestRuntimeDecision(runtimeViews.projections[threadId], { threadId, threadTitle: title }) ??
              latestTranscriptDecision(transcript.peek(threadId)?.turns ?? [], { threadId, threadTitle: title });
            if (!liveSource) return null;
            const fresh = buildDraftForSource(liveSource, mode, extras);
            if (!fresh) return null;
            return {
              turnId: fresh.turnId,
              turnNumber: fresh.turnNumber,
              contentVersion: fresh.contentVersion,
              rebuiltInitial: fresh.draft,
            };
          },
        }
      : undefined;
    void messageThread(threadId, target, built?.draft ?? '', sourceGuard);
  }

  function open(r: RelatedRow, beside: boolean): void {
    if (r.kind === 'side') threads.openSideChat(threadId);
    else threads.selectThread(r.id, { split: beside });
    ondone?.();
  }

  function pickTarget(e: MouseEvent): void {
    const items: MenuItem[] = [
      {
        label: 'All open threads in this project',
        icon: 'send',
        pinned: true,
        hint: String(broadcastTargets(threadId).length),
        disabled: broadcastTargets(threadId).length === 0,
        title: broadcastTargets(threadId).length ? undefined : 'No other open thread in this folder',
        action: () => relayTo('broadcast'),
      },
      { separator: true, pinned: true },
      ...relayTargets(threadId).map((t) => ({ label: t.title, action: () => relayTo(t.id) })),
    ];
    ctxMenu.show(e, items, { filter: true, filterPlaceholder: 'Find a thread…', maxVisible: 12 });
  }

  async function openRoom(roomId: string): Promise<void> {
    ondone?.();
    if (recallRoom(roomId)) {
      try {
        await openHostedRoom(roomId);
        return;
      } catch (e) {
        toastError('Couldn’t open room window', e);
      }
    }
    router.go(`rooms/${roomId}`);
  }
</script>

<div class="rl" data-testid="related-threads">
  {#if rows.length === 0 && myRooms.length === 0}
    <p class="rl-empty">No other threads yet. Subagents, side chats and rooms show here.</p>
  {/if}
  {#if rows.length > 0}
    <ul class="rl-list" aria-label="Related threads">
      {#each rows as r (r.id)}
        {@const st = relatedStatus(r.status)}
        {@const dirEntry = latestDirective?.entries[r.id] ?? null}
        <li class="rl-row" data-testid="related-row-{r.id}">
          <button type="button" class="rl-main" title="Open {r.title}" onclick={() => open(r, false)}>
            <span class="rl-dot" data-tone={st.tone} aria-hidden="true"></span>
            {#if hasProviderIcon(r.provider)}<ProviderIcon provider={r.provider} size={13} />{/if}
            <span class="rl-title ellipsis" dir="auto">{r.title}</span>
            {#if dirEntry && latestDirective}
              {@const badge = adoptionBadgeInfo(dirEntry, latestDirective.revision)}
              <Badge tone={badge.tone} variant="outline" label={badge.label} title={badge.hint} />
            {/if}
            <span class="rl-meta">{RELATED_KIND_LABEL[r.kind]} · {st.text}</span>
          </button>
          {#if r.kind !== 'side'}
            <button type="button" class="icon-btn" aria-label="Open {r.title} beside" title="Open beside" onclick={() => open(r, true)}>
              <Icon name="split" size={13} />
            </button>
            <button type="button" class="icon-btn" aria-label="Message {r.title}" title={includeOutput && relayCtx ? 'Send with recent output…' : 'Send a message…'} data-testid="related-message-{r.id}" onclick={() => relayTo(r.id)}>
              <Icon name="send" size={13} />
            </button>
          {/if}
        </li>
      {/each}
    </ul>
  {/if}
  {#if myRooms.length > 0}
    <p class="rl-head">Rooms</p>
    <ul class="rl-list" aria-label="Session rooms">
      {#each myRooms as room (room.room_id)}
        <li class="rl-row">
          <button type="button" class="rl-main" title="Open the room" onclick={() => void openRoom(room.room_id)}>
            <Icon name="people" size={13} />
            <span class="rl-title ellipsis" dir="auto">{room.session_title ?? 'Session room'}</span>
            <span class="rl-meta">{room.members?.filter((m) => m.admission === 'admitted').length ?? 1}/4</span>
          </button>
        </li>
      {/each}
    </ul>
  {/if}
  {#if recent.length > 0}
    <p class="rl-head">Recent messages</p>
    <ul class="rl-list" aria-label="Recent messages between threads" data-testid="related-recent">
      {#each recent as ev (ev.id)}
        <li class="rl-msg" dir="auto"><strong>{ev.fromTitle}</strong> → {ev.toTitle} · {rel(ev.ts)}<span class="rl-sum ellipsis">{ev.summary}</span></li>
      {/each}
    </ul>
  {/if}
  {#if relayCtx}
    <div class="rl-ctx-box" data-testid="relay-context-preview">
      <label class="rl-ctx" title={relayCtx.snippet}>
        <input type="checkbox" bind:checked={includeOutput} />
        <span class="rl-ctx-body">
          <span class="rl-ctx-top">
            <span class="rl-ctx-lbl">Relay decision &amp; source turn</span>
            {#if relayMetaBadge}<span class="rl-ctx-badge" data-testid="relay-provenance-badge">{relayMetaBadge}</span>{/if}
          </span>
          <span class="rl-ctx-snip ellipsis" dir="auto">{relayCtx.preview}</span>
        </span>
      </label>
      {#if includeOutput}
        {#if relayCtx.hasMultipleParagraphs || relayCtx.omittedChars > 0}
          <div class="rl-excerpt-row" role="group" aria-label="Excerpt selection" data-testid="relay-excerpt-mode">
            <button
              type="button"
              class="btn small"
              class:primary={excerptMode === 'lead'}
              aria-pressed={excerptMode === 'lead'}
              onclick={() => (excerptMode = 'lead')}
            >Opening</button>
            <button
              type="button"
              class="btn small"
              class:primary={excerptMode === 'last_paragraph'}
              aria-pressed={excerptMode === 'last_paragraph'}
              onclick={() => (excerptMode = 'last_paragraph')}
            >Last paragraph</button>
            {#if relayCtx.omittedChars > 0}
              <span class="rl-omitted" data-testid="relay-omitted-count">{relayCtx.omittedChars} chars omitted</span>
            {/if}
          </div>
        {/if}
        {#if effectiveConstraints.length > 0}
          <ul class="rl-constraints" aria-label="Explicit constraints" data-testid="relay-constraints">
            {#each effectiveConstraints as c (c)}
              <li class="ellipsis" dir="auto" title={c}>{c}</li>
            {/each}
          </ul>
        {/if}
        <input
          type="text"
          class="rl-constraint-input"
          bind:value={extraConstraint}
          dir="auto"
          placeholder="Add explicit constraint (optional)…"
          aria-label="Add explicit constraint"
          data-testid="relay-constraint-input"
        />
      {/if}
    </div>
  {/if}
  {#if latestDirective}
    <div class="rl-dir-bar" class:held={directiveCounts.heldForReview > 0} data-testid="related-directive-summary">
      <div class="rl-dir-copy">
        <span class="rl-dir-title">Directive rev {latestDirective.revision}</span>
        <span class="rl-dir-meta">{directiveSummary}</span>
      </div>
      <button
        type="button"
        class="btn small"
        data-testid="related-directive-manage"
        onclick={() => (directivePanelOpen = true)}
      >
        {directiveCounts.heldForReview > 0 ? 'Review holds' : 'Manage'}
      </button>
    </div>
  {/if}
  <div class="rl-foot">
    {#if activeDescendants.length > 0 || latestDirective}
      <button
        type="button"
        class="btn small"
        data-testid="related-update-descendants"
        onclick={() => (directivePanelOpen = true)}
      >
        <Icon name="listCheck" size={12} />Update descendants…
      </button>
    {/if}
    <button type="button" class="btn small" aria-haspopup="menu" data-testid="related-message-any" onclick={pickTarget}>
      <Icon name="send" size={12} />{includeOutput && relayCtx ? 'Send with recent output…' : 'Send to a thread…'}
    </button>
    <button type="button" class="btn small" data-testid="related-start-room" onclick={() => { ondone?.(); onstartroom(threadId); }}>
      <Icon name="people" size={12} />Share live with people…
    </button>
  </div>
</div>

{#if directivePanelOpen}
  <DescendantDirectivePanel
    parentThreadId={threadId}
    onclose={() => (directivePanelOpen = false)}
    oninspect={(id) => {
      threads.selectThread(id, { split: true });
      ondone?.();
    }}
  />
{/if}

<style>
  .rl {
    display: flex;
    flex-direction: column;
    gap: 4px;
    min-inline-size: 0;
  }
  .rl-empty {
    margin: 4px 6px;
    color: var(--text-dim);
    font-size: var(--fs-s);
  }
  .rl-head {
    margin: 6px 6px 0;
    color: var(--text-dim);
    font-size: var(--fs-xs);
    font-weight: 600;
  }
  .rl-list {
    margin: 0;
    padding: 0;
    list-style: none;
    display: flex;
    flex-direction: column;
  }
  .rl-row {
    display: flex;
    align-items: center;
    gap: 2px;
    min-inline-size: 0;
  }
  .rl-main {
    flex: 1;
    display: flex;
    align-items: center;
    gap: 8px;
    min-inline-size: 0;
    min-block-size: 32px;
    padding-inline: 6px;
    border: 0;
    border-radius: var(--radius-s);
    background: transparent;
    color: var(--text);
    font: inherit;
    font-size: var(--fs-s);
    text-align: start;
    cursor: pointer;
  }
  .rl-main:hover {
    background: var(--hover);
  }
  .rl-main:focus-visible {
    outline: 2px solid var(--accent-text);
    outline-offset: -2px;
  }
  .rl-title {
    flex: 1;
    min-inline-size: 0;
  }
  .rl-meta {
    flex: none;
    color: var(--text-dim);
    font-size: var(--fs-xs);
  }
  .rl-dot {
    inline-size: 7px;
    block-size: 7px;
    border-radius: 50%;
    background: var(--text-dim);
    flex: none;
  }
  .rl-dot[data-tone='live'] {
    background: var(--info);
  }
  .rl-dot[data-tone='ask'] {
    background: var(--warning);
  }
  .rl-dot[data-tone='idle'] {
    background: var(--success);
  }
  .rl-msg {
    display: flex;
    flex-direction: column;
    padding: 4px 6px;
    color: var(--text-dim);
    font-size: var(--fs-xs);
    min-inline-size: 0;
  }
  .rl-sum {
    color: var(--text);
  }
  .rl-ctx-box {
    display: flex;
    flex-direction: column;
    gap: 6px;
    margin: 4px 6px 0;
    padding: 6px 8px;
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    background: var(--surface-2);
    font-size: var(--fs-xs);
    min-inline-size: 0;
  }
  .rl-ctx {
    display: flex;
    align-items: flex-start;
    gap: 8px;
    cursor: pointer;
    min-inline-size: 0;
  }
  .rl-ctx input {
    margin-block-start: 2px;
    flex: none;
  }
  .rl-ctx-body {
    display: flex;
    flex-direction: column;
    gap: 2px;
    min-inline-size: 0;
    flex: 1;
  }
  .rl-ctx-top {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 6px;
    min-inline-size: 0;
  }
  .rl-ctx-lbl {
    font-weight: 500;
    color: var(--text);
  }
  .rl-ctx-badge {
    flex: none;
    padding-block: 2px;
    padding-inline: 6px;
    border-radius: var(--radius-s);
    background: var(--surface-3);
    color: var(--text-dim);
    font-size: var(--fs-xs);
  }
  .rl-dir-bar {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
    margin: 4px 6px 0;
    padding: 6px 8px;
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    background: var(--surface-2);
    font-size: var(--fs-xs);
  }
  .rl-dir-bar.held {
    border-color: var(--warning);
    background: var(--warning-soft);
  }
  .rl-dir-copy {
    display: flex;
    flex-direction: column;
    gap: 2px;
    min-inline-size: 0;
    flex: 1;
  }
  .rl-dir-title {
    font-weight: 600;
    color: var(--text);
  }
  .rl-dir-meta {
    color: var(--text-dim);
  }
  .rl-ctx-snip {
    color: var(--text-dim);
  }
  .rl-excerpt-row {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 6px;
  }
  .rl-omitted {
    margin-inline-start: auto;
    color: var(--text-dim);
    font-size: var(--fs-xs);
  }
  .rl-constraints {
    margin: 0;
    padding-inline-start: 18px;
    display: flex;
    flex-direction: column;
    gap: 2px;
    color: var(--text-dim);
    min-inline-size: 0;
  }
  .rl-constraint-input {
    inline-size: 100%;
    padding-block: 4px;
    padding-inline: 6px;
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    background: var(--bg);
    color: var(--text);
    font: inherit;
    font-size: var(--fs-xs);
  }
  .rl-constraint-input:focus {
    outline: 2px solid var(--accent-text);
    outline-offset: -1px;
  }
  .rl-foot {
    display: flex;
    flex-wrap: wrap;
    gap: 6px;
    padding: 6px 6px 2px;
    border-block-start: 1px solid var(--border);
    margin-block-start: 4px;
  }
  @media (pointer: coarse) {
    .rl-main {
      min-block-size: var(--hit-min);
    }
  }
</style>
