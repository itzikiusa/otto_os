<script lang="ts">
  import { safeJsonParseResult } from '../../lib/safeJson';
  // The MCP Control Plane's landing (#/mcp): what needs you first — each
  // waiting approval as an inbox row (who asks, the request in words, what it
  // will do) with Approve as the one primary and Deny beside it — and, when
  // nothing waits, four sentences in the reading column with one link each
  // (mcpHome.ts). On a phone a row opens a bottom sheet with 44 px actions.
  // It reads the pending approvals and servers the page loads; the tool
  // catalog, the auto-approve rules and the denied requests are its own three.
  // One notice line for an outage, one Retry.
  import { untrack } from 'svelte';
  import LazyMount from '../../lib/components/LazyMount.svelte';
  import { lazyComponent } from '../../lib/lazy-component.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import InboxFold from '../../lib/components/InboxFold.svelte';
  import InboxRow from '../../lib/components/InboxRow.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import DetailPane from '../../lib/components/side/DetailPane.svelte';
  import { mcpCpApi } from '../../lib/api/mcp';
  import type { McpApproval, McpOttoServerStatus, McpServerDetail } from '../../lib/api/types';
  import { loadErrorText } from '../../lib/loadError';
  import { router } from '../../lib/router.svelte';
  import { resourceAccess } from '../../lib/stores/resource-access.svelte';
  import { auth } from '../../lib/stores/auth.svelte';
  import { rel } from '../../lib/stores/now.svelte';
  import { plural } from '../../lib/plural';
  import { ws } from '../../lib/stores/workspace.svelte';
  import { waitingWord, wordTone } from '../../lib/statusWords';
  import { toasts } from '../../lib/toast.svelte';
  import { toastError } from '../../lib/toastError';
  import { canDecideTriageApproval, requesterMayDecideApproval, triageBlockedReason } from '../../shell/triageModel';
  import { mcpCpExtraApi } from './cp-api';
  import { argsLine, pendingOf, summarySentences } from './mcpHome';
  import { canOfferRule } from '../../lib/mcpApprovals';
  import { EVENT_COMPLETE_SAFETY_MS } from '../../lib/live';
  import { pageLiveQuery } from '../../lib/pagePoll.svelte';
  import { usePageActive } from '../../lib/pageActive.svelte';
  import { cueMatches } from '../../lib/resourceSync';
  import { isSlackPost, slackMessage } from '../../lib/slackMessage';
  import SlackMessage from './SlackMessage.svelte';

  interface Props {
    wsId: string | null;
    refreshKey?: number;
    approvals: McpApproval[] | null;
    approvalsError: string | null;
    pendingTotal: number;
    servers: McpServerDetail[];
    serversLoaded: boolean;
    serversError: string | null;
    /** Reload what the page owns (approvals, servers). */
    onretry: () => void;
    /** A decision landed: refresh the approvals now. */
    ondecided: () => void;
  }
  let { wsId, refreshKey = 0, approvals, approvalsError, pendingTotal, servers, serversLoaded, serversError, onretry, ondecided }: Props = $props();

  const ApprovalActionsLazy = lazyComponent(() => import('../../lib/components/ApprovalActions.svelte'));

  let status = $state<McpOttoServerStatus | null>(null);
  let rules = $state<number | null>(null);
  /** Denied requests (newest 200) — "N calls denied in the last 7 days". */
  let denied = $state.raw<McpApproval[] | null>(null);
  let ownError = $state<string | null>(null);
  let loadGeneration = 0;
  /** `quiet`: something changed elsewhere. The sentences stay as they are until
   *  a complete newer answer replaces all of them; a failed read changes nothing. */
  async function load(quiet = false): Promise<boolean> {
    const generation = ++loadGeneration;
    if (!quiet) ownError = null;
    const [s, r, d] = await Promise.allSettled([mcpCpApi.cpOttoServer(), mcpCpExtraApi.autoApproveRules(), mcpCpApi.cpApprovals('denied')]);
    if (generation !== loadGeneration) return true;
    const failed = [s, r, d].find((x) => x.status === 'rejected') as PromiseRejectedResult | undefined;
    if (quiet && failed && status) return false;
    // Never combine rules from this read with a stale approval switch.
    status = s.status === 'fulfilled' ? s.value : null;
    rules = r.status === 'fulfilled' ? r.value.rules.filter((x) => x.enabled).length : null;
    denied = d.status === 'fulfilled' ? d.value : null;
    ownError = failed ? loadErrorText(failed.reason) : null;
    return !failed;
  }
  $effect(() => { void refreshKey; untrack(() => void load()); });
  // The rules, the server's own switches and every decision move these
  // sentences, whoever made the change.
  const pageShowing = usePageActive();
  $effect(() => {
    const p = pageLiveQuery({
      run: () => load(true),
      on: ['resource_changed', 'mcp_approval_changed'],
      match: (ev) => ev.type !== 'resource_changed' || cueMatches(ev, ['mcp_auto_approve', 'mcp_otto_server']),
      fallbackMs: 60_000,
      safetyMs: EVENT_COMPLETE_SAFETY_MS,
      immediate: false,
    }, pageShowing);
    return () => p.stop();
  });

  /** One outage, one line (the first failure says why). */
  const outage = $derived(approvalsError ?? serversError ?? ownError);
  function retry(): void {
    onretry();
    void load();
  }

  const pending = $derived(pendingOf(approvals ?? []));
  $effect(() => {
    for (const a of pending) if (a.server_id) void resourceAccess.load('mcp_server', a.server_id, a.tool ?? undefined);
  });
  const canDecide = (a: McpApproval): boolean =>
    canDecideTriageApproval(a, auth.me?.id, (id, tool) => resourceAccess.can('mcp_server', id, 'approve', 'mcp', 'admin', tool), () => auth.can('mcp', 'admin'));
  const actionablePending = $derived(pending.filter((a) => canDecide(a)));
  const readOnlyPending = $derived(pending.filter((a) => !canDecide(a)));
  const KIND_WORD: Record<string, string> = { mcp_server: 'An MCP server', gateway: 'The gateway', agent: 'An agent', user: 'A person' };
  /** Who asks, in words: the requesting session's title, else what kind of caller. */
  function who(a: McpApproval): string {
    const sid = a.requested_by_session_id;
    const title = sid ? ws.getSession(sid)?.title : null;
    if (title) return title;
    if (sid) return `Session ${sid.slice(0, 8)}`;
    if (a.requested_by === auth.me?.id && !requesterMayDecideApproval(a)) return 'You';
    return KIND_WORD[a.requested_by_kind ?? ''] ?? 'Someone';
  }

  let busy = $state<Record<string, 'approve' | 'deny'>>({});
  let openId = $state<string | null>(null);
  const open = $derived(openId ? pending.find(a => a.id === openId) : undefined);
  // Home can link to a specific post. Wait for a fresh approval page and
  // consume the link once, so a retry or tab change cannot reopen it.
  $effect(() => {
    const requested = router.parts[0] === 'mcp' && router.parts[1] === 'home' && router.parts[2];
    if (!requested || approvals === null) return;
    if (pending.some(a => a.id === requested)) openId = requested;
    else toasts.info('This request is no longer in the pending list.');
    router.replace('mcp/home');
  });
  $effect(() => {
    if (openId && !open) openId = null;
  });
  async function decide(a: McpApproval, approved: boolean, note?: string | null): Promise<void> {
    if (!pending.includes(a) || !canDecide(a) || busy[a.id]) return;
    busy = { ...busy, [a.id]: approved ? 'approve' : 'deny' };
    try {
      await mcpCpApi.cpDecide(a.id, { approved, note: note?.trim() || null });
      toasts.success(approved ? 'Approved' : 'Denied', a.title);
      if (openId === a.id) openId = null;
      ondecided();
      if (!approved) void load(); // the "denied in the last 7 days" count
    } catch (e) {
      toastError('Couldn’t record the decision', e);
    } finally {
      const next = { ...busy };
      delete next[a.id];
      busy = next;
    }
  }

  const enabled = $derived(status?.tools.filter(t => t.enabled) ?? []);
  const labels: Record<string, string> = {
    'mcp-sum-servers': 'External servers', 'mcp-sum-tools': 'Otto tools',
    'mcp-sum-rules': 'Approval rules', 'mcp-sum-denials': 'Activity',
  };
  const sentences = $derived(
    summarySentences({
      servers: wsId && serversLoaded && !serversError ? servers : null,
      tools: status?.tools ?? null,
      rules,
      approvalsOn: status?.require_approval_dangerous ?? null,
      approvals: denied,
      now: Date.now(),
    }),
  );
  const word = (a: McpApproval) => waitingWord([a.kind === 'human_ask' ? 'question' : 'tool_call']);
  function prettyArgs(json: string): string {
    const parsed = safeJsonParseResult(json);
    return parsed.ok ? JSON.stringify(parsed.value, null, 2) : json;
  }
