// App updates (the desktop shell's updater, apps/desktop/src-tauri/src/updater/mod.rs).
// The shell checks, downloads, verifies and stages a release build and owns the
// truth; this store mirrors it (`otto://update`) for the sidebar row, the
// Update dialog and Settings ▸ Updates. Only the root account in the desktop
// app ever sees any of it (the phone and the remote web never do), and a
// source build only says where its updates come from (git).
//
// Restarting ends some work (connection terminals, background agents, debug
// runs…): the dialog lists what keeps running and what ends from the daemon's
// own count (`GET /system/restart-impact`) and asks once more only when
// something would end. The shell checks every 30 min and, with "Install
// updates automatically", downloads in the background; a staged update then
// shows "Restart to update to <v>" by the account chip and in the Otto menu,
// which name what keeps running before the restart. Nothing here restarts on
// its own.

import { effectiveReadyVersionForReminder, type BackgroundFailureHistory, type RestartDeferral } from '../updateReminder';
import { isDesktopApp } from '../desktop';
import { api } from '../api/client';
import { confirmer } from '../confirm.svelte';
import { toasts } from '../toast.svelte';
import { loadErrorText } from '../loadError';
import type { RestartImpact, RestartImpactItem } from '../api/types';

export type UpdatePhase = 'idle' | 'checking' | 'up_to_date' | 'available' | 'downloading' | 'staged' | 'restarting' | 'error';

/** How the last install went (the finisher's result), until `update_result_seen`. */
export interface UpdateResult {
  ok: boolean;
  /** The version itself failed, so the shell skipped it. */
  skip?: boolean;
  from: string;
  to: string;
  reason?: string;
  /** The finisher's log file. */
  log?: string;
}

/** A release newer than the bundle already staged on disk. */
export interface NewerUpdate {
  version: string;
  /** Release notes: UNTRUSTED markdown (rendered sanitised). */
  notes?: string | null;
  /** RFC 3339. */
  date?: string | null;
  /** Archive bytes. */
  size?: number | null;
  release_url?: string | null;
}

/** Mirrors the shell's `otto://update` payload (updater/mod.rs `UpdateState`). */
export interface UpdateState {
  phase: UpdatePhase;
  channel: 'release' | 'source';
  current: string;
  version?: string | null;
  /** Release notes: UNTRUSTED markdown (rendered sanitised). */
  notes?: string | null;
  /** RFC 3339. */
  date?: string | null;
  /** Archive bytes. */
  size?: number | null;
  received?: number;
  error?: string | null;
  error_kind?: 'offline' | 'blocked' | 'disk' | 'verify' | 'failed' | null;
  /** Why this copy can't install updates (not in /Applications, not writable…). */
  blocked?: string | null;
  skipped?: string | null;
  auto_install?: boolean;
  /** Release candidates are offered too. */
  prereleases?: boolean;
  /** Unix seconds of the last finished check. */
  last_check?: number | null;
  last_result?: UpdateResult | null;
  restart_deferral?: RestartDeferral | null;
  failure_history?: BackgroundFailureHistory | null;
  release_url?: string | null;
  /** True while checking for a release newer than the already-staged bundle. */
  checking_newer?: boolean;
  /** A release newer than the staged bundle (`phase === 'staged'`). */
  newer?: NewerUpdate | null;
}


/** "Downloading… 42 %" (no percentage while the size is unknown). */
export function progressText(s: UpdateState): string {
  const pct = s.size ? Math.min(100, Math.floor(((s.received ?? 0) / s.size) * 100)) : null;
  return pct === null ? 'Downloading…' : `Downloading… ${pct} %`;
}

/** The quiet sidebar row, or null when there is nothing to say. Silent for
 *  up-to-date, checking, a failed automatic check, a skipped version, a
 *  source build, and a staged update (the footer's Restart button says that). */
export function rowLabel(s: UpdateState | null, failed: UpdateResult | null): string | null {
  if (failed) return 'Update failed and was undone';
  if (!s || s.channel !== 'release' || !s.version) return null;
  if (s.phase === 'downloading') return progressText(s);
  if ((s.phase === 'available' || s.phase === 'error') && s.version !== s.skipped) return `Update to ${s.version}`;
  return null;
}

/** The Navigator reminder follows the shell's version-specific deferral. */
export function readyVersion(s: UpdateState | null, nowSecs?: number): string | null {
  return effectiveReadyVersionForReminder(s, nowSecs);
}

export type DialogKind = 'checking' | 'uptodate' | 'available' | 'downloading' | 'staged' | 'restarting' | 'error' | 'source' | 'failed';

