// Toast store — bottom-right notifications, auto-dismiss.
//
// • A repeat of a toast that is still on screen (same level, title and body)
//   doesn't stack a copy: it bumps a ×N count and restarts the timer.
// • The timer pauses while the pointer or keyboard focus is on the toast
//   (pause/resume from Toasts.svelte), so a long git message can be read.
// • An optional `action` adds one button ("Undo", "Open"): running it
//   dismisses the toast. patterns.md §7 prefers an undo over a confirm for
//   reversible actions.
// • An optional `onClose(reason)` learns how the toast went away — its timer
//   ran out (honouring the hover/focus pause), the user dismissed it, its
//   action ran, or a burst pushed it out. A deferred commit ("Always delete")
//   hangs off it, so a paused toast pauses the commit too (S13-301).
// • At most MAX_VISIBLE stay up; a burst drops the oldest plain toast first,
//   then a plain error, and only then one whose close commits something (an
//   Undo that ends early commits it).

export interface ToastAction {
  label: string;
  run: () => void | Promise<void>;
}

/** Why a toast left the stack. */
export type ToastCloseReason = 'expired' | 'dismissed' | 'action' | 'dropped';

export interface Toast {
  id: number;
  level: 'info' | 'warn' | 'error' | 'success';
  title: string;
  body?: string;
  /** How many times this exact toast fired while it was up (≥ 1). */
  count: number;
  action?: ToastAction;
}

const MAX_VISIBLE = 5;

let nextId = 1;

interface Timer {
  handle: ReturnType<typeof setTimeout> | null;
  /** Time left when paused (ms). */
  left: number;
  startedAt: number;
}

class ToastStore {
  /** The way out of an error by its words ("Signed out of “X”" → Sign in), and
   *  those words as a person reads them. The shell sets it (TaskDialogs): only a
   *  window that can show the way has it. */
  recovery: ((body: string) => { action: ToastAction; body: string } | undefined) | null = null;
  toasts: Toast[] = $state.raw([]);
  /** px the toast stack rises to clear the in-app floating command bar. */
  lift = $state(0);
  /** px the toast stack rises on desktop/tablet to clear a bottom composer (e.g. Threads). */
  pageLift = $state(0);
  /** px the toast stack rises on phones to clear a bottom composer (e.g. Personal Agents chat). */
  phoneLift = $state(0);
  private pageLifts = new Map<symbol, number>();
  private phoneLifts = new Map<symbol, number>();
  private timers = new Map<number, Timer>();
  // A retry can resolve one operation without clearing another error with
  // identical text. Keep operation identities outside the displayed toast.
  private errorScopes = new Map<number, string>();
  private pauseReasons = new Map<number, Set<string>>();

  /** Raise the desktop/tablet toast stack while a page with a bottom composer is mounted. */
  setPageLift(px: number): () => void {
    const key = Symbol();
    this.pageLifts.set(key, px);
    this.syncPageLift();
    return () => {
      this.pageLifts.delete(key);
      this.syncPageLift();
    };
  }

  /** Raise the phone toast stack while a page with a bottom composer is mounted. */
  setPhoneLift(px: number): () => void {
    const key = Symbol();
    this.phoneLifts.set(key, px);
    this.syncPhoneLift();
    return () => {
      this.phoneLifts.delete(key);
      this.syncPhoneLift();
    };
  }

  private syncPageLift(): void {
    let max = 0;
    for (const v of this.pageLifts.values()) if (v > max) max = v;
    this.pageLift = max;
  }

  private syncPhoneLift(): void {
    let max = 0;
    for (const v of this.phoneLifts.values()) if (v > max) max = v;
    this.phoneLift = max;
  }

  push(
    level: Toast['level'],
    title: string,
    body?: string,
    ttlMs = 4500,
    opts: { action?: ToastAction; onClose?: (reason: ToastCloseReason) => void; errorScope?: string } = {},
  ): number {
    const dup = this.toasts.find(
      (t) =>
        t.level === level && t.title === title && (t.body ?? '') === (body ?? '') &&
        this.errorScopes.get(t.id) === opts.errorScope && !t.action && !opts.action && !opts.onClose && !this.onClose.has(t.id),
    );
    if (dup) {
      this.toasts = this.toasts.map((t) => (t.id === dup.id ? { ...t, count: t.count + 1 } : t));
      const reasons = this.pauseReasons.get(dup.id);
      if (reasons && reasons.size > 0) {
        // Preserve paused state when a duplicate refreshes while hovered/focused.
        const tm = this.timers.get(dup.id);
        if (tm) tm.left = ttlMs;
      } else {
        this.arm(dup.id, ttlMs);
      }
      return dup.id;
    }
    const id = nextId++;
    if (level === 'error' && opts.errorScope !== undefined) this.errorScopes.set(id, opts.errorScope);
    if (opts.onClose) this.onClose.set(id, opts.onClose);
    let next = [...this.toasts, { id, level, title, body, count: 1, action: opts.action }];
    while (next.length > MAX_VISIBLE) {
      const drop = next.find((t) => t.level !== 'error' && !this.onClose.has(t.id)) ?? next.find((t) => !this.onClose.has(t.id)) ?? next[0];
      this.clearTimer(drop.id);
      next = next.filter((t) => t.id !== drop.id);
      this.notifyClose(drop.id, 'dropped');
    }
    this.toasts = next;
    this.arm(id, ttlMs);
    return id;
  }

