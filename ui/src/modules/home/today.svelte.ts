import { formatTime } from '../../lib/intlCache.ts';
// "Today" on the Home desktop: the glance strip above the widgets — what needs
// you, what is running, what is next, what you touched recently. Built from
// data Otto already has (no new endpoints):
//
//   Needs you  pending MCP approvals · sessions, workflow runs and threads waiting on
//              the person (one row each).
//              Notices (a re-login, a failure) are the bell's Alerts, not needs-you:
//              they count nowhere as needs-you, so Home, the status bar and the
//              Agents badge give one number.
//   Working    working agent sessions and threads · in-flight workflow runs
//   Up next    scheduled-task runs due in the next 24 h — forward-looking only.
//              Notices live in the bell.
//   Recent     Design Hall artifacts, workspace tasks and device history (HomeRecent)
//
// The live parts (ws) are derived; the fetched parts poll on a
// quiet cadence only while Home is mounted (start/stop are ref-counted).

import { api } from '../../lib/api/client';
import { mcpCpApi } from '../../lib/api/mcp';
import type { IconName } from '../../lib/components/Icon.svelte';
import type { ActiveWorkflowRun, DesignArtifact, McpApproval, ScheduledTask } from '../../lib/api/types';
import { untrack } from 'svelte';
import { loadErrorText } from '../../lib/loadError';
import { router } from '../../lib/router.svelte';
import { auth } from '../../lib/stores/auth.svelte';
import { resourceAccess } from '../../lib/stores/resource-access.svelte';
import { ws } from '../../lib/stores/workspace.svelte';
import { toasts } from '../../lib/toast.svelte';
import { plural } from '../../lib/plural';
import { agentThreadNames, plainThreadTitle } from '../../lib/personalAgentBadges';
import { runtimeWaiting } from '../../lib/stores/runtimeAttention.svelte';
import { runtimeWorking } from '../../lib/stores/runtimeWorking.svelte';
import { homeWorkflowRun, stepText } from './homeWorkflowRun';
import { threadRoute, threadSessions, unlistedWaiting } from './homeThreads';
import { livePoll, type Poller } from './boxes/poll';
import type { LiveEvent } from '../../lib/live';

const AGENT_REQUESTER_KINDS = ['mcp_server', 'gateway', 'agent'];
const requesterMayDecide = (a: McpApproval): boolean => AGENT_REQUESTER_KINDS.includes(a.requested_by_kind ?? '');

/** One glance row. `open` runs on click; `live` pulses its dot. */
export interface TodayRow {
  id: string;
  title: string;
  detail: string;
  icon: IconName;
  tone: 'warning' | 'working' | 'idle' | 'accent';
  /** ISO time the row refers to (sorting + "2m ago"). */
  at?: string;
  /** Present on pending MCP approval rows so Home can offer inline Approve / Deny. */
  approval?: McpApproval;
  /** The row's status word (lib/statusWords.ts); none → it shows the time. */
  word?: string;
  /** The project (folder) it works in, for the row's badge; none → `kind`. */
  project?: string | null;
  /** What it is when there is no project ("Approval", "Workflow", …). */
  kind?: string;
  /** Keep provider searches stable when a working session starts waiting. */
  provider?: string;
  /** A personal agent's thread: whose, what it is about as far as its row says,
   *  and the agent that handed the work over. */
  agent?: string;
  about?: string;
  lead?: string | null;
  /** How many things the row stands for, when it is not one. */
  count?: number;
  /** A workflow run's place ("Step 3 of 8") and the step it is on. */
  step?: string;
  current?: string;
  open: () => void;
}

export function filterWork(rows: TodayRow[], query: string): TodayRow[] {
  const terms = query.trim().toLowerCase().split(/\s+/).filter(Boolean);
  if (!terms.length) return rows;
  return rows.filter(row => {
    const text = [row.title, row.about, row.project, row.detail, row.word, row.kind, row.provider].join(' ').toLowerCase();
    return terms.every(term => text.includes(term));
  });
}

const POLL_MS = 60_000;
/** Scheduled runs due within this window show under Up next. */
const UP_NEXT_MS = 24 * 60 * 60 * 1000;