/** What the Update dialog shows, and its ONE primary button. `action` null =
 *  the button is a disabled progress label. */
export function dialogView(
  s: UpdateState | null,
  failed: UpdateResult | null,
  checkError: string | null,
): { kind: DialogKind; primary: { label: string; action: 'download' | 'download_newer' | 'restart' | 'close' | null } } {
  if (failed) return { kind: 'failed', primary: { label: 'Close', action: 'close' } };
  if (s?.channel === 'source') return { kind: 'source', primary: { label: 'Close', action: 'close' } };
  // A failed check shows its own inline Retry (LoadState); the button closes.
  if (checkError) return { kind: 'error', primary: { label: 'Close', action: 'close' } };
  if (!s) return { kind: 'checking', primary: { label: 'Checking…', action: null } };
  switch (s.phase) {
    case 'checking':
      return { kind: 'checking', primary: { label: 'Checking…', action: null } };
    case 'available':
      // This copy can't install (outside /Applications, not writable): say why, nothing to press.
      if (s.blocked) return { kind: 'available', primary: { label: 'Close', action: 'close' } };
      return { kind: 'available', primary: { label: 'Download and install', action: 'download' } };
    case 'downloading':
      return { kind: 'downloading', primary: { label: progressText(s), action: null } };
    case 'staged':
      if (s.newer && !s.blocked) {
        return { kind: 'staged', primary: { label: `Download ${s.newer.version} instead`, action: 'download_newer' } };
      }
      return { kind: 'staged', primary: { label: 'Restart to finish', action: 'restart' } };
    case 'restarting':
      return { kind: 'restarting', primary: { label: 'Restarting…', action: null } };
    case 'error':
      // A failed download keeps its version: retrying is downloading again.
      return { kind: 'error', primary: s.version && !s.blocked ? { label: 'Try again', action: 'download' } : { label: 'Close', action: 'close' } };
    default:
      return { kind: 'uptodate', primary: { label: 'Close', action: 'close' } };
  }
}

const line = (l: RestartImpactItem): string => `${l.count} ${l.label}${l.detail?.length ? ` (${l.detail.join(', ')})` : ''}`;

/** The restart step: what keeps running, what ends, and the button. An
 *  unknown impact (the count failed) is treated as "something may end". */
export function restartPlan(impact: RestartImpact | null): { keeps: string[]; ends: string[]; endCount: number; label: string; confirm: boolean } {
  const live = (ls: RestartImpactItem[] | undefined) => (ls ?? []).filter((l) => l.count > 0);
  const ends = live(impact?.ends);
  const endCount = ends.reduce((n, l) => n + l.count, 0);
  return {
    keeps: live(impact?.keeps).map(line),
    ends: ends.map(line),
    endCount,
    label: endCount ? `Restart and end ${endCount}` : 'Restart now',
    confirm: endCount > 0 || impact === null,
  };
}

/** The one confirm before a restart, or null to restart at once. Something
 *  ends (or the count failed): always asked, as in the dialog. `shown` = the
 *  dialog already lists what keeps running; from the footer button or the
 *  menu, running work is named once ("4 sessions keep running…"). */
export function restartAsk(
  impact: RestartImpact | null,
  version: string | null | undefined,
  shown: boolean,
): { message: string; title: string; confirmLabel: string; danger: boolean } | null {
  const plan = restartPlan(impact);
  const title = `Restart to update to ${version ?? 'the new version'}?`;
  if (plan.confirm) {
    const message = plan.endCount
      ? `Restarting Otto ends: ${plan.ends.join('; ')}. Everything else keeps running.`
      : 'Otto couldn’t count what a restart ends. Some work may stop.';
    return { message, title, confirmLabel: plan.label, danger: plan.endCount > 0 };
  }
  if (shown || !plan.keeps.length) return null;
  const one = (impact?.keeps ?? []).filter((l) => l.count > 0).reduce((n, l) => n + l.count, 0) === 1;
  return { message: `${plan.keeps.join(', ')} ${one ? 'keeps' : 'keep'} running; Otto restarts and picks up where it was.`, title, confirmLabel: plan.label, danger: false };
}

async function call<T>(cmd: string, args?: Record<string, unknown>): Promise<T> {
  const { invoke } = await import('#desktop/core');
  return invoke<T>(cmd, args);
}