  info(title: string, body?: string): number {
    return this.push('info', title, body);
  }
  success(title: string, body?: string): number {
    return this.push('success', title, body);
  }
  warn(title: string, body?: string): number {
    return this.push('warn', title, body);
  }
  error(title: string, body?: string, errorScope?: string): number {
    // Errors linger longer than the 4.5s default: git failures are often
    // multi-line instructions ("your changes remain stashed — …") that 7s
    // wasn't enough to actually read.
    const way = body ? this.recovery?.(body) : undefined;
    const action = way?.action;
    // An action keeps a toast out of the ×N folding in `push`: a poll that
    // finds the same session gone must not stack one "Sign in" per read.
    const text = way?.body ?? body;
    const up = action && this.toasts.find((t) => t.level === 'error' && t.title === title && t.body === text && t.action);
    if (up) return up.id;
    return this.push('error', title, text, 12000, { errorScope, action });
  }

  resolveErrors(scope: string): void {
    for (const [id, key] of this.errorScopes) {
      if (scope === key) this.dismiss(id);
    }
  }

  /** Run a toast's action, then dismiss it. */
  async runAction(id: number): Promise<void> {
    const t = this.toasts.find((x) => x.id === id);
    if (!t?.action) return;
    this.dismiss(id, 'action');
    try {
      await t.action.run();
    } catch (e) {
      this.error(`“${t.action.label}” failed`, e instanceof Error ? e.message : String(e));
    }
  }

  /** Hold the timer (independent hover/focus reasons so leaving one doesn't
   *  unpause while the other is still active). */
  pause(id: number, reason = 'default'): void {
    let reasons = this.pauseReasons.get(id);
    if (!reasons) {
      reasons = new Set();
      this.pauseReasons.set(id, reasons);
    }
    reasons.add(reason);
    const tm = this.timers.get(id);
    if (!tm || tm.handle === null) return;
    clearTimeout(tm.handle);
    tm.handle = null;
    tm.left = Math.max(0, tm.left - (Date.now() - tm.startedAt));
  }

  /** Let it run out again once all pause reasons clear, with at least a short beat. */
  resume(id: number, reason = 'default'): void {
    const reasons = this.pauseReasons.get(id);
    if (reasons) {
      reasons.delete(reason);
      if (reasons.size > 0) return;
      this.pauseReasons.delete(id);
    }
    const tm = this.timers.get(id);
    if (!tm || tm.handle !== null) return;
    this.arm(id, Math.max(tm.left, 1500));
  }

  dismiss(id: number, reason: ToastCloseReason = 'dismissed'): void {
    this.pauseReasons.delete(id);
    this.clearTimer(id);
    this.toasts = this.toasts.filter((t) => t.id !== id);
    this.notifyClose(id, reason);
  }

  dismissAll(): void {
    for (const t of [...this.toasts]) this.dismiss(t.id, 'dismissed');
  }

  private onClose = new Map<number, (reason: ToastCloseReason) => void>();

  /** Fire (once) the toast's `onClose`; a throwing callback never breaks the stack. */
  private notifyClose(id: number, reason: ToastCloseReason): void {
    this.errorScopes.delete(id);
    const cb = this.onClose.get(id);
    if (!cb) return;
    this.onClose.delete(id);
    try {
      cb(reason);
    } catch (e) {
      console.error('toast onClose failed', e);
    }
  }

  private arm(id: number, ms: number): void {
    this.clearTimer(id);
    this.timers.set(id, { handle: setTimeout(() => this.dismiss(id, 'expired'), ms), left: ms, startedAt: Date.now() });
  }

  private clearTimer(id: number): void {
    const tm = this.timers.get(id);
    if (tm?.handle) clearTimeout(tm.handle);
    this.timers.delete(id);
  }
}

export const toasts = new ToastStore();
