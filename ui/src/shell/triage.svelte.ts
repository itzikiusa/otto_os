// Cross-Workspace Triage Bar state (`⌘⇧A`). Aggregates pending MCP approvals
// and waiting sessions/threads across EVERY workspace and provides inline
// Approve / Deny + 1-click cross-workspace jump.

import { api } from '../lib/api/client';
import { mcpCpApi } from '../lib/api/mcp';
import type { McpApproval, Session } from '../lib/api/types';
import { latestOnly } from '../lib/latest';
import { pollWhileVisible, type Poller } from '../lib/poll';
import { loadErrorText } from '../lib/loadError';
import { router } from '../lib/router.svelte';
import { auth } from '../lib/stores/auth.svelte';
import { resourceAccess } from '../lib/stores/resource-access.svelte';
import { runtimeWaiting } from '../lib/stores/runtimeAttention.svelte';
import { ws } from '../lib/stores/workspace.svelte';
import { toasts } from '../lib/toast.svelte';
import {
  buildTriageItems,
  canDecideTriageApproval,
  compactTriageSession,
  triageBlockedReason,
  type TriageItem,
  type TriageSessionSummary,
} from './triageModel';

const REFRESH_COALESCE_MS = 1_500;

class TriageStore {
  open = $state(false);
  approvals: McpApproval[] = $state.raw([]);
  fetchedSessions: TriageSessionSummary[] = $state.raw([]);
  loading = $state(false);
  sessionsLoading = $state(false);
  error = $state('');
  approvalsError = $state('');
  sessionsError = $state('');
  deciding: Record<string, 'approve' | 'deny'> = $state.raw({});
  decideErrors: Record<string, string> = $state.raw({});

  private seq = latestOnly();
  private jumpSeq = 0;
  private approvalsPoll: Poller | null = null;
  private liveWired = false;
  private liveConnected = () => false;
  private lastApprovalSyncAt = 0;
  private inFlight: Promise<boolean> | null = null;
  private lastRefreshAt = 0;
  /** A live `mcp_approval_changed` arrived after the last refresh began: the next
   *  `refresh()` must not be absorbed by the coalesce window / an older in-flight read. */
  private approvalsDirty = false;

  get activeApprovals() { return mcpCpApi.attention?.active ?? this.approvals; }

  items: TriageItem[] = $derived(
    buildTriageItems({
      approvals: this.activeApprovals,
      sessions: ws.sessions,
      otherWsSessions: this.fetchedSessions.length > 0 ? this.fetchedSessions : ws.otherWsSessions,
      needsYou: ws.needsYou,
      runtimeWaiting: runtimeWaiting(),
      runs: ws.activeWorkflowRuns,
      workspaces: ws.workspaces,
      currentWorkspaceId: ws.currentId,
    }),
  );

  show(): void {
    this.open = true;
    void this.refresh();
  }

  close(): void {
    this.jumpSeq++;
    this.open = false;
    // Drop the cross-workspace session snapshot once triage closes so we don't
    // keep an extra session projection resident while closed.
    this.seq.cancel();
    this.inFlight = null;
    this.lastRefreshAt = 0;
    this.loading = this.sessionsLoading = false;
    this.fetchedSessions = [];
    this.sessionsError = '';
  }

  toggle(): void {
    if (this.open) this.close();
    else this.show();
  }

  async refresh(opts: { force?: boolean } = {}): Promise<boolean> {
    // Single-flight + brief coalesce so show() + TriageBar's liveQuery mount
    // (or rapid WS events) never issue duplicate all-workspace session catalogs.
    if (!opts.force) {
      const prior = this.inFlight;
      if (prior) {
        if (!this.approvalsDirty) return prior;
        // The read in flight began before this approval event: run one trailing read after it.
        await prior;
        if (!this.open) return false;
        if (this.inFlight && this.inFlight !== prior) return this.inFlight; // a sibling already trails
        if (!this.approvalsDirty) return !this.error;
      } else if (
        !this.approvalsDirty &&
        this.lastRefreshAt > 0 &&
        Date.now() - this.lastRefreshAt < REFRESH_COALESCE_MS &&
        !this.error
      ) {
        return true;
      }
    }
    const task = this.runRefresh(opts.force === true);
    this.inFlight = task;
    try {
      return await task;
    } finally {
      if (this.inFlight === task) this.inFlight = null;
    }
  }

  private async runRefresh(force: boolean): Promise<boolean> {
    this.approvalsDirty = false;
    const t = this.seq.begin();
    this.loading = true;
    this.sessionsLoading = true;
    this.error = '';
    this.approvalsError = '';
    this.sessionsError = '';
    try {
      const canMcp = auth.can('mcp', 'view');
      const apprReq = canMcp
        ? (mcpCpApi.cpPendingApprovals?.({ signal: t.signal, force }) ?? api.get<McpApproval[]>('/mcp/approvals?status=pending', t.signal))
        : Promise.resolve([] as McpApproval[]);
      const sessionsReq = api.get<Session[]>('/sessions?archived=false&foreground=true', t.signal);
      const [apprRes, sessionsRes] = await Promise.allSettled([apprReq, sessionsReq]);
      if (!t.current) return true;

      if (apprRes.status === 'fulfilled') {
        this.approvals = apprRes.value ?? [];
        this.lastApprovalSyncAt = Date.now();
        for (const a of this.approvals) {
          if (a.server_id) void resourceAccess.load('mcp_server', a.server_id, a.tool ?? undefined);
        }
      } else {
        this.approvalsError = loadErrorText(apprRes.reason);
      }

      if (sessionsRes.status === 'fulfilled') {
        const raw = sessionsRes.value ?? [];
        this.fetchedSessions = raw.filter((s) => !s.archived).map(compactTriageSession);
      } else {
        // Never convert a failed session read into an empty array (which would
        // falsely display "All clear across workspaces"). Keep any cached rows
        // and surface the error with Retry.
        this.sessionsError = loadErrorText(sessionsRes.reason);
      }

      if (this.approvalsError && this.sessionsError) {
        this.error = `Approvals: ${this.approvalsError} · Sessions: ${this.sessionsError}`;
      } else if (this.approvalsError) {
        this.error = `Approvals: ${this.approvalsError}`;
      } else if (this.sessionsError) {
        this.error = `Sessions: ${this.sessionsError}`;
      } else {
        this.error = '';
      }

      this.lastRefreshAt = Date.now();
      return !this.error;
    } catch (e) {
      if (!t.current) return true;
      this.error = loadErrorText(e);
      return false;
    } finally {
      if (t.current) {
        this.loading = false;
        this.sessionsLoading = false;
      }
    }
  }

