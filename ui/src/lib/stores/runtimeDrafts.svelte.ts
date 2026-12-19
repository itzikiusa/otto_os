import type { PromptImage, RuntimeAccessMode, RuntimeComposerContext } from '../api/types';
import type { EffortLevel } from '../providerModels';

/** An attachment waiting in a runtime composer. */
export type ComposerFile = PromptImage & { name: string };

export interface RuntimeComposerDraft {
  text: string;
  /** Every turn uses Plan until the person leaves it, including after a reload. */
  plan: boolean;
  freshContext: boolean;
  /** An armed provider switch: the next message continues on this provider. */
  provider: string | null;
  /** An armed account switch: `''` = default login, non-empty = named account,
   *  `null` = unchanged (or default on a provider switch). */
  accountId: string | null;
  context: RuntimeComposerContext[];
  recovered: boolean;
  saveStatus: 'loading' | 'saving' | 'saved' | 'error';
  saveError: string | null;
  /** Why the last attachment(s) were not added (size or count), shown inline. */
  attachError: string | null;
  retrySave: () => void;
  flushSave: () => void;
  images: ComposerFile[];
  /** `undefined` = inherit `session.model`; `null` = explicit "Default model". */
  model: string | null | undefined;
  /** null inherits the thread's effort, '' explicitly clears a pin. */
  effort: EffortLevel | '' | null;
  pickedMode: RuntimeAccessMode | null;
  /** These operations can add content after the composer leaves the screen. */
  pendingAttachments?: number;
  restoringTurn?: boolean;
  sending: boolean;
  reopening: boolean;
  stopping: boolean;
  awaitSeq: number | null;
  startError: string | null;
}

export type ComposerContext = RuntimeComposerContext;

/** What the installed writer (runtimeDraftRecovery) gives back for one draft. */
export interface DraftRoot {
  /** Keep this writer alive if losing its next PUT would lose local edits. */
  canEvict?(): boolean;
  /** Stop everything. `flush`: save unsaved content first (an idle draft
   *  leaving memory); the returned promise settles when that is done. */
  dispose(flush?: boolean): void | Promise<void>;
  /** A view shows this draft: start the live sync, returning its stop. */
  activate?(): () => void;
}

/** Drafts no view shows that stay in memory, so going back is instant. The
 *  rest are saved and dropped: the daemon has every draft. */
export const IDLE_DRAFTS_KEPT = 6;

/** The live draft owns action flags; the installed daemon writer persists content only. */
export class RuntimeDrafts {
  private byId = $state<Record<string, RuntimeComposerDraft>>({});
  private initialize: ((id: string, draft: RuntimeComposerDraft, after?: Promise<void>) => DraftRoot | (() => void)) | null = null;
  private roots = new Map<string, DraftRoot>();
  /** Views holding each draft (runtimeViews.open), and their live-sync stops. */
  private holds = new Map<string, number>();
  private live = new Map<string, () => void>();
  /** Drafts no view holds, least recently released first. */
  private idle: string[] = [];
  // Sidebar indicators must not create a writer (and GET) per row. Keep
  // just a boolean for a draft whose buffer has left the idle cache.
  private evicted = $state<Record<string, true>>({});
  hasContent(id: string): boolean {
    const d = this.byId[id];
    if (d && (d.text.trim() || d.images.length || d.context.length)) return true;
    return !!this.evicted[id] && (!d || !d.recovered);
  }
  /** Evicted drafts still saving: a re-open loads after the save lands. */
  private settling = new Map<string, Promise<void>>();
  /** Threads deleted in this window (`forget`). */
  private gone = new Set<string>();
  configure(initialize: (id: string, draft: RuntimeComposerDraft, after?: Promise<void>) => DraftRoot | (() => void)): void {
    this.initialize = initialize;
  }
  private identity: string | null = null;
  /** Bumped on every identity change: an evicted draft's last save stops with it. */
  epoch = 0;

  setIdentity(identity: string): void {
    if (this.identity === identity) return;
    this.identity = identity;
    this.clear();
  }

  owns(id: string, draft: RuntimeComposerDraft): boolean {
    return this.byId[id] === draft;
  }

  /** Reading the current settings must never start a draft sync. */
  peek(id: string): Readonly<RuntimeComposerDraft> | undefined {
    return this.byId[id];
  }

  /** Whether a view shows `id` now (only those sync on focus and turn events). */
  held(id: string): boolean {
    return (this.holds.get(id) ?? 0) > 0;
  }

  clear(): void {
    this.epoch++;
    for (const stop of this.live.values()) stop();
    for (const root of this.roots.values()) void root.dispose();
    this.live.clear();
    this.roots.clear();
    this.idle = [];
    this.evicted = {};
    this.settling.clear();
    this.gone.clear();
    this.byId = {};
  }