class UpdatesStore {
  state = $state<UpdateState | null>(null);
  /** The last update was rolled back (shown until dismissed). */
  failed = $state<UpdateResult | null>(null);
  open = $state(false);
  /** A check the person asked for failed (automatic ones stay silent). */
  checkError = $state<string | null>(null);
  /** A download / restart / prefs action failed, shown inline. */
  actionError = $state<string | null>(null);
  impact = $state<RestartImpact | null>(null);
  impactError = $state<string | null>(null);
  restarting = $state(false);
  /** True while `restartNow` runs its bounded pre-restart check + impact count. */
  checkingBeforeRestart = $state(false);
  #listening: Promise<void> | null = null;
  #toasts = false;
  #impactSeq = 0;
  #restartPending = false;
  #reminderTimer: ReturnType<typeof setTimeout> | undefined;

  /** Read the shell's state once and follow its broadcasts (idempotent).
   *  `toasts`: this window announces how the last update went (main only). */
  init(toastsHere: boolean): Promise<void> {
    if (!isDesktopApp) return Promise.resolve();
    if (this.#listening) return this.#listening;
    this.#toasts = toastsHere;
    // Listen before taking the snapshot. The menu is live as soon as this
    // promise settles, even if the update dialog chunk is still loading.
    this.#listening = import('#desktop/event').then(async ({ listen }) => {
      let received = false;
      await listen<UpdateState>('otto://update', (e) => {
        received = true;
        this.apply(e.payload);
      }).catch(() => {});
      void call<UpdateState>('update_state').then((state) => {
        if (!received) this.apply(state);
      }).catch(() => {});
    }).catch(() => { this.#listening = null; });
    return this.#listening;
  }

  apply(s: UpdateState): void {
    const r = s.last_result;
    if (r && this.#toasts) {
      // A success is said once (then forgotten); a rollback stays until dismissed.
      if (r.ok) {
        toasts.success(`Updated to ${r.to}`);
        void call('update_result_seen').catch(() => {});
      } else this.failed = r;
    }
    this.state = s;
    this.#scheduleReminder();
    if (s.phase !== 'staged') { this.#impactSeq++; this.impact = null; }
  }

  // Expiry alone doesn't trigger a shell broadcast. Invalidate the footer
  // without replaying the install result or overwriting newer shell state.
  #scheduleReminder(): void {
    clearTimeout(this.#reminderTimer);
    const s = this.state;
    const deferral = s?.restart_deferral;
    if (!deferral || s?.phase !== 'staged' || s.version !== deferral.version) return;
    const remaining = deferral.until_epoch_secs * 1000 - Date.now();
    if (remaining > 0) {
      this.#reminderTimer = setTimeout(() => {
        if (this.state !== s) return;
        this.state = { ...s };
        this.#scheduleReminder();
      }, Math.min(remaining, 2_147_483_647));
    }
  }

  get row(): string | null {
    return rowLabel(this.state, this.failed);
  }

  /** `check`: check now and say the outcome (Settings' button). Otto ▸ Check
   *  for Updates… opens it without: the shell already started that check. */
  openDialog(check = false): void {
    this.open = true;
    this.actionError = null;
    if (check) void this.check();
    if (this.state?.phase === 'staged') void this.loadImpact();
  }

  close(): void {
    this.open = false;
  }

  /** A check the person asked for; its failure (offline…) arrives as an
   *  error state and is shown, unlike an automatic one's. */
  async check(): Promise<void> {
    if (!isDesktopApp) return;
    this.checkError = null;
    try {
      const s = await call<UpdateState>('update_check');
      this.apply(s);
      if (s.phase === 'error' && !s.version) this.checkError = s.error || 'The check failed.';
    } catch (e) {
      if (this.state?.phase !== 'staged') this.checkError = loadErrorText(e);
    }
  }

  async download(): Promise<void> {
    await this.#act(() => call<UpdateState>('update_download'));
  }

  /** Download the superseding newer release instead of installing the older
   *  staged bundle (leaves the staged bundle untouched until verify succeeds). */
  async downloadNewer(): Promise<void> {
    await this.#act(() => call<UpdateState>('update_download_newer'));
  }