/** A folder the daemon made and named by an id: nothing a person knows it by. */
const ID_FOLDER = /^(?:[0-9A-Z]{26}|[0-9a-f]{8}-[0-9a-f-]{27})$/;

/** A session's folder name, for its row's project badge. */
function folderName(cwd: string | null | undefined): string | null {
  const name = cwd ? cwd.replace(/\/+$/, '').split('/').pop() || null : null;
  return name && ID_FOLDER.test(name) ? null : name;
}

/** What a session's or a thread's row is called and where it works. A personal
 *  agent's thread goes by the agent; its folder is the agent's own. */
function naming(title: string, cwd: string | null | undefined, named: ReturnType<typeof agentThreadNames> | undefined): Pick<TodayRow, 'title' | 'project' | 'agent' | 'about' | 'lead'> {
  return named ? { title: named.agent, project: null, agent: named.agent, about: named.about, lead: named.lead } : { title, project: folderName(cwd) };
}

function timeOfDay(iso: string): string {
  return formatTime(iso, { hour: '2-digit', minute: '2-digit' });
}

/** Home's one list, seen three ways: what waits now, what changed since the
 *  last visit, and everything in order of time. */
export type HomeView = 'now' | 'catchup' | 'timeline';

/** A run as a glance row, waiting or working. */
function runRow(r: ActiveWorkflowRun): TodayRow {
  const { waiting, word, attention, progress } = homeWorkflowRun(r);
  return {
    id: `run:${r.run_id}`,
    title: r.workflow_name,
    detail: [
      waiting ? 'Awaiting approval' : 'Workflow',
      progress,
      r.current_step,
    ].filter(Boolean).join(' · '),
    icon: 'split',
    tone: attention ? 'warning' : 'working',
    word: waiting ? 'Approval' : word,
    kind: 'Workflow',
    step: stepText(r),
    current: r.current_step ?? '',
    at: r.started_at,
    open: () => router.go(`workflows/${encodeURIComponent(r.workflow_id)}/runs/${encodeURIComponent(r.run_id)}`),
  };
}

class TodayStore {
  // Home unmounts on every trip into a session. Keep the current inbox view
  // for the return trip only in this window, never in storage or the route.
  workQuery = $state('');
  view = $state<HomeView>('now');
  expanded = $state<Record<string, boolean>>({});
  approvals: McpApproval[] = $state.raw([]);
  designs: DesignArtifact[] = $state.raw([]);
  /** Enabled scheduled tasks (their `next_run_at` feeds Up next). */
  scheduled: ScheduledTask[] = $state.raw([]);
  /** First fetch settled (success or not) — the fetched rows stop skeletoning. */
  loaded = $state(false);
  /** Per-source readiness so a failed source never masquerades as "All quiet". */
  approvalsReady = $state(false);
  designsReady = $state(false);
  scheduledReady = $state(false);
  /** Names of sources that failed on the most recent load. */
  failedSources = $state.raw<string[]>([]);
  unconfirmed = $state(0);
  /** The last fetch had a failing source — the cards say so (with Retry)
   *  instead of passing a broken backend off as "nothing here". */
  failed = $state(false);
  /** What a waiting thread asks for, and what an agent was asked to do, by
   *  thread id. Filled in by threadSays.svelte.ts, which loads when needed. */
  asks = $state.raw<Record<string, string>>({});
  tasks = $state.raw<Record<string, string>>({});
  /** Per-approval in-flight decision state for inline Approve / Deny on Home. */
  deciding: Record<string, 'approve' | 'deny'> = $state.raw({});
  /** Per-approval inline failure copy when a decision POST fails. */
  decideErrors: Record<string, string> = $state.raw({});

  private users = 0;
  private pollers: Poller[] = [];
  private seq = 0;
  private apprSeq = 0;
  private designSeq = 0;
  private schedSeq = 0;
  private sourceFailed: Record<'approvals' | 'recent designs' | 'scheduled tasks', boolean> = {
    approvals: false,
    'recent designs': false,
    'scheduled tasks': false,
  };
  private loadedAt = { approvals: 0, designs: 0, scheduled: 0 };
  private workspace: string | null | undefined;
  private viewer: string | undefined;