  /** Drop `id`'s draft: its thread is being deleted. Call the returned
   *  settle with whether the delete went through: a failed one brings the
   *  draft back as it was, unsaved edits included. */
  forget(id: string): (deleted: boolean) => void {
    const epoch = this.epoch;
    this.gone.add(id);
    const hadContent = this.hasContent(id);
    delete this.evicted[id];
    this.live.get(id)?.();
    this.live.delete(id);
    const draft = this.byId[id];
    const root = this.roots.get(id);
    this.roots.delete(id);
    this.idle = this.idle.filter((x) => x !== id);
    delete this.byId[id]; // its writer saves only a draft this store owns
    return (deleted) => {
      // Another identity signed in meanwhile: this draft is not theirs.
      if (deleted || this.epoch !== epoch) return void root?.dispose();
      this.gone.delete(id);
      if (hadContent) this.evicted[id] = true;
      if (!draft) return;
      this.byId[id] = draft;
      if (root) this.roots.set(id, root);
      if (this.held(id)) this.startLive(id);
      else this.touchIdle(id);
      draft.flushSave();
    };
  }

  /** A view shows `id`'s thread: keep its draft live until the returned release. */
  hold(id: string): () => void {
    const n = (this.holds.get(id) ?? 0) + 1;
    this.holds.set(id, n);
    if (n === 1) {
      this.idle = this.idle.filter((x) => x !== id);
      this.startLive(id);
    }
    let released = false;
    return () => {
      if (released) return;
      released = true;
      const left = (this.holds.get(id) ?? 1) - 1;
      if (left > 0) {
        this.holds.set(id, left);
        return;
      }
      this.holds.delete(id);
      this.live.get(id)?.();
      this.live.delete(id);
      if (this.byId[id]) this.touchIdle(id);
    };
  }

  private startLive(id: string): void {
    const stop = this.byId[id] ? this.roots.get(id)?.activate?.() : undefined;
    if (stop) this.live.set(id, stop);
  }

  private touchIdle(id: string): void {
    this.idle = [...this.idle.filter((x) => x !== id), id];
    this.evictIdle(id);
  }

  /** A burst of switches may have left only pending writers in the cache.
   *  Check again once a write lands, after the writer has finished. */
  saved(id: string): void {
    if (this.idle.length <= IDLE_DRAFTS_KEPT || !this.idle.includes(id)) return;
    queueMicrotask(() => this.evictIdle(this.idle.at(-1) ?? ''));
  }

  /** Drop the oldest idle drafts past {@link IDLE_DRAFTS_KEPT}, saving them
   *  first. One that is mid-send or failed to save stays: its content may
   *  exist nowhere else. */
  private evictIdle(keep: string): void {
    let excess = this.idle.length - IDLE_DRAFTS_KEPT;
    for (const id of [...this.idle]) {
      if (excess <= 0) break;
      const d = this.byId[id];
      if (id === keep) continue;
      if (d && (d.pendingAttachments || d.restoringTurn || d.sending || d.reopening || d.stopping || d.saveStatus === 'error')) continue;
      if (this.roots.get(id)?.canEvict?.() === false) continue;
      excess--;
      this.idle = this.idle.filter((x) => x !== id);
      if (this.hasContent(id)) this.evicted[id] = true;
      else delete this.evicted[id];
      const done = this.roots.get(id)?.dispose(true);
      this.roots.delete(id);
      delete this.byId[id];
      if (done) {
        const settled = Promise.resolve(done).catch(() => {});
        this.settling.set(id, settled);
        void settled.then(() => {
          if (this.settling.get(id) === settled) this.settling.delete(id);
        });
      }
    }
  }

  for(id: string): RuntimeComposerDraft {
    if (this.byId[id]) return this.byId[id];
    const blank: RuntimeComposerDraft = {
      freshContext: false, provider: null, accountId: null, context: [], recovered: false, saveStatus: 'loading', saveError: null, attachError: null, retrySave: () => {}, flushSave: () => {},
      text: '', images: [], plan: false, model: undefined, effort: null, pickedMode: null,
      sending: false, reopening: false, stopping: false, awaitSeq: null, startError: null,
    };
    // A deleted thread's view, still on screen for a frame, never reads its draft back.
    if (this.gone.has(id)) return blank;
    this.byId[id] = blank;
    const root = this.initialize?.(id, this.byId[id], this.settling.get(id));
    if (root) this.roots.set(id, typeof root === 'function' ? { dispose: root } : root);
    if (this.held(id)) this.startLive(id);
    else this.touchIdle(id);
    return this.byId[id];
  }
}

export const runtimeDrafts = new RuntimeDrafts();
