<script lang="ts">
  import { safeJsonParseResult } from '../../lib/safeJson';
  import { getDateTimeFormat } from '../../lib/intlCache';
  import { toastError } from '../../lib/toastError';
  // The approval queue of the Requests tab — dangerous tool calls and
  // `otto.ask_human_approval` requests waiting on a human. A card says the
  // decision in words; the redacted args are one click away (never the full/secret
  // values; the server binds the hash of the FULL args). Approve/Deny with the
  // card's one optional note (Deny does not ask a second time). The requester
  // cannot approve their own DIRECT request (enforced server-side) — but a request raised by their own agent session /
  // MCP client on their behalf is exactly what they're meant to decide, since
  // every Otto session authorizes as its owner (mirrors
  // `AGENT_REQUESTER_KINDS` in crates/otto-state/src/mcp_control.rs). Polls
  // every few seconds and on tab refocus so a new pending request appears
  // without a manual reload. "Approve & always allow…" on an `otto.*` tool
  // call opens the auto-approve rule form prefilled with that tool and the
  // requesting session (else its workspace), then approves this request.
  import { tick, type Snippet } from 'svelte';
  import { router } from '../../lib/router.svelte';
  import { argsLine } from './mcpHome';
  import { requestHeading } from './requestWords';
  import { resourceAccess } from '../../lib/stores/resource-access.svelte';
  import { auth } from '../../lib/stores/auth.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import AgentByline from '../../lib/components/AgentByline.svelte';
  import ApprovalActions from '../../lib/components/ApprovalActions.svelte';
  import Badge from '../../lib/components/Badge.svelte';
  import EmptyState from '../../lib/components/EmptyState.svelte';
  import { sentenceCase } from '../../lib/labels';
  import LoadState from '../../lib/components/LoadState.svelte';
  import { loadErrorText } from '../../lib/loadError';
  import { mcpCpApi } from '../../lib/api/mcp';
  import { api, ApiError } from '../../lib/api/client';
  import { openInThreads } from '../../lib/runtimeThreadPort';
  import { EVENT_COMPLETE_SAFETY_MS } from '../../lib/live';
  import { pageLiveQuery } from '../../lib/pagePoll.svelte';
  import { usePageActive } from '../../lib/pageActive.svelte';
  const pageActive = usePageActive();
  import { toasts } from '../../lib/toast.svelte';
  import { ws } from '../../lib/stores/workspace.svelte';
  import { rel } from '../../lib/stores/now.svelte';
  import type { McpApproval, McpApprovalCursor, McpAutoApproveList } from '../../lib/api/types';
  import McpPill from './McpPill.svelte';
  import ApprovalDecided from './ApprovalDecided.svelte';
  import AutoApproveForm from './AutoApproveForm.svelte';
  import { mcpCpExtraApi } from './cp-api';
  import NeedsYouLink from '../home/LazyNeedsYouLink.svelte';
  import { userLabel } from '../../lib/userLabel';
  import { scrollBehavior } from '../../lib/motion';
  import { approvalTriageAction } from './approvalKeys';
  import { asPersonTeam, canOfferRule, slackBotTool, workflowApproval } from '../../lib/mcpApprovals';
  import { slackMessage } from '../../lib/slackMessage';
  import SlackMessage from './SlackMessage.svelte';
  import SlackAsMeOffer from './SlackAsMeOffer.svelte';
  import SlackRuleCheck from './SlackRuleCheck.svelte';
  import WorkflowChanges from './WorkflowChanges.svelte';
  import type { MemberEntry } from '../../lib/api/types';

  let {
    server, servers, onback,
    pendingApprovals,
    pendingApprovalsError,
    pendingTotalCount,
    pendingHasMore,
    pendingNextOffset,
    pendingNextCursor,
    ondecided,
    refreshKey = 0,
    calm,
  }: {
    server?: string;
    servers?: readonly { id: string; name: string }[];
    onback?: () => void;
    pendingApprovals?: McpApproval[] | null;
    pendingApprovalsError?: string | null;
    pendingTotalCount?: number;
    pendingHasMore?: boolean;
    pendingNextOffset?: number;
    pendingNextCursor?: McpApprovalCursor | null;
    ondecided?: () => void;
    refreshKey?: number;
    /** Shown when nothing waits, in place of the plain empty state. */
    calm?: Snippet;
  } = $props();

  const APPR_TIME_FMT = getDateTimeFormat(undefined, {
    year: 'numeric',
    month: 'numeric',
    day: 'numeric',
    hour: 'numeric',
    minute: '2-digit',
    second: '2-digit',
  });
  function formatApprTime(ts: string): string {
    const d = new Date(ts);
    return Number.isNaN(d.getTime()) ? ts : APPR_TIME_FMT.format(d);
  }
  let ownApprovals = $state.raw<McpApproval[]>([]);
  let ownLoading = $state(false);
  /** Failed load — inline with Retry, never the empty state. */
  let ownLoadError = $state<string | null>(null);
  let extraPending = $state.raw<McpApproval[]>([]);
  let extraOffset = $state<number | null>(null);
  let extraCursor = $state<McpApprovalCursor | null>(null);
  let extraHasMore = $state<boolean | null>(null);
  let ownHasMore = $state(false);
  let ownNextOffset = $state(0);
  let ownCursor = $state<McpApprovalCursor | null>(null);
  /** Bumped whenever the paged list is reset (filter flip, shared reload): a
   *  "Load more" page still in flight from before belongs to another list. */
  let pageGen = 0;
  let moreSeq = 0;
  function resetExtra(): void {
    pageGen++;
    moreSeq++;
    loadingMore = false;
    extraPending = [];
    extraOffset = null;
    extraCursor = null;
    extraHasMore = null;
  }
  let loadingMore = $state(false);
  let busy = $state<Record<string, 'approve' | 'deny'>>({});
  let notes = $state<Record<string, string>>({});
  let showAll = $state(false);

  const useSharedPending = $derived(!showAll && pendingApprovals !== undefined);
  const loaded = $derived.by(() => {
    if (!useSharedPending) return ownApprovals;
    const base = pendingApprovals ?? [];
    if (extraPending.length === 0) return base;
    const seen = new Set(base.map((a) => a.id));
    return [...base, ...extraPending.filter((a) => !seen.has(a.id))];
  });
  // Keep triage keyboard shortcuts, row count and any extra pages on the same scope.
  const approvals = $derived(server ? loaded.filter(a => a.server_id === server) : loaded);
  const loading = $derived(useSharedPending ? pendingApprovals === null && !pendingApprovalsError : ownLoading);
  const loadError = $derived(useSharedPending ? (pendingApprovalsError ?? null) : ownLoadError);
  const hasMore = $derived(useSharedPending ? (extraHasMore ?? pendingHasMore ?? false) : ownHasMore);
  const displayCount = $derived(
    !server && !showAll && pendingTotalCount != null ? pendingTotalCount : approvals.length,
  );

  const AGENT_REQUESTER_KINDS = ['mcp_server', 'gateway', 'agent'];
  const requesterMayDecide = (a: McpApproval): boolean => AGENT_REQUESTER_KINDS.includes(a.requested_by_kind ?? '');
  const canDecide = (a: McpApproval): boolean => {
    // Not your own direct request (an agent raising it on your behalf is fine)…
    const allowedRequester = a.requested_by !== auth.me?.id || requesterMayDecide(a);
    // …and approve access on the server (or MCP admin for server-less asks).
    const hasAccess = a.server_id
      ? resourceAccess.can('mcp_server', a.server_id, 'approve', 'mcp', 'admin', a.tool ?? undefined)
      : auth.can('mcp', 'admin');
    return allowedRequester && hasAccess;
  };
  const loadedCaps = new Set<string>();
  $effect(() => {
    for (const approval of approvals) {
      if (approval.status !== 'pending' || !approval.server_id) continue;
      const key = `${approval.server_id}:${approval.tool ?? ''}`;
      if (loadedCaps.has(key)) continue;
      loadedCaps.add(key);
      void resourceAccess.load('mcp_server', approval.server_id, approval.tool ?? undefined);
    }
  });
  /** Why Approve/Deny is greyed out — a disabled button never goes unexplained. */
  const decideBlockedReason = (a: McpApproval): string =>
    a.requested_by === auth.me?.id && !requesterMayDecide(a)
      ? 'You raised this request yourself — another admin has to decide it'
      : 'You don’t have approve access to this server';

  /** The approval whose "always allow" rule form is open, with the catalog it needs. */
  let allowFor = $state<{ approval: McpApproval; catalog: McpAutoApproveList['categories'] } | null>(null);
  let allowLoading = $state<string | null>(null);
  /** Only governed `otto.*` tool calls can be covered by an auto-approve rule. */
  const canAlwaysAllow = (a: McpApproval): boolean =>
    canOfferRule(a) && canDecide(a);
  const sessionTitle = (id: string): string | null =>
    ws.getSession(id)?.title ?? null;
  /** Members of every workspace an approval came from, fetched once per
   *  workspace: the names behind "requested by" / "decided by" (an id is never
   *  primary text — the full one stays in a `title`). A failed fetch leaves the
   *  shortened id. */
  let members = $state.raw<MemberEntry[]>([]);
  const membersFetched = new Set<string>();
  $effect(() => {
    for (const a of approvals) {
      const w = a.workspace_id;
      if (!w || membersFetched.has(w)) continue;
      membersFetched.add(w);
      mcpCpExtraApi
        .members(w)
        .then((m) => (members = [...members, ...m]))
        .catch(() => {
          membersFetched.delete(w);
        });
    }
  });
  const who = (id: string | null | undefined): string => userLabel(id, auth.me?.id, members);
  const requesterLabel = (a: McpApproval): string => who(a.requested_by);

  let allowSeq = 0;

  async function openAlwaysAllow(a: McpApproval): Promise<void> {
    const seq = ++allowSeq;
    allowLoading = a.id;
    try {
      const list = await mcpCpExtraApi.autoApproveRules();
      if (seq !== allowSeq) return;
      allowFor = { approval: a, catalog: list.categories };
    } catch (e) {
      if (seq === allowSeq) toastError('Couldn’t load the auto-approve catalog', e);
    } finally {
      if (seq === allowSeq) allowLoading = null;
    }
  }

  async function openSession(id: string): Promise<void> {
    // Structured threads aren't in the PTY list. Resolve an unfamiliar
    // requester on click, never once per card on each queue refresh.
    if (!ws.getSession(id)) {
      const from = location.hash;
      try {
        const thread = await api.get<{ id: string }>(`/runtime-sessions/${encodeURIComponent(id)}`);
        if (from !== location.hash) return;
        if (thread?.id === id) return openInThreads(id);
      } catch (e) {
        if (from !== location.hash) return;
        if (!(e instanceof ApiError && e.status === 404)) {
          toastError('Couldn’t open the requesting session', e);
          return;
        }
      }
    }
    ws.navigateToSession(id);
  }

  let loadSeq = 0;
  async function load(): Promise<boolean> {
    if (useSharedPending) {
      resetExtra();
      ondecided?.();
      return true;
    }
    const seq = ++loadSeq;
    ownLoading = true;
    try {
      const page = await mcpCpExtraApi.approvalsPaged({
        status: showAll ? undefined : 'pending',
        limit: 200,
        offset: 0,
      });
      if (seq !== loadSeq) return true; // a newer load (filter flip) owns the view
      ownApprovals = page.rows;
      ownNextOffset = page.next_offset;
      ownCursor = page.next_cursor ?? null;
      ownHasMore = page.has_more;
      ownLoadError = null;
      return true;
    } catch (e) {
      if (seq === loadSeq) ownLoadError = loadErrorText(e);
      return false;
    } finally {
      if (seq === loadSeq) ownLoading = false;
    }
  }

  async function loadMore(): Promise<void> {
    if (loadingMore || !hasMore) return;
    loadingMore = true;
    // The list this page is for: a filter flip / reset meanwhile drops it.
    const shared = useSharedPending, gen = pageGen, seq = ++moreSeq;
    try {
      // Keyset cursor when the server sends one (decided/expired rows can't
      // shift it); offset paging otherwise.
      const page = await mcpCpExtraApi.approvalsPaged({
        status: showAll ? undefined : 'pending',
        limit: 200,
        ...(shared
          ? { offset: extraOffset ?? pendingNextOffset ?? 200, cursor: extraOffset === null ? pendingNextCursor : extraCursor }
          : { offset: ownNextOffset, cursor: ownCursor }),
      });
      if (seq !== moreSeq || gen !== pageGen || shared !== useSharedPending) return;
      if (shared) {
        const seen = new Set([...(pendingApprovals ?? []), ...extraPending].map((a) => a.id));
        extraPending = [...extraPending, ...page.rows.filter((r) => !seen.has(r.id))];
        extraOffset = page.next_offset;
        extraCursor = page.next_cursor ?? null;
        extraHasMore = page.has_more;
      } else {
        const seen = new Set(ownApprovals.map((a) => a.id));
        ownApprovals = [...ownApprovals, ...page.rows.filter((r) => !seen.has(r.id))];
        ownNextOffset = page.next_offset;
        ownCursor = page.next_cursor ?? null;
        ownHasMore = page.has_more;
      }
    } catch (e) {
      if (seq === moreSeq && gen === pageGen && shared === useSharedPending) {
        toastError('Couldn’t load more approvals', e);
      }
    } finally {
      if (seq === moreSeq && gen === pageGen && shared === useSharedPending) loadingMore = false;
    }
  }

  // Event-fed when `showAll` is active or no shared pending feed is passed.
  $effect(() => {
    if (useSharedPending) {
      // A failed first page also invalidates older pages and their decisions.
      void pendingApprovalsError;
      resetExtra();
      return;
    }
    pageGen++;
    moreSeq++;
    loadingMore = false;
    void showAll; // re-load when the filter flips
    void refreshKey;
    const p = pageLiveQuery({ run: () => load(), on: ['mcp_approval_changed'], fallbackMs: 5000, safetyMs: EVENT_COMPLETE_SAFETY_MS }, pageActive);
    const onFocus = (): void => { if (pageActive()) p.now(); };
    window.addEventListener('focus', onFocus);
    return () => {
      p.stop();
      window.removeEventListener('focus', onFocus);
    };
  });

  async function restoreFocusAfterDecision(wasFocused: boolean, oldIdx: number): Promise<void> {
    if (!wasFocused || !queueEl) return;
    await tick();
    const nextId = pendingIds[Math.min(oldIdx, pendingIds.length - 1)] ?? pendingIds[0] ?? null;
    if (nextId) {
      const escaped = typeof CSS !== 'undefined' && typeof CSS.escape === 'function' ? CSS.escape(nextId) : nextId;
      const el = queueEl.querySelector<HTMLElement>(`[data-approval-id="${escaped}"]`);
      if (el) {
        focusedId = nextId;
        el.focus({ preventScroll: true });
        return;
      }
    }
    queueEl.focus({ preventScroll: true });
  }

  async function decide(a: McpApproval, approved: boolean, reason?: string | null): Promise<void> {
    if (!canDecide(a)) return;
    const wasFocused = !!queueEl && queueEl.contains(document.activeElement);
    const oldIdx = pendingIds.indexOf(a.id);
    busy = { ...busy, [a.id]: approved ? 'approve' : 'deny' };
    try {
      await mcpCpApi.cpDecide(a.id, { approved, note: reason?.trim() || notes[a.id]?.trim() || null });
      const nextNotes = { ...notes };
      delete nextNotes[a.id];
      notes = nextNotes;
      toasts.success(approved ? 'Approved' : 'Denied', a.title);
      // The shared reload refreshes only the first page: a decided card from a
      // "Load more" page must not stay pending with live buttons.
      extraPending = extraPending.filter((x) => x.id !== a.id);
      ondecided?.();
      if (!useSharedPending) await load();
      await restoreFocusAfterDecision(wasFocused, oldIdx);
    } catch (e) {
      toastError('Couldn’t record the decision', e);
    } finally {
      const n = { ...busy };
      delete n[a.id];
      busy = n;
    }
  }

  /** Who raised the request, in words (`mcp_server` → “MCP server”). */
  const requesterKindLabel = (kind: string): string =>
    ({ mcp_server: 'MCP server', gateway: 'Gateway', agent: 'Agent', user: 'Person' })[kind] ?? sentenceCase(kind);

  function prettyArgs(json: string): string {
    const parsed = safeJsonParseResult(json);
    return parsed.ok ? JSON.stringify(parsed.value, null, 2) : json;
  }

  let queueEl = $state<HTMLDivElement | null>(null);
  let focusedId = $state<string | null>(null);
  const pendingIds = $derived(approvals.filter((a) => a.status === 'pending').map((a) => a.id));
  $effect(() => {
    if (pendingIds.length === 0) {
      focusedId = null;
    } else if (!focusedId || !pendingIds.includes(focusedId)) {
      focusedId = pendingIds[0];
    }
  });

  // A link can name one request (#/mcp/home/<id>, from Home and Needs you).
  // Wait for a fresh first page and consume the link once, so a retry or a tab
  // change cannot bring it back.
  $effect(() => {
    const [module, section, wanted] = router.parts;
    if (module !== 'mcp' || (section !== 'home' && section !== 'requests') || !wanted || !pendingApprovals) return;
    const found = pendingApprovals.some((a) => a.id === wanted);
    router.replace('mcp/requests');
    if (!found) {
      toasts.info('This request is no longer in the pending list.');
      return;
    }
    showAll = false;
    focusedId = wanted;
    void tick().then(() => {
      const el = queueEl?.querySelector<HTMLElement>(`[data-approval-id="${CSS.escape(wanted)}"]`);
      el?.scrollIntoView({ block: 'nearest' });
      el?.focus({ preventScroll: true });
    });
  });

  // Codex UX #124: scope J/K/A/D triage shortcuts strictly to when focus is
  // inside the ApprovalsTab queue container (never global window listeners
  // that could approve/deny while typing or interacting elsewhere).
  function onTriageKey(ev: KeyboardEvent): void {
    if (!queueEl || !queueEl.contains(document.activeElement)) return;
    const activeCardEl = (document.activeElement as HTMLElement | null)?.closest<HTMLElement>('[data-approval-id]');
    const activeCardId = activeCardEl?.dataset.approvalId ?? null;
    const action = approvalTriageAction(ev, pendingIds, focusedId, {
      modalOpen: !!allowFor,
      activeCardId,
      canDecideId: (id) => {
        const row = approvals.find((x) => x.id === id);
        return !!row && canDecide(row) && !busy[id];
      },
    });
    if (!action) return;
    ev.preventDefault();
    if (action.kind === 'select') {
      focusedId = action.id;
      const escaped = typeof CSS !== 'undefined' && typeof CSS.escape === 'function' ? CSS.escape(action.id) : action.id;
      const el = queueEl.querySelector<HTMLElement>(`[data-approval-id="${escaped}"]`);
      el?.scrollIntoView({ block: 'nearest', behavior: scrollBehavior() });
      el?.focus({ preventScroll: true });
      return;
    }
    const row = approvals.find((x) => x.id === action.id);
    if (!row) return;
    void decide(row, action.kind === 'approve');
  }
  $effect(() => {
    const el = queueEl;
    if (!el) return;
    el.addEventListener('keydown', onTriageKey);
    return () => el.removeEventListener('keydown', onTriageKey);
  });