</script>

{#snippet request(a: McpApproval, actionable: boolean)}
  {@const post = slackMessage(a)}
  <div class="appr" class:selected={open?.id === a.id} data-testid="mcp-home-approval">
    <InboxRow
      onPage
      strong={actionable}
      selected={open?.id === a.id}
      title={post ? `Slack · ${post.channel} · ${post.sender}` : a.detail ?? a.title}
      word={word(a)}
      tone={wordTone(word(a))}
      tip={post ? `Review Slack message to ${post.channel}` : 'Open the request'}
      onclick={() => (openId = a.id)}
    >
      {#snippet context()}<span class="who ellipsis" dir="auto">{who(a)} asks</span>{/snippet}
      {#snippet line3()}<span class="ellipsis" class:mono={!post} dir="auto">{post?.text ?? argsLine(a)}</span>{#if a.expires_at}<span class="exp">· expires {rel(a.expires_at)}</span>{/if}{/snippet}
    </InboxRow>
    <div class="appr-act">
      {#if isSlackPost(a)}
        <button type="button" class="btn" onclick={() => (openId = a.id)}>Review message</button>
      {:else}
        <LazyMount lazy={ApprovalActionsLazy} what="approval actions" quiet props={{ busy: busy[a.id] ?? null, disabled: !canDecide(a), disabledReason: triageBlockedReason(a, auth.me?.id),
          denyTarget: `this ${a.kind === 'human_ask' ? 'request' : 'tool call'}`, onapprove: () => decide(a, true), ondeny: (reason: string) => decide(a, false, reason) }} />
      {/if}
    </div>
  </div>
{/snippet}

<!-- The inbox | the open request (the Detail pane: inline beside it, a sheet when there is no room). -->
<div class="home-row">
<div class="home-scroll">
<div class="home read-col" data-testid="mcp-home">
  {#if outage}
    <!-- One outage, one line, one Retry (it reloads everything this view reads). -->
    <div data-testid="mcp-outage"><LoadState what={approvalsError ? 'pending approvals' : 'the MCP control plane'} variant="compact" error={outage} empty onretry={retry} /></div>
  {/if}

  {#if approvals !== null}
    <section class="summary-strip" aria-label="Control plane status">
      <span class:attention={pendingTotal > 0}>
        <Icon name={pendingTotal > 0 ? 'clock' : 'check'} size={14} />
        {pendingTotal ? plural(pendingTotal, 'pending approval') : 'No pending approvals'}
      </span>
      {#if wsId && serversLoaded && !serversError}
        <span><Icon name="server" size={14} />{plural(servers.length, 'external server')}</span>
      {/if}
      {#if status}
        <button class="tool-summary" onclick={() => router.go('mcp/otto')}>
          <strong>{enabled.length} of {plural(status.tools.length, 'Otto tool')} enabled</strong>
          <progress aria-label="Enabled tools" value={enabled.length} max={Math.max(status.tools.length, 1)}></progress>
          <span>{enabled.filter(t => t.mutating).length} can change things</span>
          <Icon name="chevronRight" size={14} />
        </button>
      {/if}
    </section>
  {/if}

  {#if approvals === null && !approvalsError}
    <LoadState what="approvals" loading empty rows={2} />
  {:else if approvals !== null}
    {#if actionablePending.length > 0}
      <InboxFold label="Waiting for you">
        {#each actionablePending as a (a.id)}
          {@render request(a, true)}
        {/each}
      </InboxFold>
    {:else if pendingTotal > pending.length}
      <button class="link" onclick={() => router.go('mcp/approvals')}>Review all pending approvals</button>
    {:else}
      <section class="calm" aria-label="Summary" data-testid="mcp-summary">
        <p class="lead"><Icon name="check" size={16} /> Nothing waits on you.</p>
        {#each sentences as s (s.testid)}
          <div data-testid={s.testid}>
            <button class="destination" aria-label={s.link} onclick={() => router.go(s.to)}>
              <strong>{labels[s.testid]}</strong>
              <span>{s.text}</span>
              <span class="next">{s.link} <Icon name="chevronRight" size={12} /></span>
            </button>
          </div>
        {/each}
      </section>
    {/if}
    {#if readOnlyPending.length > 0}
      <InboxFold label="Pending (view only)">
        {#each readOnlyPending as a (a.id)}
          {@render request(a, false)}
        {/each}
      </InboxFold>
    {/if}
  {/if}
</div>
</div>

  <DetailPane module="mcp" pane="approval" open={!!open} title={open && isSlackPost(open) ? 'Review Slack message' : open?.tool ?? open?.title ?? 'Request'} onclose={() => (openId = null)} testid="mcp-home-approval-detail">
    {#if open}
      {@const a = open}
      {@const post = slackMessage(a)}
      <div class="req">
        <dl class="dp-kv">
          <dt>Who asks</dt><dd dir="auto">{who(a)}</dd>
          {#if !post}<dt>What it will do</dt><dd dir="auto">{a.detail ?? a.title}</dd>{/if}
          {#if a.server_name}<dt>Server</dt><dd>{a.server_name}</dd>{/if}
          {#if a.expires_at}<dt>Expires</dt><dd>{rel(a.expires_at)}</dd>{/if}
        </dl>
        {#if post}
          <SlackMessage {post} raw={prettyArgs(a.args_redacted_json)} />
        {:else if a.args_redacted_json && a.args_redacted_json !== '{}'}
          <pre class="args">{prettyArgs(a.args_redacted_json)}</pre>
        {/if}
        {#if canOfferRule(a) && auth.can('mcp', 'admin')}
          <p class="dim small">Review auto-approval options in <button class="link" onclick={() => { openId = null; router.go('mcp/approvals'); }}>Approvals</button>.</p>
        {/if}
      </div>
    {/if}
    {#snippet footer()}
      {#if open}
        {@const a = open}
        <div class="req-actions">
          <LazyMount lazy={ApprovalActionsLazy} what="approval actions" quiet props={{ size: 'normal', busy: busy[a.id] ?? null, disabled: !canDecide(a), disabledReason: triageBlockedReason(a, auth.me?.id),
            denyTarget: `this ${a.kind === 'human_ask' ? 'request' : 'tool call'}`, onapprove: () => decide(a, true), ondeny: (reason: string) => decide(a, false, reason) }} />
        </div>
      {/if}
    {/snippet}
  </DetailPane>
</div>

<style>
  .home-row {
    flex: 1;
    min-height: 0;
    display: flex;
  }
  .home-scroll {
    flex: 1;
    min-width: 0;
    overflow-y: auto;
  }
  .home {
    display: flex;
    flex-direction: column;
    gap: var(--sp-6);
    padding-block: var(--sp-6);
  }
  /* A touch screen: Approve / Deny take a finger, as in the old sheet. */
  @media (pointer: coarse) {
    .req-actions :global(.btn) {
      min-block-size: 44px;
    }
  }
  .req {
    display: flex;
    flex-direction: column;
    gap: 10px;
    padding: 14px 16px;
  }
  .summary-strip {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: var(--sp-3) var(--sp-6);
    padding: var(--sp-4) var(--sp-5);
    background: var(--surface);
    border-radius: var(--radius-m);
    border: 1px solid var(--separator);
    box-shadow: none;
    font-variant-numeric: tabular-nums;
  }
  .summary-strip > span { display: inline-flex; align-items: center; gap: var(--sp-3); }
  .summary-strip > span > :global(svg) { color: var(--text-dim); }
  .summary-strip > .attention > :global(svg) { color: var(--warning); }
  .appr.selected, .appr.selected > :global(.tr-row) { background: var(--accent-soft); box-shadow: none; }
  .appr.selected :global(.tr-title) { color: var(--accent-text); }
  .appr {
    display: flex;
    align-items: center;
    gap: var(--sp-5);
    border-block-end: 1px solid var(--separator);
  }
  .appr > :global(.tr-row) {
    flex: 1;
    border-radius: 0;
    min-inline-size: 0;
  }
  .appr-act {
    flex: none;
  }
  .who {
    min-inline-size: 0;
  }
  .exp {
    flex: none;
  }
  .ellipsis {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .mono {
    font-family: var(--font-mono);
  }
  .tool-summary {
    flex: 1 1 100%; display: flex; flex-wrap: wrap; gap: 8px 12px; align-items: center;
    border: 0; border-block-start: 1px solid var(--separator); color: inherit; background: transparent;
    padding: 12px 0 4px; text-align: start; font: inherit; cursor: pointer;
  }
  .tool-summary strong, .next { color: var(--accent-text); }
  .tool-summary progress { flex: 1; min-inline-size: 60px; block-size: 8px; accent-color: var(--accent-solid); }
  .calm { display: grid; grid-template-columns: repeat(auto-fit, minmax(min(100%, 264px), 1fr)); gap: 12px; }
  .destination {
    display: flex; flex-direction: column; gap: 8px; align-items: start;
    inline-size: 100%; block-size: 100%; padding: 16px; text-align: start; cursor: pointer;
    border-radius: var(--radius-m); background: var(--surface); border: 1px solid var(--border);
    color: inherit; font: inherit;
  }
  .destination:hover { background: var(--hover); }
  .destination strong { font-size: var(--fs-l); }
  .destination span { line-height: 1.5; }
  .destination .next { display: flex; align-items: center; gap: 4px; margin-block-start: auto; font-weight: 500; }
  .calm p {
    grid-column: 1 / -1;
    margin: 0;
    padding-block: var(--sp-4);
    border-block-end: 1px solid var(--separator);
  }
  .lead {
    display: flex;
    align-items: center;
    gap: var(--sp-4);
    font-weight: 600;
  }
  .lead > :global(svg) {
    color: var(--success);
  }
  .link {
    border: 0;
    padding: 0;
    background: none;
    color: var(--accent-text);
    font: inherit;
    cursor: pointer;
    text-decoration: underline;
    text-underline-offset: 2px;
  }
  .args {
    max-block-size: 220px;
    overflow: auto;
    margin: 0 0 var(--sp-5);
    padding: var(--sp-4);
    border-radius: var(--radius-s);
    background: var(--surface-2);
    font-size: var(--fs-s);
  }
  .dim {
    color: var(--text-dim);
  }
  .small {
    font-size: var(--fs-s);
  }
  /* Phone: the row is one tap target; Approve / Deny live in its sheet. */
  @media (max-width: 640px) {
    .appr-act {
      display: none;
    }
  }
  @media (pointer: coarse) {
    .link {
      min-block-size: 44px;
    }
  }
</style>
