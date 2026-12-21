// Reactive Svelte 5 bridge over `termSessionP5` for SessionView & SessionP5Bar
// (OT-05.13, OT-05.14, OT-05.15, OT-05.18, OT-05.20, OT-05.24).

import { api } from '../../lib/api/client';
import { pollWhileVisible, type Poller } from '../../lib/poll';
import { toasts } from '../../lib/toast.svelte';
import { toastError } from '../../lib/toastError';
import {
  formatSelectiveStopSummary,
  type InspectProcessesResponse,
  type ProcessSnapshot,
  type SelectiveStopReport,
  type SessionStopPlan,
  type SessionTreeTarget,
} from './processTreeStop';
import {
  termSessionP5,
  type SessionLastExitRecord,
} from '../../lib/components/termSessionP5Registry';
import type { WsTermInputTrailEntry } from '../../lib/components/termProtocol';
import type {
  ShellCwdStatus,
  ShellIntegrationReport,
  SilentShellPromptStatus,
} from '../../lib/components/termShellTelemetry';
import type { InputTrailEntry, StayAwakeSessionSnapshot } from './sessionOpsP5';

interface DaemonStayAwakeResp {
  scope:
    | { mode: 'off' }
    | { mode: 'until_build_exits'; build_id: string; command: string; armed_at_ms: number }
    | { mode: 'pinned' };
  keeps_awake: boolean;
}

class SessionP5Store {
  private rev = $state(0);
  private clockMs = $state(Date.now());
  private clockTimer: Poller | null = null;
  private clockConsumers = 0;

  constructor() {
    termSessionP5.subscribe(() => {
      this.rev++;
    });
    termSessionP5.onBuildExitRelease((sessionId, buildId, exitCode) => {
      void api
        .post(`/sessions/${encodeURIComponent(sessionId)}/stay-awake/build-exit`, {
          build_id: buildId,
          exit_code: exitCode,
        })
        .catch(() => {
          /* best-effort sync when build exits while offline */
        });
    });
  }

  /** Retain a lightweight 10s silence clock while at least one SessionView is mounted. */
  retainClock(): () => void {
    this.clockConsumers++;
    if (!this.clockTimer) {
      this.clockTimer = pollWhileVisible(() => {
        this.clockMs = Date.now();
      }, { ms: 10_000, jitter: 0 });
    }
    return () => {
      this.clockConsumers = Math.max(0, this.clockConsumers - 1);
      if (this.clockConsumers === 0 && this.clockTimer !== null) {
        this.clockTimer.stop();
        this.clockTimer = null;
      }
    };
  }

  setSessionRoot(sessionId: string, rootCwd: string | null | undefined): void {
    termSessionP5.setSessionRoot(sessionId, rootCwd);
  }

  cwdStatus(sessionId: string): ShellCwdStatus | null {
    void this.rev;
    return termSessionP5.cwdStatus(sessionId);
  }

  latestPhoneEntry(sessionId: string): InputTrailEntry | null {
    void this.rev;
    const entry = termSessionP5.latestPhoneEntry(sessionId);
    if (!entry) return null;
    return {
      seq: entry.seq,
      sessionId: entry.sessionId,
      origin: entry.origin,
      deviceLabel: entry.deviceLabel,
      byteCount: entry.byteCount,
      preview: entry.preview,
      timestampMs: entry.timestampMs,
    };
  }

  shellHealth(sessionId: string, processIdle: boolean): ShellIntegrationReport | null {
    void this.rev;
    return termSessionP5.shellHealth(sessionId, processIdle);
  }

  silentPrompt(sessionId: string): SilentShellPromptStatus {
    void this.rev;
    return termSessionP5.silentPrompt(sessionId, this.clockMs);
  }

  lastExit(sessionId: string): SessionLastExitRecord | null {
    void this.rev;
    return termSessionP5.lastExit(sessionId);
  }

  stayAwake(sessionId: string, pinnedKeepAlive: boolean): StayAwakeSessionSnapshot {
    void this.rev;
    const rec = termSessionP5.stayAwake(sessionId);
    if (rec.mode === 'until_build_exits' && rec.buildId) {
      return {
        sessionId,
        scope: {
          mode: 'until_build_exits',
          buildId: rec.buildId,
          command: rec.command ?? 'Current build',
          armedAtMs: rec.armedAtMs ?? Date.now(),
        },
        keepsAwake: true,
        lastReleasedAtMs: rec.lastReleasedAtMs,
        lastBuildExitCode: rec.lastBuildExitCode,
        badgeLabel: 'Awake until build exits',
      };
    }
    if (pinnedKeepAlive) {
      return {
        sessionId,
        scope: { mode: 'pinned', armedAtMs: rec.armedAtMs ?? 0 },
        keepsAwake: true,
        lastReleasedAtMs: rec.lastReleasedAtMs,
        lastBuildExitCode: rec.lastBuildExitCode,
        badgeLabel: 'Stay awake (pinned)',
      };
    }
    return {
      sessionId,
      scope: { mode: 'off' },
      keepsAwake: false,
      lastReleasedAtMs: rec.lastReleasedAtMs,
      lastBuildExitCode: rec.lastBuildExitCode,
      badgeLabel: null,
    };
  }

