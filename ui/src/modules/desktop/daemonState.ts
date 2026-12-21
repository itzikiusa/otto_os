// The desktop supervisor's daemon diagnosis (error-handling-5-01). The Rune
// shell installs/starts ottod under launchd and publishes what it found as
// `otto://daemon-state` (apps/desktop/src-tauri/src/supervisor.rs
// `DaemonReport`): "loaded but not answering", "install failed: launchctl
// bootstrap …", and so on. The offline screen and the menu-bar popover show
// that detail and offer the recovery the supervisor can do — Restart daemon
// (`launchctl kickstart -k`, or a reinstall when the job isn't loaded) and
// Reinstall after a failed install.
//
// Uses type-only imports so `node --test` can load it. Every
// call is a no-op outside the Rune shell.

export type LockHolderState =
  | 'none'
  | 'active_current'
  | 'active_other_build'
  | 'stale_dead_pid'
  | 'draining';

/** Mirrors `supervisor::DaemonLockDiagnosis` (OT-38.08). */
export interface DaemonLockDiagnosis {
  state: LockHolderState;
  lock_path: string;
  holder_pid?: number | null;
  holder_version?: string | null;
  holder_age_secs?: number | null;
  process_alive: boolean;
  safe_to_recover: boolean;
  explanation: string;
  recommended_action: string;
}

export type SidecarStaleReason =
  | 'binary_mismatch'
  | 'version_skew'
  | 'foreign_install_path';

/** Mirrors `supervisor::SidecarStatus` (OT-38.09). */
export interface SidecarStatus {
  stale: boolean;
  reason?: SidecarStaleReason | null;
  bundled_path?: string | null;
  installed_path?: string | null;
  running_version?: string | null;
  app_version: string;
  detail: string;
}

/** Mirrors `quit::QuitBlocker` (OT-38.19). */
export interface QuitBlocker {
  id: string;
  kind: string;
  label: string;
  cancellable: boolean;
  detail?: string | null;
}

/** Mirrors `quit::QuitBlockerReport` (OT-38.19). */
export interface QuitBlockerReport {
  can_quit_cleanly: boolean;
  blockers: QuitBlocker[];
  summary: string;
}

import type { RemoteClientVersionMismatch } from '../../lib/wsReliability.ts';
export type { RemoteClientVersionMismatch } from '../../lib/wsReliability.ts';

/** Mirrors `supervisor::DaemonReport`. */
export interface DaemonReport {
  healthy: boolean;
  installed: boolean;
  daemon_version: string | null;
  app_version: string;
  detail: string;
  api_version?: number | null;
  expected_api_version?: number | null;
  lock_diagnosis?: DaemonLockDiagnosis | null;
  sidecar_status?: SidecarStatus | null;
}

const inDesktop = (): boolean =>
  typeof window !== 'undefined' && '__OTTO_DESKTOP__' in window;

/** The supervisor's own diagnosis worth showing while the daemon is down
 *  (`null` when healthy or when it said nothing). */
export function offlineDetail(report: DaemonReport | null): string | null {
  if (!report || report.healthy) return null;
  const detail = report.detail.trim();
  return detail || null;
}

/** True when the daemon reports an API contract version incompatible with this desktop build. */
export function apiIncompatible(report: DaemonReport | null): boolean {
  if (!report) return false;
  if (report.api_version == null || report.expected_api_version == null) return false;
  return report.api_version !== report.expected_api_version;
}

/** Human-readable desktop/daemon version or UI API incompatibility diagnosis (OT-38.02). */
export function versionMismatchDetail(report: DaemonReport | null): string | null {
  if (!report) return null;
  if (apiIncompatible(report)) {
    return `Incompatible UI API: desktop expects v${report.expected_api_version}, daemon reported v${report.api_version}. Reinstall or roll back the app.`;
  }
  if (
    report.healthy &&
    report.daemon_version &&
    report.app_version &&
    report.daemon_version !== report.app_version
  ) {
    return `Version mismatch: desktop is ${report.app_version}, daemon is ${report.daemon_version}. Restart or reinstall the daemon.`;
  }
  return null;
}

/** Plain-English explanation of why the daemon lock is still held (OT-38.08). */
export function lockDiagnosisDetail(report: DaemonReport | null): string | null {
  const lock = report?.lock_diagnosis;
  if (!lock || lock.state === 'none') return null;
  const action = lock.recommended_action.trim();
  return action ? `${lock.explanation} ${action}` : lock.explanation;
}

/** True when a stale sidecar from another installed build was detected (OT-38.09). */
export function hasStaleSidecar(report: DaemonReport | null): boolean {
  return Boolean(report?.sidecar_status?.stale);
}

/** Plain-English explanation of a stale sidecar from another build (OT-38.09). */
export function staleSidecarDetail(report: DaemonReport | null): string | null {
  if (!report?.sidecar_status?.stale) return null;
  return report.sidecar_status.detail.trim() || null;
}

/** Evaluate whether a remote web client's version or API contract differs from
 *  the running daemon (OT-38.10). */