  private syncWorkspace(): void {
    if (this.workspace === ws.currentId && this.viewer === auth.me?.id) return;
    const switchedWorkspace = this.workspace !== undefined && this.workspace !== null && this.workspace !== ws.currentId;
    const switchedViewer = this.viewer !== undefined && this.viewer !== auth.me?.id;
    this.workspace = ws.currentId;
    this.viewer = auth.me?.id;
    if (switchedWorkspace || switchedViewer) {
      this.workQuery = '';
      this.view = 'now';
      this.expanded = {};
    }
    this.seq++;
    this.apprSeq++;
    this.designSeq++;
    this.schedSeq++;
    this.approvals = [];
    this.designs = [];
    this.scheduled = [];
    this.deciding = {};
    this.decideErrors = {};
    this.loaded = false;
    this.approvalsReady = false;
    this.designsReady = false;
    this.scheduledReady = false;
    this.sourceFailed = { approvals: false, 'recent designs': false, 'scheduled tasks': false };
    this.loadedAt = { approvals: 0, designs: 0, scheduled: 0 };
    this.failedSources = [];
    this.failed = false;
  }

  private syncFailed(): void {
    const list = (Object.keys(this.sourceFailed) as Array<keyof typeof this.sourceFailed>).filter((k) => this.sourceFailed[k]);
    this.failedSources = list;
    this.failed = list.length > 0;
    if (this.approvalsReady || this.designsReady || this.scheduledReady || list.length > 0) {
      this.loaded = true;
    }
  }

  canDecideApproval(a: McpApproval): boolean {
    const allowedRequester = a.requested_by !== auth.me?.id || requesterMayDecide(a);
    const hasAccess = a.server_id
      ? resourceAccess.can('mcp_server', a.server_id, 'approve', 'mcp', 'admin', a.tool ?? undefined)
      : auth.can('mcp', 'admin');
    return allowedRequester && hasAccess;
  }

  decideBlockedReason(a: McpApproval): string {
    return a.requested_by === auth.me?.id && !requesterMayDecide(a)
      ? 'You raised this request yourself — another admin has to decide it'
      : 'You don’t have approve access to this server';
  }

  /** Inline Approve / Deny for a pending MCP approval right on Home. */
  async decideApproval(approval: McpApproval, approved: boolean, note?: string | null): Promise<boolean> {
    const owner = auth.me?.id, workspace = ws.currentId;
    const current = () => owner === auth.me?.id && workspace === ws.currentId;
    if (!this.canDecideApproval(approval) || this.deciding[approval.id] ||
      mcpCpApi.attention && !mcpCpApi.attention.active.some(a => a.id === approval.id)) return false;
    this.deciding = { ...this.deciding, [approval.id]: approved ? 'approve' : 'deny' };
    if (approval.id in this.decideErrors) {
      const next = { ...this.decideErrors };
      delete next[approval.id];
      this.decideErrors = next;
    }
    try {
      const trimmed = note?.trim();
      await mcpCpApi.cpDecide(approval.id, { approved, ...(trimmed ? { note: trimmed } : {}) });
      if (!current()) return true;
      this.apprSeq++;
      this.approvals = this.approvals.filter((x) => x.id !== approval.id);
      toasts.success(approved ? 'Approved' : 'Denied', approval.title);
      return true;
    } catch (e) {
      if (current()) {
        this.decideErrors = { ...this.decideErrors, [approval.id]: loadErrorText(e) };
        if ((e as { status?: number })?.status === 409) {
          toasts.warn('This request is no longer pending', 'It expired or someone else decided it.');
          void this.loadApprovals();
        }
      }
      return false;
    } finally {
      if (current()) {
        const next = { ...this.deciding };
        delete next[approval.id];
        this.deciding = next;
      }
    }
  }

  /** Sessions blocked on the operator (foreground only, like the sidebar). */
  waiting = $derived(ws.foregroundActive.filter((s) => ws.needsYou[s.id] === true));
  /** Threads-scope sessions (the Agents lists above leave them out). */
  threads = $derived(threadSessions(ws.activeSessions, ws.sessionById));
  waitingThreads = $derived(this.threads.filter((s) => ws.needsYou[s.id] === true));

