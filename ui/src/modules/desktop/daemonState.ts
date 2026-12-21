// The desktop supervisor's daemon diagnosis (error-handling-5-01). The Rune
// shell installs/starts ottod under launchd and publishes what it found as
// `otto://daemon-state` (apps/desktop/src-tauri/src/supervisor.rs
// `DaemonReport`): "loaded but not answering", "install failed: launchctl
// bootstrap …", and so on. The offline screen and the menu-bar popover show
// that detail and offer the recovery the supervisor can do — Restart daemon
// (`launchctl kickstart -k`, or a reinstall when the job isn't loaded) and
// Reinstall after a failed install.
//
// Self-contained (no relative imports) so `node --test` can load it. Every
// call is a no-op outside the Rune shell.

/** Mirrors `supervisor::DaemonReport`. */
export interface DaemonReport {
  healthy: boolean;
  installed: boolean;
  daemon_version: string | null;
  app_version: string;
  detail: string;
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

/** A HEALTHY daemon the supervisor flagged anyway (VS-01): the running
 *  daemon is not this app's version, e.g. an update that failed while the
 *  old daemon kept answering (`supervisor::healthy_detail`). `null` when
 *  healthy and matching, or not healthy (see `offlineDetail`). */
export function healthyWarning(report: DaemonReport | null): string | null {
  if (!report?.healthy) return null;
  const detail = report.detail.trim();
  if (/^version mismatch:/.test(detail)) return detail;
  const running = report.daemon_version?.trim();
  if (running && running !== report.app_version.trim()) {
    return `version mismatch: running daemon ${running}, app ${report.app_version}`;
  }
  return null;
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
