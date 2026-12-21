// The opt-in workflow recorder (backlog X3). Nothing is observed until a
// person starts a recording and confirms the allowlist; while it records, a
// pill with Pause / Stop / Discard stays on screen on every page. It only
// LISTENS to action sources that already exist — the route (module name
// only), the build the CI console publishes for workspace tasks
// (lib/taskTargets `ci`) and Otto's action receipts (lib/receipts, typed
// targets only) — and keeps their allowlisted, sanitized form in memory.
// Stop turns it into a local draft for review; it never sends, saves a
// workflow or runs anything. A reload ends a recording (nothing in the
// background); only a stopped recording's draft is kept on this device.
import { mount, unmount, untrack } from 'svelte';
import { router } from '../../../lib/router.svelte';
import { taskTargets } from '../../../lib/taskTargets.svelte';
import { ws } from '../../../lib/stores/workspace.svelte';
import { auth } from '../../../lib/stores/auth.svelte';
import { lsGet, lsRemove, lsSet } from '../../../lib/storage';
import { confirmer } from '../../../lib/confirm.svelte';
import { toasts } from '../../../lib/toast.svelte';
import type { Workflow } from '../../../lib/api/types';
import {
  ALLOWLIST, DRAFT_VERSION, actionOf, appendAction, buildOpenOf, draftKey, navigateOf, receiptActionOf, storedOf, within,
  type RecordedAction, type StoredRecording,
} from './recordingModel';

export type RecorderState = 'idle' | 'recording' | 'paused';
/** The receipts journal's change event (lib/receipts/store `changed`). */
const RECEIPTS_CHANGED = 'otto:receipts';

export function loadDraft(user: string, workspace: string): StoredRecording | null {
  return storedOf(lsGet(draftKey(user, workspace)));
}
export function clearDraft(user: string, workspace: string): void {
  lsRemove(draftKey(user, workspace));
}

class Recorder {
  state = $state<RecorderState>('idle');
  actions = $state.raw<readonly RecordedAction[]>([]);
  /** Why a recording paused by itself (another workspace or account). */
  note = $state('');
  private workspace = '';
  private user = '';
  private windows: [number, number | null][] = [];
  private seen = new Set<string>();
  private lastBuild: string | null = null;
  private primed = false;
  private detachFn: (() => void) | null = null;
  private bar: ReturnType<typeof mount> | null = null;
  private review: ReturnType<typeof mount> | null = null;
  private busy = false;

  get active(): boolean { return this.state !== 'idle'; }
  get scope(): { user: string; workspace: string } | null {
    const user = auth.me?.id;
    const workspace = ws.currentId;
    return user && workspace ? { user, workspace } : null;
  }

  /** Ask, then start. Resolves true when recording. */
  async start(): Promise<boolean> {
    if (this.active) return true;
    if (this.busy) return false;
    const scope = this.scope;
    if (!scope) {
      toasts.error('Open a workspace first', 'A recording belongs to one workspace.');
      return false;
    }
    this.busy = true;
    try {
      if (loadDraft(scope.user, scope.workspace) && !(await confirmer.ask(
        'A recorded draft is still waiting for review. A new recording replaces it when you stop.',
        { title: 'Replace the recorded draft?', confirmLabel: 'Record anyway', danger: false },
      ))) return false;
      const ok = await confirmer.ask(
        'Otto records only these named actions in this workspace:\n' +
        ALLOWLIST.map((a) => '• ' + a.label).join('\n') +
        '\n\nNever keystrokes, typed text, secrets, request bodies, build parameters or log lines. ' +
        'Pause, Stop or Discard from the recording bar at any time; reloading the window ends it. ' +
        'Stopping makes a draft for you to review — nothing is sent, saved or run.',
        { title: 'Record a workflow?', confirmLabel: 'Start recording', danger: false },
      );
      if (!ok || this.active) return this.active;
      // The scope must not change while the person read the dialog.
      const now = this.scope;
      if (!now || now.user !== scope.user || now.workspace !== scope.workspace) return false;
      this.user = scope.user;
      this.workspace = scope.workspace;
      this.actions = [];
      this.note = '';
      this.seen.clear();
      this.windows = [[Date.now(), null]];
      this.state = 'recording';
      this.attach();
      await this.showBar();
      return true;
    } finally {
      this.busy = false;
    }
  }

  pause(note = ''): void {
    if (this.state !== 'recording') return;
    this.detach();
    const last = this.windows.at(-1);
    if (last && last[1] === null) last[1] = Date.now();
    this.note = note;
    this.state = 'paused';
  }

  resume(): void {
    if (this.state !== 'paused') return;
    const scope = this.scope;
    if (!scope || scope.user !== this.user || scope.workspace !== this.workspace) {
      this.note = 'Switch back to the workspace you started in to resume, or stop the recording.';
      return;
    }
    this.note = '';
    this.windows.push([Date.now(), null]);
    this.state = 'recording';
    this.attach();
  }

  /** Stop: the actions become a local draft and the review opens. */
  async stop(): Promise<void> {
    if (!this.active) return;
    if (this.outOfScope()) {
      this.note = 'Switch back to the original workspace to save this draft.';
      return;
    }
    this.pause();
    const actions = this.actions;
    if (!actions.length) {
      this.end();
      toasts.info('Nothing was recorded', 'No allowlisted action happened, so there is no draft.');
      return;
    }
    const stored: StoredRecording = { v: DRAFT_VERSION, recordedAt: Date.now(), actions: [...actions] };
    const key = draftKey(this.user, this.workspace);
    const value = JSON.stringify(stored);
    lsSet(key, value);
    if (lsGet(key) !== value) {
      this.note = 'Draft not saved. Keep this window open and retry Stop when storage is available.';
      return;
    }
    this.end();
    this.actions = [];
    await this.openReview();
  }

