// Agent UI control activity grouping, pre-focus pane intent reveal,
// human text-selection navigation suspension, and one-shortcut reclaim of all
// driven panes.
// Covers: OT-24.16, OT-24.17, OT-24.18, OT-24.19.

import type {
  McpAgentUiActionRecord as AgentUiActionRecord,
  McpAgentUiActivityGroup as AgentUiActivityGroup,
  McpPaneFocusIntent as PaneFocusIntent,
  McpHumanSelectionState as HumanSelectionState,
  McpDrivenPaneEntry as DrivenPaneEntry,
  McpReclaimAllResult as ReclaimAllResult,
} from '../../lib/api/types/mcp-operations';

export type {
  AgentUiActionRecord,
  AgentUiActivityGroup,
  PaneFocusIntent,
  HumanSelectionState,
  DrivenPaneEntry,
  ReclaimAllResult,
};

const PANE_ALIASES: Record<string, string> = {
  database: 'connections',
  brokers: 'connections',
  canvas: 'design',
  'personal-agents': 'scheduled-tasks',
};

export function resolvePaneKey(route: string): string {
  const cleaned = route.replace(/^#/, '').replace(/^\//, '');
  const parts = cleaned.split(/[/?]/);
  const first = parts[0] ?? '';
  if (!first) return 'agents';
  if (first === 'plugin') return `plugin/${parts[1] ?? ''}`;
  return PANE_ALIASES[first] ?? first;
}

/**
 * Resolve the actual `(target_route, target_pane, placement)` for a governed
 * `ui_*` tool call from its live arguments (OT-24.17, OT-24.19).
 * Handles `ui_open` (`route` / `module` / `placement`) and `ui_focus` (`pane`)
 * so they never collapse to `"agents"`.
 */
export function resolveCommandTarget(
  toolName: string,
  args: Record<string, unknown> = {},
  staticRoute = '',
): { target_route: string; target_pane: string; placement: string | null } {
  const bare = toolName.replace(/^otto\./, '').replace(/^ui_/, '');
  if (bare === 'open') {
    const placement =
      typeof args.placement === 'string' && args.placement.trim() ? args.placement.trim() : 'side';
    const rawDest =
      (typeof args.route === 'string' && args.route.trim()) ||
      (typeof args.module === 'string' && args.module.trim()) ||
      '';
    if (rawDest) {
      const norm = rawDest.replace(/^#/, '').replace(/^\//, '');
      const targetRoute = `/${norm}`;
      return {
        target_route: targetRoute,
        target_pane: resolvePaneKey(targetRoute),
        placement,
      };
    }
    return { target_route: '/shell', target_pane: 'shell', placement };
  }
  if (bare === 'focus') {
    const pane = typeof args.pane === 'string' && args.pane.trim() ? args.pane.trim() : 'side';
    return { target_route: `/${pane}`, target_pane: pane, placement: pane };
  }
  const route = staticRoute.trim()
    ? staticRoute.startsWith('/')
      ? staticRoute.trim()
      : `/${staticRoute.trim()}`
    : '/';
  return { target_route: route, target_pane: resolvePaneKey(route), placement: null };
}

// ---- OT-24.16: Group sequential UI actions into one readable trail --------

export function groupAgentUiActions(records: AgentUiActionRecord[]): AgentUiActivityGroup[] {
  const order: string[] = [];
  const map = new Map<string, AgentUiActionRecord[]>();
  for (const r of records) {
    const key = `${r.session_id}:${r.turn_id}`;
    if (!map.has(key)) {
      order.push(key);
      map.set(key, []);
    }
    map.get(key)!.push(r);
  }

  return order.map((key) => {
    const actions = map.get(key)!;
    const first = actions[0];
    const last = actions[actions.length - 1];
    const panes = [...new Set(actions.map((a) => a.target_pane))].sort();
    const allowed = actions.filter((a) => a.executed && a.decision === 'allowed').length;
    const refused = actions.length - allowed;
    return {
      group_key: key,
      session_id: first.session_id,
      agent_name: first.agent_name,
      turn_id: first.turn_id,
      panes,
      total_actions: actions.length,
      allowed_actions: allowed,
      refused_actions: refused,
      headline: `${first.agent_name} performed ${actions.length} UI action(s) across ${panes.join(', ') || 'UI'} (${allowed} allowed, ${refused} refused)`,
      started_at: first.timestamp,
      last_at: last.timestamp,
      actions,
    };
  });
}

// ---- OT-24.18: Active human text selection detector -----------------------

export function readWindowSelectionState(pane?: string | null): HumanSelectionState {
  if (typeof window === 'undefined' || typeof window.getSelection !== 'function') {
    return { has_active_selection: false, selection_pane: pane ?? null, selection_length: 0 };
  }
  const sel = window.getSelection();
  const text = sel && !sel.isCollapsed ? sel.toString().trim() : '';
  return {
    has_active_selection: text.length > 0,
    selection_pane: pane ?? null,
    selection_length: text.length,
    updated_at: new Date().toISOString(),
  };
}

// ---- OT-24.19: Global keyboard shortcut to reclaim all driven panes -------

export interface ReclaimShortcutEvent {
  key: string;
  shiftKey: boolean;
  metaKey: boolean;
  ctrlKey: boolean;
}

export function isReclaimAllShortcut(event: ReclaimShortcutEvent): boolean {
  return event.key === 'Escape' && event.shiftKey && (event.metaKey || event.ctrlKey);
}

// ---- Unified controller for deterministic tests & live UI -----------------

export class AgentUiControlController {
  private selection: HumanSelectionState = {
    has_active_selection: false,
    selection_pane: null,
    selection_length: 0,
  };
  /** Keyed by `${session_id}::${pane_key}::${placement}` so multiple sessions or
   *  placements never overwrite earlier sessions (OT-24.19). */
  private drivenPanes = new Map<string, DrivenPaneEntry>();
  private activeDrivenSessions = new Set<string>();
  private pendingIntent: PaneFocusIntent | null = null;
  private reclaimedSessions = new Set<string>();
  private trail: AgentUiActionRecord[] = [];
  private seq = 0;

  setHumanSelection(hasActive: boolean, pane: string | null = null, length = 0): HumanSelectionState {
    this.selection = {
      has_active_selection: hasActive,
      selection_pane: pane,
      selection_length: hasActive ? Math.max(1, length) : 0,
      updated_at: new Date().toISOString(),
    };
    return { ...this.selection };
  }

  getHumanSelection(): HumanSelectionState {
    return { ...this.selection };
  }

  getPendingIntent(): PaneFocusIntent | null {
    return this.pendingIntent ? { ...this.pendingIntent } : null;
  }

  finishPaneIntent(intentId: string, ok: boolean, finalDecision?: string): void {
    if (this.pendingIntent?.intent_id === intentId) {
      this.pendingIntent = null;
    }
    const rec = [...this.trail].reverse().find((r) => r.id === intentId);
    if (rec) {
      rec.executed = ok;
      if (finalDecision) rec.decision = finalDecision;
      else if (!ok) rec.decision = 'refused';
    }
  }

  grantSession(sessionId: string): void {
    this.reclaimedSessions.delete(sessionId);
  }

  evaluatePaneIntent(opts: {
    session_id: string;
    agent_name: string;
    turn_id?: string;
    tool_name: string;
    target_route: string;
    arguments?: Record<string, unknown>;
    placement?: string | null;
    action_summary: string;
    switches_focus: boolean;
    policy_allowed: boolean;
  }): PaneFocusIntent {
    const resolved = opts.arguments
      ? resolveCommandTarget(opts.tool_name, opts.arguments, opts.target_route)
      : {
          target_route: opts.target_route,
          target_pane: resolvePaneKey(opts.target_route),
          placement: opts.placement ?? null,
        };
    const targetPane = resolved.target_pane;
    const targetRoute = resolved.target_route;
    const placement = opts.placement ?? resolved.placement;
    const now = new Date().toISOString();
    this.seq += 1;
    const intentId = `ui-intent-${this.seq}`;
    const turnId = opts.turn_id ?? 'turn-1';

    let decision: string;
    let executed: boolean;
    let willSwitch: boolean;
    let reason: string;

    if (!opts.policy_allowed) {
      decision = 'refused_policy';
      executed = false;
      willSwitch = false;
      reason = `Policy refused UI tool '${opts.tool_name}' on pane '${targetPane}'; focus unchanged.`;
    } else if (this.reclaimedSessions.has(opts.session_id)) {
      decision = 'reclaimed_by_user';
      executed = false;
      willSwitch = false;
      reason = `Control of pane '${targetPane}' was reclaimed by the user; '${opts.tool_name}' refused without execution.`;
    } else if (opts.switches_focus && this.selection.has_active_selection) {
      decision = 'suspended_human_selection';
      executed = false;
      willSwitch = false;
      reason = `Suspended automated navigation by '${opts.tool_name}' to pane '${targetPane}' while user text selection (${this.selection.selection_length} chars) is active.`;
    } else {
      decision = 'allowed';
      executed = true;
      willSwitch = opts.switches_focus;
      reason = `${opts.agent_name} intends to control pane '${targetPane}' via '${opts.tool_name}'.`;
      const compositeKey = `${opts.session_id}::${targetPane}::${placement ?? ''}`;
      this.activeDrivenSessions.add(opts.session_id);
      this.drivenPanes.set(compositeKey, {
        pane_key: targetPane,
        session_id: opts.session_id,
        agent_name: opts.agent_name,
        last_tool: opts.tool_name,
        target_route: targetRoute,
        placement,
        acquired_at: now,
      });
    }

    this.trail.push({
      id: intentId,
      session_id: opts.session_id,
      agent_name: opts.agent_name,
      turn_id: turnId,
      tool_name: opts.tool_name,
      target_pane: targetPane,
      target_route: targetRoute,
      action_summary: opts.action_summary,
      decision,
      executed,
      timestamp: now,
    });

    const intent: PaneFocusIntent = {
      intent_id: intentId,
      session_id: opts.session_id,
      agent_name: opts.agent_name,
      tool_name: opts.tool_name,
      target_pane: targetPane,
      target_route: targetRoute,
      placement,
      action_summary: opts.action_summary,
      will_switch_focus: willSwitch,
      decision,
      executed,
      reason,
      announced_at: now,
    };
    this.pendingIntent = executed ? intent : null;
    return intent;
  }

  drivenPaneList(): DrivenPaneEntry[] {
    return [...this.drivenPanes.values()];
  }

  reclaimAll(actor = 'user'): ReclaimAllResult {
    const now = new Date().toISOString();
    const count = this.drivenPanes.size;
    const paneSet = new Set<string>();
    const sessions = new Set<string>(this.activeDrivenSessions);
    for (const entry of this.drivenPanes.values()) {
      paneSet.add(entry.pane_key);
      sessions.add(entry.session_id);
    }
    if (this.pendingIntent) {
      paneSet.add(this.pendingIntent.target_pane);
      sessions.add(this.pendingIntent.session_id);
      this.pendingIntent = null;
    }
    for (const sid of sessions) {
      this.reclaimedSessions.add(sid);
    }
    this.drivenPanes.clear();
    this.activeDrivenSessions.clear();
    const panes = [...paneSet].sort();
    const revoked = [...sessions].sort();
    return {
      reclaimed_count: count,
      reclaimed_panes: panes,
      revoked_sessions: revoked,
      actor,
      shortcut: 'Cmd+Shift+Escape',
      reclaimed_at: now,
      summary:
        count === 0 && revoked.length === 0
          ? 'No agent-driven panes were active.'
          : `Reclaimed control of ${count} driven pane(s) (${panes.join(', ')}) from ${revoked.length} session(s).`,
    };
  }

  activityTrail(): AgentUiActivityGroup[] {
    return groupAgentUiActions(this.trail);
  }
}

// ---- Reusable shell-wide deduplicated safety bridge (OT-24.18 & OT-24.19) --

/**
 * Check whether an automated focus-switching/navigation command should be
 * suspended because the human currently has an active text selection.
 * Read-only commands (`switchesFocus = false`) remain allowed.
 */
export function shouldSuspendNavigationForHumanSelection(
  switchesFocus: boolean,
  selection: HumanSelectionState = readWindowSelectionState(),
): boolean {
  return switchesFocus && selection.has_active_selection;
}

export interface UiControlStoreLike {
  driving: { agent: { session_id: string } } | null;
  recent: Array<{ ok: boolean | null; agent?: { session_id: string } | null }>;
  granted(sessionId: string): boolean;
  stop(): Promise<void>;
  setGrant(sessionId: string, enabled: boolean, opts?: { quiet?: boolean }): Promise<boolean>;
}

export interface ReclaimAllDeps {
  reclaimOnServer: () => Promise<ReclaimAllResult>;
  uiControl: UiControlStoreLike;
  extraSessionIds?: Iterable<string>;
}

/**
 * Stop every agent-driven pane and revoke its UI control grant across both the
 * server MCP guard and the live shell `uiControl` store (OT-24.19).
 */
export async function reclaimAllDrivenPanes(deps: ReclaimAllDeps): Promise<ReclaimAllResult> {
  const sessionIds = new Set<string>(deps.extraSessionIds ?? []);
  if (deps.uiControl.driving?.agent.session_id) {
    sessionIds.add(deps.uiControl.driving.agent.session_id);
  }
  for (const act of deps.uiControl.recent) {
    if (act.ok === null && act.agent?.session_id) {
      sessionIds.add(act.agent.session_id);
    }
  }

  const res = await deps.reclaimOnServer();
  for (const sid of res.revoked_sessions) {
    sessionIds.add(sid);
  }

  const serverRevoked = new Set(res.revoked_sessions);
  if (deps.uiControl.driving) {
    await deps.uiControl.stop();
  }
  for (const sid of sessionIds) {
    if (deps.uiControl.granted(sid) || serverRevoked.has(sid)) {
      await deps.uiControl.setGrant(sid, false, { quiet: true });
    }
  }
  return res;
}

export interface EventTargetLike {
  addEventListener(type: string, listener: (ev: unknown) => void): void;
  removeEventListener(type: string, listener: (ev: unknown) => void): void;
}

export interface GlobalSafetyMountOptions {
  getActivePane?: () => string;
  readSelection?: (pane?: string | null) => HumanSelectionState;
  syncSelection?: (state: HumanSelectionState) => Promise<unknown> | void;
  onSelectionChange?: (state: HumanSelectionState) => void;
  onReclaimShortcut?: () => Promise<void> | void;
  docTarget?: EventTargetLike | null;
  winTarget?: EventTargetLike | null;
}

interface MountedSafetyEntry {
  getActivePane: () => string;
  onSelectionChange?: (state: HumanSelectionState) => void;
  onReclaimShortcut?: () => Promise<void> | void;
}

/**
 * Deduplicated, reference-counted singleton manager for shell-wide
 * `selectionchange` and `Cmd/Ctrl+Shift+Escape` listeners so mounting in both
 * the app shell (`App.svelte`) and `AgentUiControlBar.svelte` registers
 * exactly ONE DOM listener pair and fires reclaim ONCE per keypress.
 */
export class GlobalAgentUiSafetyRegistry {
  private entries = new Set<MountedSafetyEntry>();
  private docTarget: EventTargetLike | null = null;
  private winTarget: EventTargetLike | null = null;
  private readSelection: (pane?: string | null) => HumanSelectionState = readWindowSelectionState;
  private syncSelection: ((state: HumanSelectionState) => Promise<unknown> | void) | null = null;
  private lastSyncedActive: boolean | null = null;
  private reclaimInFlight = false;

  private readonly onDocSelectionChange = (): void => {
    const activePane = this.currentPane();
    const next = this.readSelection(activePane);
    for (const entry of this.entries) {
      entry.onSelectionChange?.(next);
    }
    if (next.has_active_selection !== this.lastSyncedActive) {
      this.lastSyncedActive = next.has_active_selection;
      if (this.syncSelection) {
        void Promise.resolve(this.syncSelection(next)).catch(() => {});
      }
    }
  };

  private readonly onWinKeydown = (raw: unknown): void => {
    const ev = raw as ReclaimShortcutEvent & { preventDefault?: () => void };
    if (!ev || !isReclaimAllShortcut(ev)) return;
    ev.preventDefault?.();
    if (this.reclaimInFlight) return;
    // Pick the first registered reclaim handler (shell or MCP bar) so double-mounting
    // never fires two competing reclaim requests for one shortcut press.
    const handler = [...this.entries].find((e) => e.onReclaimShortcut)?.onReclaimShortcut;
    if (!handler) return;
    this.reclaimInFlight = true;
    void Promise.resolve(handler())
      .catch(() => {})
      .finally(() => {
        this.reclaimInFlight = false;
      });
  };

  private currentPane(): string {
    const all = [...this.entries];
    return all[all.length - 1]?.getActivePane() ?? 'shell';
  }

  mount(opts: GlobalSafetyMountOptions): () => void {
    const entry: MountedSafetyEntry = {
      getActivePane: opts.getActivePane ?? (() => 'shell'),
      onSelectionChange: opts.onSelectionChange,
      onReclaimShortcut: opts.onReclaimShortcut,
    };
    if (opts.readSelection) this.readSelection = opts.readSelection;
    if (opts.syncSelection) this.syncSelection = opts.syncSelection;

    const wasEmpty = this.entries.size === 0;
    this.entries.add(entry);

    if (wasEmpty) {
      this.docTarget =
        opts.docTarget !== undefined
          ? opts.docTarget
          : typeof document !== 'undefined'
            ? (document as unknown as EventTargetLike)
            : null;
      this.winTarget =
        opts.winTarget !== undefined
          ? opts.winTarget
          : typeof window !== 'undefined'
            ? (window as unknown as EventTargetLike)
            : null;
      this.docTarget?.addEventListener('selectionchange', this.onDocSelectionChange);
      this.winTarget?.addEventListener('keydown', this.onWinKeydown);
    }

    return () => {
      this.entries.delete(entry);
      if (this.entries.size === 0) {
        this.docTarget?.removeEventListener('selectionchange', this.onDocSelectionChange);
        this.winTarget?.removeEventListener('keydown', this.onWinKeydown);
        this.docTarget = null;
        this.winTarget = null;
        this.lastSyncedActive = null;
      }
    };
  }

  get mountCount(): number {
    return this.entries.size;
  }
}

export const globalAgentUiSafety = new GlobalAgentUiSafetyRegistry();
