// Desktop startup phase attribution, cold-launch vs window-reopen accounting,
// last-active-pane-first priority scheduling, deferred indexing gate, and
// monitor-removal window recovery (OT-38.04, OT-38.05, OT-38.06, OT-38.07,
// OT-38.20).
//
// Self-contained (zero raw JSON.parse, no Svelte rune coupling) so `node --test`
// can load and verify every path directly.

export type LaunchKind = 'cold_launch' | 'window_reopen';

export interface StartupPhaseRecord {
  phase: string;
  start_ms: number;
  duration_ms: number;
  blocks_first_interaction: boolean;
  detail?: string | null;
}

export type IndexingGateState = 'pending_first_interaction' | 'settling' | 'released';

export interface StartupSummary {
  launch_kind: LaunchKind;
  cold_launch_ms: number | null;
  first_interaction_ms: number | null;
  slowest_phase: string | null;
  slowest_phase_ms: number;
  delayed_reason: string | null;
  phases: StartupPhaseRecord[];
  reopen_count: number;
  last_reopen_ms: number | null;
  reopen_samples_ms: number[];
  active_pane_first: boolean;
  background_dashboards_deferred: boolean;
  indexing_state: IndexingGateState;
}

export interface LastActivePane {
  window_label: string;
  pane_id: string;
  route: string;
  recorded_at: number;
}

export interface StartupDelayAnalysis {
  slowestPhase: string | null;
  durationMs: number;
  totalBlockingMs: number;
  reason: string | null;
}

/** Identify which startup phase delayed first interaction (OT-38.04). */
export function analyzeStartupDelay(phases: StartupPhaseRecord[]): StartupDelayAnalysis {
  const blocking = phases.filter((p) => p.blocks_first_interaction);
  const pool = blocking.length > 0 ? blocking : phases;
  let slowest: StartupPhaseRecord | null = null;
  let totalBlockingMs = 0;
  for (const p of blocking) {
    totalBlockingMs += Math.max(0, p.duration_ms);
  }
  for (const p of pool) {
    if (!slowest || p.duration_ms > slowest.duration_ms) {
      slowest = p;
    }
  }
  if (!slowest) {
    return { slowestPhase: null, durationMs: 0, totalBlockingMs, reason: null };
  }
  return {
    slowestPhase: slowest.phase,
    durationMs: slowest.duration_ms,
    totalBlockingMs,
    reason:
      slowest.duration_ms > 0
        ? `${slowest.phase} delayed first interaction by ${Math.round(slowest.duration_ms)} ms`
        : null,
  };
}

/** Measures cold process launch separately from subsequent window reopens
 *  (OT-38.05) so warm Dock clicks never distort cold-boot latency. */
export class LaunchMeasurementTracker {
  private coldLaunchMs: number | null = null;
  private reopenSamplesMs: number[] = [];
  private phases: StartupPhaseRecord[] = [];

  recordPhase(record: StartupPhaseRecord): void {
    this.phases.push(record);
  }

  recordColdLaunch(ms: number): void {
    if (this.coldLaunchMs === null && Number.isFinite(ms) && ms >= 0) {
      this.coldLaunchMs = Math.round(ms);
    }
  }

  recordWindowReopen(ms: number): void {
    if (!Number.isFinite(ms) || ms < 0) return;
    if (this.reopenSamplesMs.length >= 64) this.reopenSamplesMs.shift();
    this.reopenSamplesMs.push(Math.round(ms));
  }

  snapshot(opts?: {
    activePaneFirst?: boolean;
    backgroundDashboardsDeferred?: boolean;
    indexingState?: IndexingGateState;
  }): StartupSummary {
    const delay = analyzeStartupDelay(this.phases);
    const lastReopen =
      this.reopenSamplesMs.length > 0
        ? this.reopenSamplesMs[this.reopenSamplesMs.length - 1]
        : null;
    return {
      launch_kind: 'cold_launch',
      cold_launch_ms: this.coldLaunchMs,
      first_interaction_ms: this.coldLaunchMs,
      slowest_phase: delay.slowestPhase,
      slowest_phase_ms: delay.durationMs,
      delayed_reason: delay.reason,
      phases: [...this.phases],
      reopen_count: this.reopenSamplesMs.length,
      last_reopen_ms: lastReopen,
      reopen_samples_ms: [...this.reopenSamplesMs],
      active_pane_first: opts?.activePaneFirst ?? true,
      background_dashboards_deferred: opts?.backgroundDashboardsDeferred ?? false,
      indexing_state: opts?.indexingState ?? 'released',
    };
  }
}