  /** Discard: forget everything recorded; nothing is kept or sent. */
  async discard(): Promise<void> {
    if (!this.active) return;
    const n = this.actions.length;
    if (n && !(await confirmer.ask(
      'Forget ' + n + (n === 1 ? ' recorded action' : ' recorded actions') + '? Nothing was sent or saved.',
      { title: 'Discard the recording?', confirmLabel: 'Discard recording', danger: true },
    ))) return;
    this.end();
    this.actions = [];
    toasts.info('Recording discarded', 'Nothing was kept.');
  }

  /** Open the review for the current scope's stored draft, if any. */
  async openReview(): Promise<boolean> {
    const scope = this.scope;
    const stored = scope ? loadDraft(scope.user, scope.workspace) : null;
    if (!scope || !stored) return false;
    if (this.review) return true;
    const { default: Review } = await import('./RecordingReview.svelte');
    if (this.review) return true;
    if (this.scope?.user !== scope.user || this.scope?.workspace !== scope.workspace) return false;
    this.review = mount(Review, {
      target: document.body,
      props: {
        stored, workspaceId: scope.workspace, userId: scope.user,
        onclose: (created: Workflow | null) => {
          const app = this.review;
          this.review = null;
          if (app) void unmount(app);
          if (created) router.go('workflows/' + created.id);
        },
      },
    });
    return true;
  }

  private end(): void {
    this.detach();
    const last = this.windows.at(-1);
    if (last && last[1] === null) last[1] = Date.now();
    this.state = 'idle';
    this.note = '';
    const bar = this.bar;
    this.bar = null;
    if (bar) void unmount(bar);
  }

  private async showBar(): Promise<void> {
    const { default: Bar } = await import('./RecordingBar.svelte');
    if (!this.active || this.bar) return;
    this.bar = mount(Bar, { target: document.body, props: { recorder: this } });
  }

  private add(action: RecordedAction | null): void {
    if (!action || this.state !== 'recording') return;
    this.actions = appendAction(this.actions, action);
  }

  /** The scope moved under the recording: stop observing at once. */
  private outOfScope(): boolean {
    const scope = this.scope;
    if (scope && scope.user === this.user && scope.workspace === this.workspace) return false;
    this.pause('Paused — you left the workspace this recording belongs to.');
    return true;
  }

  // A console can stay mounted behind Workflows. Returning to it is a
  // visit, and background changes while it is hidden are not actions.
  private visibleBuild() {
    return router.module === 'ci' ? taskTargets.ci?.(this.workspace) ?? null : null;
  }

  private sampleBuild(): void {
    if (this.state !== 'recording' || this.outOfScope()) return;
    const link = this.visibleBuild();
    const key = link ? JSON.stringify([link.controller, link.job, link.number]) : null;
    if (key === this.lastBuild) return;
    this.lastBuild = key;
    untrack(() => this.add(buildOpenOf(link, Date.now())));
  }

  private async readReceipts(): Promise<void> {
    if (this.state !== 'recording' || this.outOfScope()) return;
    try {
      const [{ receipts }, { receiptScope }] = await Promise.all([
        import('../../../lib/receipts/store'), import('../../../lib/receipts/send'),
      ]);
      const key = receiptScope();
      if (!key) return;
      const { rows } = await receipts(key);
      if (this.state !== 'recording') return;
      for (const r of [...rows].sort((a, b) => a.at - b.at)) {
        // A send still in flight is captured once Otto knows how it went.
        if (this.seen.has(r.id) || r.state === 'pending' || !within(this.windows, r.at)) continue;
        this.seen.add(r.id);
        this.add(receiptActionOf(r));
      }
    } catch {
      // Receipts unavailable: the recording simply holds no outward actions.
    }
  }

  private attach(): void {
    this.detach();
    // The state on screen when recording (re)starts is not an action.
    this.primed = false;
    const link = this.visibleBuild();
    this.lastBuild = link ? JSON.stringify([link.controller, link.job, link.number]) : null;
    const stopEffects = $effect.root(() => {
      $effect(() => {
        const parts = router.parts;
        untrack(() => {
          if (!this.primed) { this.primed = true; return; }
          if (!this.outOfScope()) this.add(navigateOf(parts, Date.now()));
        });
      });
      // Read the registered console's reactive selection directly. A timer
      // can miss a brief visit or a selection immediately followed by Stop.
      $effect(() => this.sampleBuild());
    });
    const onApiRead = (e: Event) => {
      const data = (e as CustomEvent).detail;
      if (this.outOfScope() || data?.workspace !== this.workspace) return;
      const action = actionOf({ kind: 'api.read', request: data.request, at: data.at });
      // Ignore sends started before this recording or across a pause.
      if (action && action.at >= (this.windows.at(-1)?.[0] ?? Infinity)) this.add(action);
    };
    window.addEventListener('otto:saved-api-read', onApiRead);
    const onReceipts = () => void this.readReceipts();
    window.addEventListener(RECEIPTS_CHANGED, onReceipts);
    this.detachFn = () => {
      stopEffects();
      window.removeEventListener('otto:saved-api-read', onApiRead);
      window.removeEventListener(RECEIPTS_CHANGED, onReceipts);
    };
  }

  private detach(): void {
    this.detachFn?.();
    this.detachFn = null;
  }
}

export const recorder = new Recorder();