  /** The Navigator's Now block: pending approvals only (sessions and their
   *  needs-you flags arrive live). Skipped while the bar is open — its own
   *  refresh owns the list then. A failed read keeps the last list. */
  async refreshApprovals(signal?: AbortSignal, opts: { force?: boolean } = {}): Promise<boolean> {
    if (this.open || !auth.can('mcp', 'view')) return true;
    if (typeof document !== 'undefined' && document.hidden) return true;
    // While live WS events push `mcp_approval_changed` immediately, skip
    // redundant 60s polls and fall back to a 5-min safety net when idle.
    const now = Date.now();
    if (!opts.force && this.liveConnected() && now - this.lastApprovalSyncAt < 300_000) {
      return true;
    }
    try {
      const appr = await (mcpCpApi.cpPendingApprovals?.({ signal, force: opts.force }) ?? api.get<McpApproval[]>('/mcp/approvals?status=pending', signal));
      this.lastApprovalSyncAt = Date.now();
      if (!this.open) this.approvals = appr ?? [];
      return true;
    } catch {
      return false; // keep what we had; the poller backs off and retries
    }
  }

  /** A live approval event: mark the cached list stale and, while the bar is open, read
   *  again (trailing past the coalesce window / an in-flight read, never dropped). */
  noteApprovalsChanged(): void {
    mcpCpApi.invalidatePendingApprovals?.();
    this.approvalsDirty = true;
    if (this.open) void this.refresh();
    else void this.refreshApprovals(undefined, { force: true });
  }

  /** Start the Now block's approvals watcher ONCE per app: subscribes to live
   *  `mcp_approval_changed` events for instant updates and keeps a low-rate
   *  safety-net poller paused while hidden or idle. */
  watchApprovals(): void {
    if (!this.liveWired && typeof window !== 'undefined') {
      this.liveWired = true;
      void import('../lib/live')
        .then(({ appLive }) => {
          this.liveConnected = () => appLive.connected();
          appLive.on(['mcp_approval_changed'], () => this.noteApprovalsChanged());
          appLive.onResync(() => this.noteApprovalsChanged());
        })
        .catch(() => {
          /* fallback to poller only */
        });
    }
    this.approvalsPoll ??= pollWhileVisible((signal) => this.refreshApprovals(signal), { ms: 60_000 });
  }

  canDecide(a: McpApproval): boolean {
    return canDecideTriageApproval(
      a,
      auth.me?.id,
      (serverId, tool) => resourceAccess.can('mcp_server', serverId, 'approve', 'mcp', 'admin', tool),
      () => auth.can('mcp', 'admin'),
    );
  }

  blockedReason(a: McpApproval): string {
    return triageBlockedReason(a, auth.me?.id);
  }

  async decide(approval: McpApproval, approved: boolean, note?: string | null): Promise<boolean> {
    if (!this.canDecide(approval) || this.deciding[approval.id]) return false;
    this.deciding = { ...this.deciding, [approval.id]: approved ? 'approve' : 'deny' };
    if (approval.id in this.decideErrors) {
      const next = { ...this.decideErrors };
      delete next[approval.id];
      this.decideErrors = next;
    }
    try {
      const trimmed = note?.trim();
      await mcpCpApi.cpDecide(approval.id, { approved, ...(trimmed ? { note: trimmed } : {}) });
      this.approvals = this.approvals.filter((x) => x.id !== approval.id);
      toasts.success(approved ? 'Approved' : 'Denied', approval.title);
      return true;
    } catch (e) {
      this.decideErrors = { ...this.decideErrors, [approval.id]: loadErrorText(e) };
      return false;
    } finally {
      const next = { ...this.deciding };
      delete next[approval.id];
      this.deciding = next;
    }
  }

  async jumpTo(item: TriageItem): Promise<boolean> {
    const jump = ++this.jumpSeq;
    if (item.workspaceId && item.workspaceId !== ws.currentId) {
      let switched = false;
      try {
        const res = await ws.select(item.workspaceId);
        switched = res !== false && ws.currentId === item.workspaceId;
      } catch {
        switched = false;
      }
      // Keep triage open when the workspace switch was declined or failed —
      // never close and navigate from the old workspace.
      if (!switched || jump !== this.jumpSeq) return false;
    }
    this.close();
    if (item.kind === 'session' && item.sessionId) {
      ws.navigateToSession(item.sessionId);
    } else if (item.route) {
      router.go(item.route);
    }
    return true;
  }
}

export const triage = new TriageStore();