export type StartupLoadTier = 'active_pane' | 'background_dashboard';

export interface ScheduledLoad {
  id: string;
  tier: StartupLoadTier;
  run: () => void;
}

/** Loads the persisted last active pane before background dashboards (OT-38.06). */
export class ActivePanePriorityScheduler {
  private activeReady = false;
  private executedOrder: string[] = [];
  private pendingDashboards: ScheduledLoad[] = [];
  private lastActivePane: LastActivePane | null;

  constructor(lastActivePane: LastActivePane | null = null) {
    this.lastActivePane = lastActivePane;
  }

  getLastActivePane(): LastActivePane | null {
    return this.lastActivePane;
  }

  isActivePaneReady(): boolean {
    return this.activeReady;
  }

  getExecutedOrder(): string[] {
    return [...this.executedOrder];
  }

  getPendingDashboardCount(): number {
    return this.pendingDashboards.length;
  }

  scheduleActivePane(id: string, run: () => void): void {
    run();
    this.executedOrder.push(id);
  }

  scheduleBackgroundDashboard(id: string, run: () => void): boolean {
    if (this.activeReady) {
      run();
      this.executedOrder.push(id);
      return true;
    }
    this.pendingDashboards.push({ id, tier: 'background_dashboard', run });
    return false;
  }

  markActivePaneReady(): string[] {
    if (this.activeReady) return [];
    this.activeReady = true;
    const flushed: string[] = [];
    const queue = this.pendingDashboards.splice(0, this.pendingDashboards.length);
    for (const item of queue) {
      item.run();
      this.executedOrder.push(item.id);
      flushed.push(item.id);
    }
    return flushed;
  }
}

/** Defers background indexing work until the first user interaction settles
 *  for `settleMs` (or until `maxWaitMs` elapses unattended) (OT-38.07). */
export class DeferredIndexingGate {
  private state: IndexingGateState = 'pending_first_interaction';
  private firstInteractionAtMs: number | null = null;
  private releasedAtMs: number | null = null;
  private readonly settleMs: number;
  private readonly maxWaitMs: number;
  private deferred: Array<{ id: string; run: () => void }> = [];

  constructor(settleMs = 600, maxWaitMs = 8_000) {
    this.settleMs = settleMs;
    this.maxWaitMs = maxWaitMs;
  }

  getState(): IndexingGateState {
    return this.state;
  }

  getReleasedAtMs(): number | null {
    return this.releasedAtMs;
  }

  getPendingIds(): string[] {
    return this.deferred.map((t) => t.id);
  }

  enqueue(id: string, run: () => void): boolean {
    if (this.state === 'released') {
      run();
      return true;
    }
    if (!this.deferred.some((t) => t.id === id)) {
      this.deferred.push({ id, run });
    }
    return false;
  }

  recordInteraction(elapsedMs: number): void {
    if (this.state === 'released') return;
    this.firstInteractionAtMs = elapsedMs;
    this.state = 'settling';
  }

  poll(nowMs: number): string[] {
    if (this.state === 'released') return [];
    const ready =
      this.firstInteractionAtMs !== null
        ? nowMs - this.firstInteractionAtMs >= this.settleMs
        : nowMs >= this.maxWaitMs;
    if (!ready) return [];
    this.state = 'released';
    this.releasedAtMs = nowMs;
    const released: string[] = [];
    const pending = this.deferred.splice(0, this.deferred.length);
    for (const task of pending) {
      task.run();
      released.push(task.id);
    }
    return released;
  }
}

// ============================================================================
// OT-38.20: Recover window positions after a monitor is removed
// ============================================================================

export interface DisplayBounds {
  x: number;
  y: number;
  w: number;
  h: number;
}

export interface WindowFrame {
  label: string;
  x: number;
  y: number;
  w: number;
  h: number;
  fullscreen?: boolean;
  scale?: number | null;
}

export interface RecoveredWindow {
  label: string;
  previous: WindowFrame;
  recovered: WindowFrame;
  reason: string;
}

