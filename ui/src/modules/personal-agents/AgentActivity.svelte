<script lang="ts">
  import { safeJsonParseResult } from '../../lib/safeJson';
  import { getDateTimeFormat } from '../../lib/intlCache';
  // Activity tab: what the agent is doing NOW (running run, its session's
  // state, approvals it waits on) and a merged timeline of its tool calls and
  // runs. Event-fed (personal_agent_activity / run updates / approval
  // changes); polls only while the event socket is down.
  import { onDestroy, untrack } from 'svelte';
  import { personalAgentsApi } from '../../lib/api/personalAgents';
  import { mcpCpApi } from '../../lib/api/mcp';
  import { liveQuery } from '../../lib/live';
  import type { Poller } from '../../lib/poll';
  import { syncPollerWithPageActive, usePageActive } from '../../lib/pageActive.svelte';
  const isPageActive = usePageActive();
  import { openAgentSession } from '../../lib/openAgentSession';
  import { personalAgents } from '../../lib/stores/personalAgents.svelte';
  import { router } from '../../lib/router.svelte';
  import FolderPicker from '../../lib/components/FolderPicker.svelte';
  import { ws } from '../../lib/stores/workspace.svelte';
  import { toasts } from '../../lib/toast.svelte';
  import { copyText } from '../../lib/clipboard';
  import { runtimeDrafts } from '../../lib/stores/runtimeDrafts.svelte';
  import { replacementDraft, stageReplacement } from './attachmentReplacement';
  import { confirmer } from '../../lib/confirm.svelte';
  import { loadErrorText } from '../../lib/loadError';
  import { toastError } from '../../lib/toastError';
  import Badge from '../../lib/components/Badge.svelte';
  import Icon, { type IconName } from '../../lib/components/Icon.svelte';
  import ApprovalActions from '../../lib/components/ApprovalActions.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import Skeleton from '../../lib/components/Skeleton.svelte';
  import EmptyState from '../../lib/components/EmptyState.svelte';
  import RelTime from '../../lib/components/RelTime.svelte';
  import StatusBadge from '../../lib/components/StatusBadge.svelte';
  import { runStatus, sessionState } from '../../lib/status';
  import { approvalConcernsFeed, mergeActivity } from './activityFeed';
  import type {
    McpApproval,
    PersonalAgentActivity,
    PersonalAgentActivityApproval,
    PersonalAgentActivityItem,
    PersonalAgentRun,
  } from '../../lib/api/types';

  interface Props {
    agentId: string;
  }
  let { agentId }: Props = $props();

  let data = $state<PersonalAgentActivity | null>(null);
  let error = $state<string | null>(null);
  // Incremental refresh (perf W4): a tool-call event fetches only ring
  // entries after the cursor and no run history; run history is re-read when
  // a run changed, on the first load, and at least once a minute.
  let wantRuns = true;
  let lastFull = 0;
  const FULL_EVERY_MS = 60_000;

  async function load(): Promise<boolean> {
    // An answer for the agent shown before a fast switch is dropped, never
    // merged into this one's feed.
    const id = agentId;
    try {
      const full = data === null || wantRuns || Date.now() - lastFull > FULL_EVERY_MS;
      wantRuns = false;
      const next = await personalAgentsApi.activity(
        id,
        data === null ? {} : { afterSeq: data.seq ?? 0, epoch: data.epoch, runs: full },
      );
      if (id !== agentId) return false;
      if (full) lastFull = Date.now();
      data = mergeActivity(data, next);
      error = null;
      return true;
    } catch (e) {
      if (id === agentId) error = loadErrorText(e);
      return false;
    }
  }

  let poll: Poller | null = null;
  let stopPauseSync: (() => void) | null = null;
  $effect(() => {
    const id = agentId;
    untrack(() => {
      stopPauseSync?.();
      stopPauseSync = null;
      poll?.stop();
      data = null;
      error = null;
      wantRuns = true;
      poll = liveQuery({
        run: () => load(),
        on: ['personal_agent_activity', 'personal_agent_run_updated', 'mcp_approval_changed'],
        match: (ev) => {
          if (ev.type === 'mcp_approval_changed') return approvalConcernsFeed(data, ev.approval_id);
          if (ev.agent_id !== id) return false;
          if (ev.type === 'personal_agent_run_updated') wantRuns = true;
          return true;
        },
        fallbackMs: 10_000,
        debounceMs: 400,
      });
      stopPauseSync = syncPollerWithPageActive(poll, isPageActive);
    });
  });
  onDestroy(() => {
    stopPauseSync?.();
    stopPauseSync = null;
    poll?.stop();
  });

  type Entry =
    | { key: string; at: string; kind: 'item'; item: PersonalAgentActivityItem }
    | { key: string; at: string; kind: 'run'; run: PersonalAgentRun };

  const timeline = $derived.by<Entry[]>(() => {
    if (!data) return [];
    const keyed: { entry: Entry; ts: number }[] = [];
    for (const item of data.items) {
      // Waiting approvals have their own panel above.
      if (item.kind === 'approval_waiting') continue;
      keyed.push({ entry: { key: `i${item.seq}`, at: item.at, kind: 'item', item }, ts: Date.parse(item.at) });
    }
    for (const run of data.runs ?? []) {
      keyed.push({ entry: { key: `r${run.id}`, at: run.started_at, kind: 'run', run }, ts: Date.parse(run.started_at) });
    }
    keyed.sort((a, b) => b.ts - a.ts);
    const limit = Math.min(keyed.length, 120);
    const out = new Array<Entry>(limit);
    for (let i = 0; i < limit; i++) out[i] = keyed[i].entry;
    return out;
  });
  const waiting = $derived((data?.approvals ?? []).filter((a) => a.status === 'pending'));
  let approvalDetails = $state<Record<string, McpApproval>>({});
  let detailsLoading = $state(false);
  let detailsError = $state<string | null>(null);
  let detailsSeq = 0;

  async function loadApprovalDetails(): Promise<void> {
    const seq = ++detailsSeq;
    detailsLoading = true;
    detailsError = null;
    try {
      // The shared coalesced pending read; forced only when it predates one of ours.
      const ids = new Set(waiting.map((a) => a.approval_id));
      let list = await mcpCpApi.cpPendingApprovals();
      if ([...ids].some((id) => !list.some((x) => String(x.id) === id))) list = await mcpCpApi.cpPendingApprovals({ force: true });
      if (seq !== detailsSeq) return;
      approvalDetails = Object.fromEntries(list.filter((x) => ids.has(String(x.id))).map((x) => [x.id, x]));
    } catch (e) {
      if (seq === detailsSeq) detailsError = loadErrorText(e);
    } finally {
      if (seq === detailsSeq) detailsLoading = false;
    }
  }

  const waitingKey = $derived(waiting.map((a) => a.approval_id).join(','));
  $effect(() => {
    const key = waitingKey;
    if (!key) {
      approvalDetails = {};
      detailsError = null;
      return;
    }
    untrack(() => void loadApprovalDetails());
  });

  function prettyArgs(json: string): string {
    const parsed = safeJsonParseResult(json);
    return parsed.ok ? JSON.stringify(parsed.value, null, 2) : json;
  }

  const ITEM_ICON: Record<PersonalAgentActivityItem['kind'], IconName> = {
    tool_call: 'zap',
    blocked: 'lock',
    approval_required: 'hand',
    approval_waiting: 'clock',
  };

  function modeLabel(r: PersonalAgentRun): string {
    const m = r.mode ?? 'directed';
    if (m === 'proactive') return 'Proactive';
    if (m === 'scheduled') return 'Scheduled';
    return 'Directed';
  }

  function sessionLabel(raw: string): string {
    switch (raw) {
      case 'idle':
      case 'working':
      case 'running':
      case 'exited':
      case 'reconnectable':
        return sessionState(null, raw).label;
      default:
        return runStatus(raw).label;
    }
  }

  const agentName = $derived(personalAgents.agent(agentId)?.name ?? 'This agent');
  let deciding = $state<string | null>(null);
  let decidingAs = $state<'approve' | 'deny' | null>(null);
  let stopping = $state(false);
  let picker = $state<McpApproval | null>(null);
  let replacement = $state<{agent: string; workspace: string; chat: string; text: string} | null>(null);
  function openReplacement() {
    const request = replacement;
    const agent = personalAgents.agent(agentId);
    if (!request || !agent || agent.workspace_id !== ws.currentId || !agent.chat_session_id
      || !runtimeDrafts.held(agent.chat_session_id)
      || !stageReplacement(request, {agent: agent.id, workspace: agent.workspace_id, chat: agent.chat_session_id}, runtimeDrafts.for(agent.chat_session_id))) {
      toasts.warn('The chat changed or already has a draft. Copy this request to review it separately.');
      return;
    }
    replacement = null;
    router.go(`personal-agents/${agent.id}`);
  }

  async function chooseReplacement(path: string) {
    const approval = picker;
    picker = null;
    const workspace = ws.current;
    const agent = agentId;
    const chat = personalAgents.agent(agent)?.chat_session_id ?? '';
    if (!approval || !workspace || deciding) return;
    const draft = replacementDraft(approval, workspace.id, workspace.root_path, path);
    if (!draft) {
      toasts.warn('Choose a different file in this workspace. The original request must still show the complete Slack destination.');
      return;
    }
    const target = draft.arguments;
    if (!await confirmer.ask(
      `Decline the original upload by ${agentName} and draft ${path} for ${target.team} · ${target.channel}${target.thread_ts ? ' · thread ' + target.thread_ts : ''} as ${draft.sender}? The original comment is omitted. Nothing is sent. The new file requires a separate approval.`,
      {title: 'Replace Slack attachment?', confirmLabel: 'Decline and draft replacement'})) return;
    if (agent !== agentId || workspace.id !== ws.currentId || deciding || !waiting.some(a => a.approval_id === approval.id)) return;
    deciding = approval.id;
    decidingAs = 'deny';
    try {
      const result = await mcpCpApi.cpDecide(approval.id, {approved: false, note: 'Attachment declined. Replacement requires fresh approval.'});
      if (result.status !== 'denied' || agent !== agentId || workspace.id !== ws.currentId) return;
      const text = `Request a new approval from Slack member ${draft.sender}. Use ${draft.tool} with ${JSON.stringify(target)}. Stop if the account or recipient differs.`;
      replacement = {agent, workspace: workspace.id, chat, text};
      await load();
    } catch (e) {
      toastError('Couldn’t replace the attachment', e);
    } finally {
      deciding = null;
      decidingAs = null;
    }
  }

  async function copyDraft(text: string) {
    if (await copyText(text)) toasts.info('Replacement request copied');
    else toasts.warn('Select and copy the request manually.');
  }


  /** `slack_post` → "Slack post": tool ids stay out of the primary text. */
  const toolName = (tool: string): string => tool.replace(/^otto\./, '').replace(/[_.]+/g, ' ').replace(/^./, (c) => c.toUpperCase());
  function approvalWhat(a: PersonalAgentActivityApproval): string {
    return a.title?.trim() || toolName(a.tool);
  }

  const RUN_FULL_FMT = getDateTimeFormat(undefined, { year: 'numeric', month: 'numeric', day: 'numeric', hour: 'numeric', minute: '2-digit', second: '2-digit' });
  async function stopRun(run: PersonalAgentRun): Promise<void> {
    const started = new Date(run.started_at);
    const when = Number.isNaN(started.getTime()) ? run.started_at : RUN_FULL_FMT.format(started);
    const name = run.summary?.trim() || `${modeLabel(run)} run`;
    const ok = await confirmer.ask(
      `Stop “${name}”, started ${when}? Its agent session is stopped and nothing is delivered.`,
      { title: `Stop ${name}?`, danger: true, confirmLabel: 'Stop run' },
    );
    if (!ok) return;
    stopping = true;
    try {
      await personalAgentsApi.cancelRun(run.id);
    } catch (e) {
      toastError('Couldn’t stop the run', e);
    } finally {
      stopping = false;
    }
  }

  async function decide(a: PersonalAgentActivityApproval, approved: boolean, reason?: string | null): Promise<void> {
    deciding = a.approval_id;
    decidingAs = approved ? 'approve' : 'deny';
    try {
      await mcpCpApi.cpDecide(a.approval_id, { approved, note: reason?.trim() || null });
      await load();
    } catch (e) {
      toastError(approved ? 'Couldn’t approve' : 'Couldn’t deny', e);
    } finally {
      deciding = null;
      decidingAs = null;
    }
  }