</script>

<div
  class="appr"
  data-testid="mcp-approvals"
  role="region"
  aria-label="Approvals queue"
  tabindex="-1"
  bind:this={queueEl}
>
  <div class="bar">
    {#if server}<button type="button" class="btn small" onclick={onback}>Back to servers</button>{/if}
    <h2>{showAll ? 'All requests' : 'Waiting for you'}{server ? ' · ' + (servers?.find(s => s.id === server)?.name ?? server) : ''}</h2>
    {#if !loading && !loadError}
      <Badge tone={!showAll && displayCount > 0 ? 'warn' : 'neutral'}>
        <span class="num">{displayCount} {server && hasMore ? 'loaded' : showAll ? 'total' : 'pending'}</span>
      </Badge>
    {/if}
    {#if pendingIds.length > 0}
      <span class="kbd-hint" data-testid="mcp-approvals-kbd" aria-label="Keyboard shortcuts: J and K select while the queue is focused, A approves and D denies the request that has the focus">
        <kbd>J</kbd>/<kbd>K</kbd> select · <kbd>A</kbd> approve · <kbd>D</kbd> deny (when focused)
      </span>
    {/if}
    <span class="grow"></span>
    <!-- MCP approvals are one source; the canonical inbox joins all — S20-07. -->
    <NeedsYouLink />
    <label class="check">
      <input type="checkbox" bind:checked={showAll} />
      <span>Show decided too</span>
    </label>
    <button class="icon-btn" type="button" onclick={() => void load()} title="Refresh approvals" aria-label="Refresh approvals" data-icon="refresh" data-label="Refresh" data-overflow="1"><Icon name="refresh" size={13} /></button>
  </div>

  <!-- One wrapper owns every state: skeleton on first load, inline error + Retry,
       and — when a REFRESH fails with approvals on screen — the stale bar, so a
       security queue never silently shows old data as current. -->
  <div class="state" data-testid={loadError && !approvals.length ? 'mcp-outage' : undefined}>
  <LoadState what="approvals" {loading} error={loadError} empty={approvals.length === 0} onretry={() => void load()}>
    {#snippet emptyView()}
      {#if calm && !server && !showAll}{@render calm()}{:else}
      <EmptyState variant="panel" icon="check" title={server && hasMore ? 'No match on the pages loaded so far' : showAll ? 'No approvals yet' : 'No pending approvals'} />
      {/if}
    {/snippet}
    <div class="list">
      {#each approvals as a (a.id)}
        {@const post = slackMessage(a)}
        {@const workflow = workflowApproval(a)}
        <div
          class="ap-card"
          class:triage-focus={a.status === 'pending' && a.id === focusedId}
          data-approval-id={a.id}
          data-testid="mcp-approval"
          tabindex="-1"
          onfocusin={() => { if (a.status === 'pending') focusedId = a.id; }}
        >
          <div class="chead">
            <span class="chip">{a.kind === 'human_ask' ? 'Human ask' : 'Tool call'}</span>
            <h3 class="title" title={a.title} dir="auto">{requestHeading(a)}</h3>
            {#if a.risk_label}<McpPill kind="risk" value={a.risk_label} small />{/if}
            <McpPill kind="status" value={a.status} small />
            <span class="grow"></span>
            <span class="when" title={formatApprTime(a.created_at)}>{rel(a.created_at)}</span>
          </div>
          <div class="meta">
            {#if a.server_name || a.tool}
              <span class="route mono" dir="ltr">{a.server_id || !a.tool ? `${a.server_name ?? '—'}${a.tool ? ' → ' : ''}` : ''}{argsLine(a)}</span>
            {/if}
            {#if a.requested_by_session_id}
              {@const sid = a.requested_by_session_id}
              <span class="by" title={a.requested_by ?? undefined}>
                from session
                <button class="link" type="button" onclick={() => void openSession(sid)} title="Open the requesting session" data-testid="mcp-approval-session">
                  {sessionTitle(sid) ?? `${sid.slice(0, 8)}…`}
                </button>
                ·
                {#if requesterMayDecide(a)}<AgentByline name={requesterLabel(a)} />{:else}{requesterLabel(a)}{/if}
              </span>
            {:else if a.requested_by}
              <span class="by" title={a.requested_by}>
                requested by
                {#if requesterMayDecide(a)}<AgentByline name={requesterLabel(a)} />{:else}{requesterLabel(a)}{/if}
                {a.requested_by_kind ? ` (${requesterKindLabel(a.requested_by_kind)})` : ''}
              </span>
            {/if}
            {#if a.expires_at}<span class="by" title={formatApprTime(a.expires_at)}>expires {rel(a.expires_at)}</span>{/if}
          </div>
          {#if post}
            <SlackMessage {post} raw={prettyArgs(a.args_redacted_json)} />
          {:else if workflow}
            <WorkflowChanges {workflow} />
          {:else}
            {#if a.detail}<p class="detail">{a.detail}</p>{/if}
            {#if a.args_redacted_json && a.args_redacted_json !== '{}'}
              <details class="raw">
                <summary>Raw arguments</summary>
                <pre class="args">{prettyArgs(a.args_redacted_json)}</pre>
              </details>
            {/if}
          {/if}
          {#if a.tool && a.workspace_id && slackBotTool(a.tool) && auth.can('mcp', 'admin') &&
            (canAlwaysAllow(a) || (a.status === 'pending' && a.kind === 'tool_call' && a.server_name === 'otto' &&
              !a.server_id && a.risk_label === 'sensitive' && a.requested_by === auth.me?.id))}
            {@const team = asPersonTeam(a)}
            {#if team}<SlackAsMeOffer tool={a.tool} {team} />{/if}
            <SlackRuleCheck tool={a.tool} approval={a} />
          {/if}

          {#if a.status === 'pending'}
            <div class="actions">
              <input
                class="note"
                placeholder="Optional note for the audit log"
                aria-label="Decision note (optional)"
                value={notes[a.id] ?? ''}
                oninput={(e) => (notes = { ...notes, [a.id]: (e.currentTarget as HTMLInputElement).value })}
              />
              <ApprovalActions
                busy={busy[a.id] ?? null}
                disabled={!canDecide(a)}
                disabledReason={decideBlockedReason(a)}
                denyTarget="this {a.kind === 'human_ask' ? 'request' : 'tool call'}"
                askReason={false}
                onapprove={() => decide(a, true)}
                ondeny={(reason) => decide(a, false, reason)}
              >
                {#snippet extra()}
                  {#if canAlwaysAllow(a)}
                    <button
                      class="btn small"
                      disabled={busy[a.id] !== undefined || allowLoading === a.id}
                      title="Approve this call and stop asking for {a.tool} — opens the auto-approve rule form"
                      data-testid="mcp-approve-always"
                      onclick={() => void openAlwaysAllow(a)}
                    >
                      {allowLoading === a.id ? '…' : 'Approve & always allow…'}
                    </button>
                  {/if}
                {/snippet}
              </ApprovalActions>
            </div>
          {:else}
            <ApprovalDecided approval={a} {who} />
          {/if}
        </div>
      {/each}
    </div>
  </LoadState>
  </div>
  {#if !loading && !loadError && hasMore}
    <div class="more-bar">
      <button class="btn small" disabled={loadingMore} onclick={() => void loadMore()}>
        {loadingMore ? 'Loading more…' : 'Load more'}
      </button>
    </div>
  {/if}
</div>

{#if allowFor}
  {@const a = allowFor.approval}
  {@const sid = a.requested_by_session_id ?? null}
  <AutoApproveForm
    catalog={allowFor.catalog}
    preset={{ kind: 'tool', target: a.tool ?? '' }}
    presetScope={sid
      ? { scope: 'session', session_id: sid, session_label: sessionTitle(sid) ?? `Session ${sid.slice(0, 8)}…` }
      : a.workspace_id
        ? { scope: 'workspace', workspace_id: a.workspace_id }
        : null}
    title="Approve & always allow {a.tool}"
    saveLabel="Create rule & approve"
    onclose={() => (allowFor = null)}
    onsaved={() => decide(a, true)}
  />
{/if}

<style>
  .state {
    display: contents;
  }
  .appr {
    display: flex;
    flex-direction: column;
    min-height: 0;
  }
  .bar {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 10px;
    padding: 10px 14px;
    border-block-end: 1px solid var(--separator);
  }
  h2 {
    overflow-wrap: anywhere;
    margin: 0;
    font-size: var(--fs-l);
    font-weight: 600;
  }
  .grow {
    flex: 1;
  }
  .check {
    display: flex;
    align-items: center;
    gap: 6px;
    font-size: var(--fs-m);
    color: var(--text);
  }
  .list {
    padding: 12px;
    display: flex;
    flex-direction: column;
    gap: 10px;
  }
  .ap-card {
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    background: var(--surface);
    padding: 10px 12px;
  }
  .chead {
    display: flex;
    align-items: center;
    gap: 8px;
    flex-wrap: wrap;
  }
  .raw {
    margin-block-start: var(--sp-4);
    font-size: var(--fs-s);
  }
  .raw summary {
    inline-size: fit-content;
    color: var(--text-dim);
    cursor: pointer;
  }
  .title {
    margin: 0;
    min-inline-size: 0;
    overflow-wrap: anywhere;
    font-size: var(--fs-m);
    font-weight: 600;
  }
  .when {
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .meta {
    display: flex;
    gap: 12px;
    flex-wrap: wrap;
    margin-top: 6px;
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  .route {
    color: var(--text);
  }
  .mono {
    font-family: var(--font-mono);
  }
  .detail {
    margin: 8px 0 0;
    font-size: var(--fs-m);
    color: var(--text);
  }
  .args {
    margin: 8px 0 0;
    font-family: var(--font-mono);
    font-size: var(--fs-s);
    background: var(--bg);
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    padding: 8px;
    max-height: 220px;
    overflow: auto;
    white-space: pre-wrap;
    word-break: break-word;
  }
  .actions {
    display: flex;
    align-items: center;
    gap: 8px;
    margin-top: 10px;
  }
  .note {
    flex: 1;
    background: var(--bg);
    border: 1px solid var(--control-border);
    border-radius: var(--radius-s);
    color: var(--text);
    padding: 6px 8px;
    font-size: var(--fs-m);
  }
  .link {
    background: none;
    border: none;
    padding: 0;
    color: var(--accent-text);
    font: inherit;
    cursor: pointer;
    text-decoration: underline;
  }
  .link:focus-visible {
    outline: 2px solid var(--accent-text);
    outline-offset: 2px;
  }
  .kbd-hint {
    font-size: var(--fs-xs);
    color: var(--text-dim);
    display: inline-flex;
    align-items: center;
    gap: 4px;
  }
  .kbd-hint kbd {
    font-family: var(--font-mono);
    font-size: var(--fs-xs);
    padding: 0 4px;
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    background: var(--surface-2);
    color: var(--text);
  }
  .more-bar {
    display: flex;
    justify-content: center;
    padding: 8px 14px 12px;
  }
  .appr:focus-within .triage-focus {
    border-color: var(--accent-line-strong);
    box-shadow: 0 0 0 1px var(--accent-line-strong);
  }
  @media (max-width: 640px) {
    .kbd-hint { display: none; }
    .actions { flex-wrap: wrap; }
    .actions .note { flex-basis: 100%; }
  }
  @media (pointer: coarse) {
    .actions :global(.btn),
    .raw summary { min-block-size: 44px; align-content: center; }
  }
</style>