export function evaluateRemoteClientVersion(
  clientVersion: string | null,
  daemonVersion: string,
  clientApiVersion: number | null = null,
  daemonApiVersion = 1,
): RemoteClientVersionMismatch | null {
  if (clientApiVersion != null && clientApiVersion !== daemonApiVersion) {
    return {
      client_version: clientVersion,
      daemon_version: daemonVersion,
      client_api_version: clientApiVersion,
      daemon_api_version: daemonApiVersion,
      severity: 'breaking',
      detail: `Remote web client API v${clientApiVersion} is incompatible with daemon API v${daemonApiVersion}.`,
      action: 'Hard-reload the browser tab to load the matching web client.',
    };
  }
  const cleanClient = clientVersion?.trim() ?? '';
  const cleanDaemon = daemonVersion.trim();
  if (cleanClient && cleanDaemon && cleanClient !== cleanDaemon) {
    return {
      client_version: cleanClient,
      daemon_version: cleanDaemon,
      client_api_version: clientApiVersion,
      daemon_api_version: daemonApiVersion,
      severity: 'minor',
      detail: `Remote web client v${cleanClient} differs from daemon v${cleanDaemon}.`,
      action: 'Reload the page to sync UI assets with the running daemon.',
    };
  }
  return null;
}

/** Summarize active background tasks preventing normal quit (OT-38.19). */
export function quitBlockersDetail(report: QuitBlockerReport | null): string | null {
  if (!report || report.can_quit_cleanly || report.blockers.length === 0) return null;
  return report.summary.trim() || null;
}

/** The last install/bootstrap attempt failed: offer Reinstall. */
export function installFailed(report: DaemonReport | null): boolean {
  if (!report || report.healthy) return false;
  return /^install (failed|panicked)\b/.test(report.detail.trim());
}

/** A failed restart/install as one readable line. */
export function supervisorErrorText(e: unknown): string {
  const raw = (e instanceof Error ? e.message : String(e ?? '')).trim();
  return raw || 'the daemon did not respond';
}

async function invoke<T>(cmd: string): Promise<T> {
  const { invoke } = await import('#desktop/core');
  return invoke<T>(cmd);
}

export const daemonSupervisor = {
  /** Subscribe to every published report (app-wide event). */
  async onState(cb: (report: DaemonReport) => void): Promise<() => void> {
    if (!inDesktop()) return () => {};
    const { listen } = await import('#desktop/event');
    return listen<DaemonReport>('otto://daemon-state', (e) => cb(e.payload));
  },
  /** Health now, plus the last diagnosis while the daemon is down. */
  status: (): Promise<DaemonReport | null> =>
    inDesktop() ? invoke<DaemonReport>('daemon_status') : Promise.resolve(null),
  /** Install + start (single-flight in the shell); reports are published. */
  start: (): Promise<DaemonReport | null> =>
    inDesktop() ? invoke<DaemonReport>('daemon_start') : Promise.resolve(null),
  /** Replace a wedged daemon (`kickstart -k`; reinstalls an unloaded job). */
  restart: (): Promise<string | null> =>
    inDesktop() ? invoke<string>('daemon_restart') : Promise.resolve(null),
  /** Rewrite the launchd plist and bootstrap again. */
  reinstall: (): Promise<string | null> =>
    inDesktop() ? invoke<string>('daemon_install') : Promise.resolve(null),
  /** Explain why a daemon lock file is still held (OT-38.08). */
  lockDiagnosis: (): Promise<DaemonLockDiagnosis | null> =>
    inDesktop() ? invoke<DaemonLockDiagnosis>('daemon_lock_diagnosis') : Promise.resolve(null),
  /** Detect a stale sidecar installed from another build (OT-38.09). */
  sidecarStatus: (): Promise<SidecarStatus | null> =>
    inDesktop() ? invoke<SidecarStatus>('daemon_sidecar_status') : Promise.resolve(null),
  /** Identify background work preventing normal quit (OT-38.19). */
  quitBlockers: (): Promise<QuitBlockerReport | null> =>
    inDesktop() ? invoke<QuitBlockerReport>('quit_blockers') : Promise.resolve(null),
};

/** Listen immediately and query the current state for a window opened after
 * boot. A delayed initial snapshot must never overwrite a newer event or
 * start a second bootstrap after the supervisor has reported success. */
export function watchDaemon(
  onReport: (report: DaemonReport) => void,
  supervisor: Pick<typeof daemonSupervisor, 'onState' | 'status' | 'start'> = daemonSupervisor,
  onUnavailable?: () => void,
) {
  let disposed = false;
  let revision = 0;
  let stop = (): void => {};
  let poll: ReturnType<typeof setTimeout> | undefined;
  let attempt = 0;

  function observe(report: DaemonReport): void {
    if (disposed) return;
    revision++;
    clearTimeout(poll);
    onReport(report);
    if (report.healthy) { attempt = 0; return; }
    // Events normally win. Polling covers a missed final event between
    // the status snapshot and Rune's asynchronous listener installation.
    const delay = [300, 600, 1_000, 2_000][Math.min(3, attempt++)];
    poll = setTimeout(() => void refresh(), delay);
  }

  async function refresh(): Promise<void> {
    clearTimeout(poll);
    const before = revision;
    // Older bridges can lack this command or leave it pending. Bound the
    // manual retry too. An explicit swap always wins over HTTP fallback.
    let timer: ReturnType<typeof setTimeout> | undefined;
    const timeout = new Promise<null>(resolve => { timer = setTimeout(() => resolve(null), 2_000); });
    const report = await Promise.race([supervisor.status().catch(() => null), timeout]);
    clearTimeout(timer);
    if (disposed || revision !== before) return;
    if (!report) {
      if (!revision) onUnavailable?.();
      else poll = setTimeout(() => void refresh(), 2_000);
      return;
    }
    observe(report);
    if (!before && !report.healthy && !report.installed) void supervisor.start().catch(() => {});
  }

  void supervisor.onState(observe).then(fn => {
    if (disposed) fn();
    else stop = fn;
  }).catch(() => {});
  if (!revision) void refresh();
  return Object.assign(() => {
    disposed = true;
    clearTimeout(poll);
    stop();
  }, { refresh });
}