  needs: TodayRow[] = $derived.by(() => {
    const rows: TodayRow[] = [];
    for (const a of mcpCpApi.attention?.active ?? this.approvals) {
      if (a.workspace_id && ws.currentId !== a.workspace_id) continue;
      rows.push({
        id: `approval:${a.id}`,
        title: a.title,
        detail: a.server_name ? `Approval · ${a.server_name}` : 'Approval',
        icon: 'shield',
        tone: 'warning',
        word: 'Approval',
        kind: a.server_name ?? 'MCP',
        at: a.created_at,
        approval: a,
        open: () => router.go('mcp/activity'),
      });
    }
    for (const s of this.waiting) {
      rows.push({
        id: `session:${s.id}`,
        ...naming(s.title, s.cwd, agentThreadNames(s.meta, s.title)),
        detail: 'Waiting for your input',
        provider: s.provider,
        icon: 'terminal',
        tone: 'warning',
        word: 'Needs you',
        at: s.last_active_at,
        open: () => ws.navigateToSession(s.id),
      });
    }
    // A run that waits for an approval, or is stuck until someone decides, is
    // the person's to answer, not work.
    for (const r of ws.activeWorkflowRuns) {
      if (homeWorkflowRun(r).needsYou) rows.push(runRow(r));
    }
    for (const s of this.waitingThreads) {
      rows.push({
        id: `thread:${s.id}`,
        ...naming(s.title, s.cwd, agentThreadNames(s.meta, s.title)),
        detail: 'Thread · waiting for your input',
        provider: s.provider,
        icon: 'threads',
        tone: 'warning',
        word: 'Needs you',
        at: s.last_active_at,
        open: () => router.go(threadRoute(s.id)),
      });
    }
    // Runtime threads (not in the session list): one row per waiting thread,
    // named from its row, opening THAT thread (lib/stores/runtimeAttention).
    const listed = new Set(this.waitingThreads.map((s) => s.id));
    const runtime = runtimeWaiting().filter((w) => !listed.has(w.id));
    for (const w of runtime) {
      const dt = w.at != null ? new Date(w.at) : null;
      const atIso = dt && !Number.isNaN(dt.getTime()) ? dt.toISOString() : undefined;
      rows.push({
        id: `thread:${w.id}`,
        ...naming(plainThreadTitle(w.title) || 'A thread', null, runtimeWorking.row(w.id)?.named),
        detail: 'Thread · waiting for your approval or answer',
        icon: 'threads',
        tone: 'warning',
        word: 'Needs you',
        kind: 'Thread',
        ...(atIso ? { at: atIso } : {}),
        open: () => router.go(threadRoute(w.id)),
      });
    }
    // Anything still only counted: one row opens Threads.
    const more = unlistedWaiting(ws.threadsNeedsYouCount, this.waitingThreads.length + runtime.length);
    if (more > 0) {
      rows.push({
        id: 'threads:waiting',
        count: more,
        title: `${plural(more, 'thread')} waiting on you`,
        detail: 'Threads',
        icon: 'threads',
        tone: 'warning',
        word: 'Needs you',
        kind: 'Threads',
        open: () => router.go('threads'),
      });
    }
    return rows;
  });

  /** The things behind those rows: one row can stand for several threads. */
  needsCount: number = $derived(this.needs.reduce((sum, r) => sum + (r.count ?? 1), 0));