</script>

<!-- A failed refresh over loaded data shows LoadState's "Couldn’t refresh" bar + Retry. -->
<LoadState what="this agent’s activity" loading={data === null && !error} {error} empty={data === null} rows={4} onretry={() => void poll?.now()}>
  {#if data}
    <section class="pa-panel now" aria-labelledby="now-h">
      <h2 id="now-h">Now</h2>
      {#if data.now.run}
        {@const run = data.now.run}
        <div class="now-row">
          <StatusBadge status={runStatus(run.status)} variant="text" />
          <Badge label={modeLabel(run)} />
          {#if run.read_only}<Badge><Icon name="lock" size={12} /> Read-only</Badge>{/if}
          <span class="meta">Started <RelTime iso={run.started_at} /></span>
          {#if data.now.session_status}<span class="meta">Session: {sessionLabel(data.now.session_status)}</span>{/if}
          {#if run.session_id}
            <button class="btn small" onclick={() => void openAgentSession(run.session_id ?? '')}>Watch</button>
          {/if}
          <button class="btn small danger" disabled={stopping} aria-label="Stop {run.summary?.trim() || modeLabel(run)}" onclick={() => void stopRun(run)}>
            <Icon name="stop" size={12} /> {stopping ? 'Stopping…' : 'Stop…'}
          </button>
        </div>
      {:else}
        <p class="muted">Idle — no run in progress.</p>
      {/if}
      {#if replacement && replacement.agent === agentId && replacement.workspace === ws.currentId}
        {@const draft = replacement.text}
        <h3>Unsent replacement for {agentName}</h3>
        <p class="detail">Original declined. Review this draft in the agent conversation before requesting a fresh approval.</p>
        <pre class="args" dir="ltr">{draft}</pre>
        {#if replacement.chat}
          <button class="btn small" type="button" onclick={openReplacement}>Review in {agentName}’s chat</button>
        {/if}
        <button class="btn small ghost" type="button" onclick={() => copyDraft(draft)}>Copy request</button>
        <button class="btn small ghost" type="button" onclick={() => replacement = null}>Dismiss</button>
      {/if}
      {#if waiting.length > 0}
        <h3>Waiting for you</h3>
        <ul class="list">
          {#each waiting as a (a.approval_id)}
            {@const full = approvalDetails[a.approval_id]}
            <li class="wait">
              <Icon name="hand" size={14} />
              <div class="grow">
                <strong>{approvalWhat(a)}</strong>
                <p class="detail" title="otto.{a.tool}">{agentName} is waiting for you to allow {toolName(a.tool)}.</p>
                {#if a.detail}<p class="detail">{a.detail}</p>{/if}
                {#if a.risk_label === 'sensitive'}<Badge tone="warn" label="Sensitive" />{:else if a.risk_label === 'agent_rule'}<Badge label="Agent rule" />{/if}
                {#if full?.args_redacted_json && full.args_redacted_json !== '{}'}
                  <pre class="args" dir="ltr">{prettyArgs(full.args_redacted_json)}</pre>
                {:else if detailsLoading && !full}
                  <Skeleton rows={1} height={18} label="request arguments" />
                {:else if !full}
                  <p class="detail">Open the approval queue to inspect full arguments before approving.{detailsError ? ` (${detailsError})` : ''}</p>
                {/if}
                <div class="wait-actions">
                  <ApprovalActions
                    busy={deciding === a.approval_id ? decidingAs : null}
                    disabled={!full}
                    disabledReason={detailsLoading ? 'Loading request arguments for review…' : 'Open the approval queue to inspect arguments before deciding.'}
                    denyTarget={`“${approvalWhat(a)}” from ${agentName}`}
                    onapprove={() => void decide(a, true)}
                    ondeny={(reason) => void decide(a, false, reason)}
                  >
                    {#snippet extra()}
                      {#if full && full.workspace_id === ws.currentId && toolName(a.tool) === 'Slack upload file'}
                        <button class="link" type="button" disabled={!!deciding} onclick={() => picker = full}>Replace attachment…</button>
                      {/if}
                      <button class="link" onclick={() => router.go('mcp/activity')}>Open approval</button>
                    {/snippet}
                  </ApprovalActions>
                </div>
              </div>
              <span class="meta"><RelTime iso={a.at} /></span>
            </li>
          {/each}
        </ul>
        <button class="link" onclick={() => router.go('mcp/activity')}>Review approvals</button>
      {/if}
    </section>

    <section class="pa-panel" aria-labelledby="tl-h">
      <h2 id="tl-h">Timeline</h2>
      {#if timeline.length === 0}
        <EmptyState icon="radar" title="Nothing yet" body="Tool calls, blocked actions, approvals and runs show up here as they happen." />
      {:else}
        <ol class="list timeline">
          {#each timeline as e (e.key)}
            {#if e.kind === 'item'}
              <li class="ev" class:blocked={e.item.kind === 'blocked'} class:ask={e.item.kind === 'approval_required'}>
                <Icon name={ITEM_ICON[e.item.kind]} size={13} />
                <span title="otto.{e.item.tool}">{toolName(e.item.tool)}</span>
                <span class="detail grow">{e.item.kind === 'tool_call' ? 'called' : e.item.detail}</span>
                <span class="meta"><RelTime iso={e.at} /></span>
              </li>
            {:else}
              <li class="ev run">
                <Icon name="play" size={13} />
                <span>{modeLabel(e.run)} run</span>
                <StatusBadge status={runStatus(e.run.status)} variant="text" />
                {#if e.run.read_only}<Badge><Icon name="lock" size={12} /> Read-only</Badge>{/if}
                <span class="detail grow" title={e.run.summary || e.run.error || undefined}>{e.run.summary || e.run.error || ''}</span>
                <span class="meta"><RelTime iso={e.at} /></span>
              </li>
            {/if}
          {/each}
        </ol>
        <p class="hint">Tool calls are a live view since the daemon started; runs keep their full history in Runs.</p>
      {/if}
    </section>
  {/if}
</LoadState>

{#if picker && ws.current && ws.currentId === picker.workspace_id}
  <FolderPicker title="Choose replacement in this workspace" start={ws.current.root_path} files onpick={chooseReplacement} onclose={() => picker = null} />
{/if}

<style>
  .pa-panel { border: 1px solid var(--border); background: var(--surface); border-radius: var(--radius-m); padding: 12px 14px; color: var(--text); min-width: 0; margin-bottom: 12px; }
  .pa-panel h2 { margin: 0 0 8px; font-size: var(--fs-l); font-weight: 600; }
  .pa-panel h3 { margin: 12px 0 6px; font-size: var(--fs-m); font-weight: 600; }
  .now-row { display: flex; align-items: center; gap: 8px; flex-wrap: wrap; font-size: var(--fs-s); }
  .muted, .hint { color: var(--text-dim); font-size: var(--fs-s); margin: 0; }
  .hint { margin-top: 8px; }
  .list { list-style: none; margin: 0; padding: 0; display: flex; flex-direction: column; gap: 4px; }
  .wait { display: flex; align-items: flex-start; gap: 8px; padding: 6px 0; font-size: var(--fs-s); }
  .wait > :global(svg) { color: var(--warning); margin-top: 2px; flex-shrink: 0; }
  .grow { flex: 1; min-width: 0; }
  .detail { margin: 2px 0 0; color: var(--text-dim); font-size: var(--fs-s); overflow-wrap: anywhere; }
  .ev { display: flex; align-items: center; gap: 8px; font-size: var(--fs-s); padding: 4px 0; border-bottom: 1px solid var(--border); flex-wrap: wrap; }
  .ev:last-child { border-bottom: 0; }
  .ev > :global(svg) { color: var(--text-dim); flex-shrink: 0; }
  .ev.blocked > :global(svg) { color: var(--danger); }
  .ev.ask > :global(svg) { color: var(--warning); }
  .ev .detail { margin: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .meta { color: var(--text-dim); font-size: var(--fs-s); white-space: nowrap; }
  .args { margin: 6px 0 0; font-family: var(--font-mono); font-size: var(--fs-s); background: var(--bg); border: 1px solid var(--border); border-radius: var(--radius-s); padding: 8px; max-height: 180px; overflow: auto; white-space: pre-wrap; word-break: break-word; }
  .wait-actions { display: flex; flex-wrap: wrap; align-items: center; gap: 6px; margin-top: 6px; }
  .wait-actions .link { margin-top: 0; }
  .link { border: 0; background: none; padding: 0; margin-top: 6px; font: inherit; font-size: var(--fs-s); color: var(--accent-text); cursor: pointer; }
  .link:hover { text-decoration: underline; }
</style>