  /** Hydrate trusted input trail + build-scoped stay-awake hold from daemon on attach/reconnect. */
  async syncSession(sessionId: string): Promise<void> {
    if (!sessionId) return;
    await Promise.allSettled([
      api
        .get<{ entries: WsTermInputTrailEntry[] }>(
          `/sessions/${encodeURIComponent(sessionId)}/input-trail`,
        )
        .then((res) => {
          if (Array.isArray(res?.entries)) termSessionP5.applyServerInputTrail(res.entries);
        }),
      api
        .get<DaemonStayAwakeResp>(`/sessions/${encodeURIComponent(sessionId)}/stay-awake`)
        .then((res) => {
          if (!res?.scope) return;
          if (res.scope.mode === 'until_build_exits') {
            termSessionP5.setStayAwakeState(sessionId, {
              mode: 'until_build_exits',
              buildId: res.scope.build_id,
              command: res.scope.command,
              armedAtMs: res.scope.armed_at_ms,
              lastReleasedAtMs: null,
              lastBuildExitCode: null,
              badgeLabel: 'Awake until build exits',
            });
          } else {
            const cur = termSessionP5.stayAwake(sessionId);
            if (cur.mode === 'until_build_exits') {
              termSessionP5.setStayAwakeState(sessionId, {
                ...cur,
                mode: 'off',
                buildId: null,
                command: null,
                badgeLabel: null,
              });
            }
          }
        }),
    ]);
  }

  async armUntilBuildExits(sessionId: string, command = 'Current build'): Promise<void> {
    const active = termSessionP5.commandIndex.activeBlock(sessionId);
    const effectiveCommand =
      command && command !== 'Current build' ? command : (active?.command || command);
    const buildId = active ? `build-${active.id}-${Date.now()}` : `build-${Date.now()}`;
    const res = await api.post<DaemonStayAwakeResp>(
      `/sessions/${encodeURIComponent(sessionId)}/stay-awake`,
      { mode: 'until_build_exits', build_id: buildId, command: effectiveCommand },
    );
    const scope = res?.scope;
    termSessionP5.setStayAwakeState(sessionId, {
      mode: 'until_build_exits',
      buildId: scope?.mode === 'until_build_exits' ? scope.build_id : buildId,
      command: scope?.mode === 'until_build_exits' ? scope.command : effectiveCommand,
      commandBlockId: active?.id ?? null,
      commandFingerprint: active?.fingerprint ?? null,
      armedAtMs: scope?.mode === 'until_build_exits' ? scope.armed_at_ms : Date.now(),
      lastReleasedAtMs: null,
      lastBuildExitCode: null,
      badgeLabel: 'Awake until build exits',
    });
  }

  async clearBuildStayAwake(sessionId: string): Promise<void> {
    await api.post(`/sessions/${encodeURIComponent(sessionId)}/stay-awake`, { mode: 'off' });
    const cur = termSessionP5.stayAwake(sessionId);
    termSessionP5.setStayAwakeState(sessionId, {
      ...cur,
      mode: 'off',
      buildId: null,
      command: null,
      armedAtMs: null,
      badgeLabel: null,
    });
  }
}

export const sessionP5 = new SessionP5Store();

/** Fetch live OS process tree + verified ownership from daemon (OT-05.03). */
export function inspectSessionProcesses(sessionId: string): Promise<InspectProcessesResponse> {
  return api.get<InspectProcessesResponse>(
    `/sessions/${encodeURIComponent(sessionId)}/processes`,
  );
}

/** Revalidate ownership on daemon and signal ONLY explicitly selected PIDs (OT-05.03). */
export function stopSessionProcesses(
  sessionId: string,
  selectedPids: readonly number[],
): Promise<SelectiveStopReport> {
  return api.post<SelectiveStopReport>(
    `/sessions/${encodeURIComponent(sessionId)}/stop-processes`,
    { selected_pids: [...selectedPids] },
  );
}

/** Reactive per-pane controller for daemon-backed selective process tree stop (OT-05.03). */
export function createStopTreeController(getSessionId: () => string) {
  let open = $state(false);
  let loading = $state(false);
  let busy = $state(false);
  let error = $state<string | null>(null);
  let data = $state<{ target: SessionTreeTarget; snapshots: ProcessSnapshot[] } | null>(null);

  return {
    get open() { return open; },
    get loading() { return loading; },
    get busy() { return busy; },
    get error() { return error; },
    get data() { return data; },
    close() { open = false; },
    async inspect(): Promise<void> {
      open = true;
      loading = true;
      error = null;
      data = null;
      const targetId = getSessionId();
      try {
        const res = await inspectSessionProcesses(targetId);
        if (targetId === getSessionId()) data = { target: res.target, snapshots: res.snapshots };
      } catch (e) {
        if (targetId === getSessionId()) {
          error = e instanceof Error ? e.message : 'Couldn’t inspect live session processes.';
        }
      } finally {
        if (targetId === getSessionId()) loading = false;
      }
    },
    async confirm(plan: SessionStopPlan): Promise<void> {
      busy = true;
      try {
        const report = await stopSessionProcesses(getSessionId(), plan.selected_pids);
        toasts.info('Session processes updated', formatSelectiveStopSummary(report));
        open = false;
      } catch (e) {
        toastError('Couldn’t stop the selected processes', e);
      } finally {
        busy = false;
      }
    },
  };
}

/** Toggle a daemon-backed build-scoped stay-awake hold with user feedback (OT-05.15). */
export async function toggleBuildStayAwakeHold(
  sessionId: string,
  currentlyArmed: boolean,
): Promise<void> {
  try {
    if (currentlyArmed) {
      await sessionP5.clearBuildStayAwake(sessionId);
      toasts.info('Build stay-awake cleared', 'Normal idle suspension applies again.');
    } else {
      await sessionP5.armUntilBuildExits(sessionId);
      toasts.info(
        'Awake until build exits',
        'Session stays awake until the current build exits, then releases automatically.',
      );
    }
  } catch (e) {
    toastError('Couldn’t update build stay-awake hold', e);
  }
}