  /** Run a shell command that answers with the new state; a throw shows inline. */
  async #act(run: () => Promise<UpdateState>): Promise<void> {
    this.actionError = null;
    try {
      this.apply(await run());
    } catch (e) {
      this.actionError = loadErrorText(e);
    }
  }

  async loadImpact(): Promise<void> {
    const seq = ++this.#impactSeq;
    this.impactError = null;
    try {
      const next = await api.get<RestartImpact>('/system/restart-impact');
      if (seq === this.#impactSeq) this.impact = next;
    } catch (e) {
      if (seq === this.#impactSeq) {
        this.impact = null;
        this.impactError = loadErrorText(e);
      }
    }
  }

  async #execRestart(expectedVersion?: string): Promise<void> {
    this.actionError = null;
    this.restarting = true;
    try {
      await call('update_restart', expectedVersion ? { expectedVersion } : undefined);
    } catch (e) {
      this.restarting = false;
      this.actionError = loadErrorText(e);
      if (!this.open) toasts.error('Couldn’t restart to update', this.actionError);
    }
  }

  /** `shown`: the dialog lists what keeps running (see `restartAsk`). */
  async restart(shown = true, expectedVersion?: string): Promise<void> {
    if (this.restarting || this.#restartPending) return;
    this.#restartPending = true;
    try {
      const staged = expectedVersion ?? this.state?.version ?? undefined;
      const ask = restartAsk(this.impact, staged, shown);
      if (ask && !(await confirmer.ask(ask.message, { title: ask.title, confirmLabel: ask.confirmLabel, danger: ask.danger }))) return;
      await this.#execRestart(staged);
    } finally {
      this.#restartPending = false;
    }
  }

  /** The footer button and Otto ▸ Restart to Update to …: count what keeps
   *  running and run a bounded check for an even newer release, let the user
   *  choose when a newer version is available, else confirm once and install. */
  async restartNow(): Promise<void> {
    // Deferrals hide reminders. Settings still lets the user restart explicitly.
    if (!isDesktopApp || this.restarting || this.checkingBeforeRestart || this.state?.phase !== 'staged'
      || this.state.channel !== 'release' || !this.state.version) return;
    this.checkingBeforeRestart = true;
    try {
      const tasks: Promise<unknown>[] = [this.loadImpact()];
      if (!this.state.newer) {
        tasks.push(
          call<UpdateState>('update_check', { quick: true })
            .then((s) => {
              if (s) this.apply(s);
            })
            .catch(() => {
              /* offline / timeout: never block installing the staged bundle */
            }),
        );
      }
      await Promise.all(tasks);
    } finally {
      this.checkingBeforeRestart = false;
    }
    const cur = this.state;
    if (!cur || cur.phase !== 'staged' || !cur.version) return;
    const staged = cur.version;
    if (cur.newer && !cur.blocked) {
      const newer = cur.newer;
      const plan = restartPlan(this.impact);
      const detail = plan.endCount
        ? `Installing ${staged} ends: ${plan.ends.join('; ')}. Everything else keeps running.`
        : this.impact === null
          ? 'Otto couldn’t count what a restart ends. Some work may stop.'
          : plan.keeps.length
            ? `${plan.keeps.join(', ')} keep running; Otto restarts and picks up where it was.`
            : `Otto ${staged} is ready to install now.`;
      const picked = await confirmer.choose(
        `Otto ${newer.version} is now available. ${detail}`,
        {
          title: `Otto ${newer.version} is available`,
          options: [
            { label: `Download ${newer.version} instead`, value: 'newer', kind: 'primary' },
            { label: `Install ${staged} now`, value: 'staged', kind: plan.endCount ? 'danger' : 'normal' },
          ],
        },
      );
      if (picked.value === 'newer') {
        await this.downloadNewer();
        return;
      }
      if (picked.value === 'staged') {
        await this.#execRestart(staged);
      }
      return;
    }
    await this.restart(false, staged);
  }

  /** "Install updates automatically": download + stage in the background. */
  async setAuto(on: boolean): Promise<void> {
    await this.#setPref('update_set_auto', on);
  }

  /** "Include release candidates": the shell then checks again. */
  async setPrereleases(on: boolean): Promise<void> {
    await this.#setPref('update_set_prereleases', on);
  }

  async #setPref(cmd: string, on: boolean): Promise<void> {
    await this.#act(() => call<UpdateState>(cmd, { on }));
    if (this.actionError) toasts.error('Couldn’t save the update setting', this.actionError);
  }

  /** Skip `version` (hidden from the sidebar), or unskip with null. */
  async skip(version: string | null): Promise<void> {
    if (version && this.state?.phase !== 'staged') this.open = false;
    await this.#act(() => call<UpdateState>('update_skip', { version }));
  }

  /** Reveal the finisher's log in Finder. */
  async showLog(): Promise<void> {
    const log = this.failed?.log;
    if (!log) return;
    try {
      await call('plugin:opener|reveal_item_in_dir', { paths: [log] });
    } catch (e) {
      toasts.error('Couldn’t show the update log', loadErrorText(e));
    }
  }

  dismissFailed(): void {
    this.failed = null;
    this.open = false;
    void call('update_result_seen').catch(() => {});
  }
}

export const updates = new UpdatesStore();