export interface WindowRecoveryReport {
  recovered: RecoveredWindow[];
  unchanged: string[];
  display_count: number;
}

function titleBarVisible(frame: WindowFrame, displays: DisplayBounds[]): boolean {
  return displays.some(
    (d) =>
      frame.x + frame.w > d.x + 40 &&
      frame.x < d.x + d.w - 40 &&
      frame.y >= d.y - 20 &&
      frame.y < d.y + d.h - 40,
  );
}

function fitToDisplay(frame: WindowFrame, d: DisplayBounds): WindowFrame {
  const w = Math.min(frame.w, d.w);
  const h = Math.min(frame.h, d.h);
  const x = Math.max(d.x, Math.min(frame.x, d.x + d.w - w));
  const y = Math.max(d.y, Math.min(frame.y, d.y + d.h - h));
  return { ...frame, x, y, w, h };
}

/** Relocate any windows left stranded off-screen after a monitor is removed
 *  onto the primary surviving display with a +28 px cascade (OT-38.20). */
export function recoverWindowsAfterMonitorRemoval(
  frames: WindowFrame[],
  displays: DisplayBounds[],
): WindowRecoveryReport {
  if (displays.length === 0) {
    return {
      recovered: [],
      unchanged: frames.map((f) => f.label),
      display_count: 0,
    };
  }
  const primary = displays[0];
  const recovered: RecoveredWindow[] = [];
  const unchanged: string[] = [];
  let cascade = 0;

  for (const frame of frames) {
    if (titleBarVisible(frame, displays)) {
      unchanged.push(frame.label);
      continue;
    }
    const base: WindowFrame = {
      ...frame,
      x: primary.x + Math.floor(Math.max(0, primary.w - frame.w) / 2) + cascade * 28,
      y: primary.y + Math.floor(Math.max(0, primary.h - frame.h) / 2) + cascade * 28,
    };
    const fitted = fitToDisplay(base, primary);
    cascade += 1;
    recovered.push({
      label: frame.label,
      previous: { ...frame },
      recovered: fitted,
      reason: 'Title bar was outside attached displays after monitor removal',
    });
  }

  return {
    recovered,
    unchanged,
    display_count: displays.length,
  };
}

const inDesktop = (): boolean =>
  typeof window !== 'undefined' && '__OTTO_DESKTOP__' in window;

async function invokeDesktop<T>(cmd: string, args?: Record<string, unknown>): Promise<T | null> {
  if (!inDesktop()) return null;
  const { invoke } = await import('#desktop/core');
  return invoke<T>(cmd, args);
}

export interface StartupDiagnosticsPrefs {
  enabled: boolean;
  updated_at: number;
}

export const desktopStartup = {
  summary: (): Promise<StartupSummary | null> => invokeDesktop<StartupSummary>('startup_summary'),
  markInteractive: (elapsedMs?: number): Promise<StartupSummary | null> =>
    invokeDesktop<StartupSummary>('startup_mark_interactive', { elapsedMs: elapsedMs ?? null }),
  recordActivePane: (windowLabel: string, paneId: string, route: string): Promise<null> =>
    invokeDesktop<null>('startup_record_active_pane', { windowLabel, paneId, route }),
  lastActivePane: (): Promise<LastActivePane | null> =>
    invokeDesktop<LastActivePane>('startup_last_active_pane'),
  enqueueIndexing: (taskId: string): Promise<boolean | null> =>
    invokeDesktop<boolean>('startup_enqueue_indexing', { taskId }),
  pollIndexing: (): Promise<string[] | null> =>
    invokeDesktop<string[]>('startup_poll_indexing'),
  getDiagnosticsOptIn: (): Promise<StartupDiagnosticsPrefs | null> =>
    invokeDesktop<StartupDiagnosticsPrefs>('startup_get_diagnostics_opt_in'),
  setDiagnosticsOptIn: (enabled: boolean): Promise<StartupDiagnosticsPrefs | null> =>
    invokeDesktop<StartupDiagnosticsPrefs>('startup_set_diagnostics_opt_in', { enabled }),
  diagnosticsBundle: (): Promise<unknown> =>
    invokeDesktop<unknown>('startup_diagnostics_bundle'),
  recoverOffscreenWindows: (): Promise<WindowRecoveryReport | null> =>
    invokeDesktop<WindowRecoveryReport>('windows_recover_offscreen'),
};