  running: TodayRow[] = $derived.by(() => {
    const rows: TodayRow[] = ws.foregroundActive
      // A session that needs you is listed there only (one place per session).
      .filter((s) => ws.statusMap[s.id] === 'working' && ws.needsYou[s.id] !== true)
      .map((s) => ({
        id: `session:${s.id}`,
        ...naming(s.title, s.cwd, agentThreadNames(s.meta, s.title)),
        detail: s.provider === 'shell' ? 'Terminal' : `Agent · ${s.provider}`,
        provider: s.provider,
        icon: 'terminal' as IconName,
        tone: 'working' as const,
        word: 'Working',
        at: s.last_active_at,
        open: () => ws.navigateToSession(s.id),
      }));
    const threads = this.threads.filter((s) => ws.statusMap[s.id] === 'working' && ws.needsYou[s.id] !== true);
    for (const s of [...threads, ...runtimeWorking.list(ws.needsYou)]) {
      rows.push({
        id: `thread:${s.id}`,
        ...naming(s.title, s.cwd, 'named' in s ? s.named : 'meta' in s ? agentThreadNames(s.meta, s.title) : undefined),
        detail: `Thread · ${s.provider}`,
        provider: s.provider,
        icon: 'threads',
        tone: 'working',
        word: 'Working',
        at: s.last_active_at,
        open: () => router.go(threadRoute(s.id)),
      });
    }
    for (const r of ws.activeWorkflowRuns) {
      const { isRunning, needsYou } = homeWorkflowRun(r);
      if (isRunning && !needsYou) rows.push(runRow(r));
    }
    return rows;
  });

  /** The threads whose row says too little on its own: they ask for something,
   *  or work on what another agent handed over. */
  unsaid = $derived({
    asking: this.needs.filter((r) => r.id.startsWith('thread:')).map((r) => r.id.slice('thread:'.length)),
    leads: [...new Set([...this.needs, ...this.running].map((r) => r.lead).filter((id): id is string => !!id))],
  });

  /** What happens next, soonest first: scheduled-task runs due within UP_NEXT_MS. */
  upNext: TodayRow[] = $derived.by(() => {
    const now = Date.now();
    const keyed: { ts: number; row: TodayRow }[] = [];
    for (let i = 0; i < this.scheduled.length; i++) {
      const t = this.scheduled[i];
      if (!t.enabled || !t.next_run_at) continue;
      const ts = Date.parse(t.next_run_at);
      if (!Number.isFinite(ts) || ts - now >= UP_NEXT_MS) continue;
      keyed.push({
        ts,
        row: {
          id: `scheduled:${t.id}`,
          title: t.name,
          detail: `Scheduled task · ${timeOfDay(t.next_run_at)}`,
          icon: 'calendar' as IconName,
          tone: 'idle' as const,
          kind: 'Scheduled task',
          at: t.next_run_at,
          open: () => router.go('scheduled-tasks'),
        },
      });
    }
    keyed.sort((a, b) => a.ts - b.ts);
    return keyed.map((k) => k.row);
  });

  private async loadApprovals(signal?: AbortSignal): Promise<boolean> {
    this.syncWorkspace();
    const mine = this.seq;
    const myAppr = ++this.apprSeq;
    const wsId = ws.currentId;
    if (!auth.can('mcp', 'view')) {
      this.approvalsReady = true;
      this.sourceFailed.approvals = false;
      this.syncFailed();
      return true;
    }
    const bgGet = api.bg?.get?.bind(api.bg);
    try {
      const rows = await (mcpCpApi.cpPendingApprovals
        ? mcpCpApi.cpPendingApprovals({ signal })
        : (bgGet ?? api.get.bind(api))<McpApproval[]>('/mcp/approvals?status=pending', signal));
      if (mine !== this.seq || myAppr !== this.apprSeq || ws.currentId !== wsId || signal?.aborted) return false;
      this.approvals = rows.filter((a) => !a.workspace_id || !wsId || a.workspace_id === wsId);
      this.approvalsReady = true;
      this.sourceFailed.approvals = false;
      this.loadedAt.approvals = Date.now();
      this.syncFailed();
      for (const a of this.approvals) {
        if (a.server_id) void resourceAccess.load('mcp_server', a.server_id, a.tool ?? undefined);
      }
      return true;
    } catch {
      if (mine !== this.seq || myAppr !== this.apprSeq || ws.currentId !== wsId || signal?.aborted) return false;
      this.sourceFailed.approvals = true;
      this.syncFailed();
      return false;
    }
  }

  private async loadDesigns(signal?: AbortSignal): Promise<boolean> {
    this.syncWorkspace();
    const mine = this.seq;
    const myDesign = ++this.designSeq;
    const wsId = ws.currentId;
    if (!auth.can('design', 'view')) {
      this.designsReady = true;
      this.sourceFailed['recent designs'] = false;
      this.syncFailed();
      return true;
    }
    const designQs = new URLSearchParams({ limit: '4' });
    if (wsId) designQs.set('workspace_id', wsId);
    const bgGet = api.bg?.get?.bind(api.bg);
    try {
      const rows = await (bgGet ?? api.get.bind(api))<DesignArtifact[]>(`/design/artifacts?${designQs}`, signal);
      if (mine !== this.seq || myDesign !== this.designSeq || ws.currentId !== wsId || signal?.aborted) return false;
      this.designs = rows;
      this.designsReady = true;
      this.sourceFailed['recent designs'] = false;
      this.loadedAt.designs = Date.now();
      this.syncFailed();
      return true;
    } catch {
      if (mine !== this.seq || myDesign !== this.designSeq || ws.currentId !== wsId || signal?.aborted) return false;
      this.sourceFailed['recent designs'] = true;
      this.syncFailed();
      return false;
    }
  }

  private async loadScheduled(signal?: AbortSignal): Promise<boolean> {
    this.syncWorkspace();
    const mine = this.seq;
    const mySched = ++this.schedSeq;
    const wsId = ws.currentId;
    if (!wsId || !auth.can('scheduled_tasks', 'view')) {
      this.scheduledReady = true;
      this.sourceFailed['scheduled tasks'] = false;
      this.syncFailed();
      return true;
    }
    try {
      const rows = await api.bg.get<ScheduledTask[]>(`/workspaces/${encodeURIComponent(wsId)}/scheduled-tasks`, signal);
      if (mine !== this.seq || mySched !== this.schedSeq || ws.currentId !== wsId || signal?.aborted) return false;
      this.scheduled = rows;
      this.scheduledReady = true;
      this.sourceFailed['scheduled tasks'] = false;
      this.loadedAt.scheduled = Date.now();
      this.syncFailed();
      return true;
    } catch {
      if (mine !== this.seq || mySched !== this.schedSeq || ws.currentId !== wsId || signal?.aborted) return false;
      this.sourceFailed['scheduled tasks'] = true;
      this.syncFailed();
      return false;
    }
  }

  private async load(signal?: AbortSignal): Promise<boolean> {
    this.syncWorkspace();
    const results = await Promise.all([
      this.loadApprovals(signal),
      this.loadDesigns(signal),
      this.loadScheduled(signal),
    ]);
    return results.every(Boolean);
  }

  /** Home mounted: start polling (each event family invalidates independently). */
  start(): void {
    this.syncWorkspace();
    this.users += 1;
    if (this.users > 1) return;
    const settled = untrack(() => ws.listSettled);
    const now = Date.now();
    const fresh = (at: number) => at > 0 && now - at < POLL_MS;
    const opts = {
      match: (ev: LiveEvent) => {
        const wid = 'workspace_id' in ev ? ev.workspace_id : undefined;
        return typeof wid !== 'string' || !ws.currentId || wid === ws.currentId;
      },
      debounceMs: 3000,
      maxWaitMs: 15_000,
      minIntervalMs: 15_000,
    };
    this.pollers = [
      livePoll((signal) => this.loadApprovals(signal), POLL_MS, ['mcp_approval_changed'], { ...opts, immediate: settled && !fresh(this.loadedAt.approvals) }),
      livePoll((signal) => this.loadDesigns(signal), POLL_MS, ['design_artifact_updated'], { ...opts, immediate: settled && !fresh(this.loadedAt.designs) }),
      livePoll((signal) => this.loadScheduled(signal), POLL_MS, ['scheduled_task_run_updated'], { ...opts, immediate: settled && !fresh(this.loadedAt.scheduled) }),
    ];
  }

  stop(): void {
    this.users = Math.max(0, this.users - 1);
    if (this.users > 0) return;
    this.seq++;
    this.apprSeq++;
    this.designSeq++;
    this.schedSeq++;
    for (const p of this.pollers) p.stop();
    this.pollers = [];
  }

  /** Workspace switched / manual refresh. */
  refresh(): void {
    this.syncWorkspace();
    for (const p of this.pollers) p.now();
  }
}

export const today = new TodayStore();
