// Large-note reading view off the main thread (F10): the worker client.
// Notes over OFF_THREAD_MIN_BYTES (noteRenderPlan.ts) paint `plainPreview` at
// once and swap in this module's html when it lands; one lazily-created
// module worker serves every note.

import type { VaultOutgoingLink } from '../../lib/api/types';
import { sanitizeHtml } from '../../lib/sanitize';
import { postProcessVaultHtml, renderNote, resolverFrom, stripFrontmatter } from '../../lib/render/markdown';
import { plainPreview, renderFailurePlan, type RenderFailure } from './noteRenderPlan';
import type { NoteRenderIn, NoteRenderOut } from './noteRender.worker';

interface PendingRender {
  resolve: (res: NoteRenderResult) => void;
  reject: (e: Error) => void;
  lane?: string;
  isStale?: () => boolean;
}
interface QueuedLaneJob {
  raw: string;
  outgoing: VaultOutgoingLink[];
  retried: boolean;
  lane: string;
  isStale?: () => boolean;
  resolve: (res: NoteRenderResult) => void;
  reject: (e: Error) => void;
}
let worker: Worker | null = null;
let seq = 0;
const pending = new Map<number, PendingRender>();
const activeByLane = new Map<string, number>();
const latestSeqByLane = new Map<string, number>();
const queuedByLane = new Map<string, QueuedLaneJob>();
const WORKER_IDLE_MS = 60_000;
let idleTimer: ReturnType<typeof setTimeout> | null = null;

function clearIdleTimer(): void {
  if (idleTimer !== null) {
    clearTimeout(idleTimer);
    idleTimer = null;
  }
}

function scheduleIdleTerminate(): void {
  clearIdleTimer();
  if (pending.size > 0 || !worker) return;
  idleTimer = setTimeout(() => {
    idleTimer = null;
    if (pending.size === 0 && worker) {
      worker.terminate();
      worker = null;
    }
  }, WORKER_IDLE_MS);
}

/** A render that hasn't answered by then is treated as a hung worker: base
 *  budget plus 2 s per MB of note (S18-26). */
export function renderTimeoutMs(bytes: number): number {
  return 10_000 + Math.ceil(bytes / 1_048_576) * 2_000;
}

class NoteRenderError extends Error {
  readonly kind: RenderFailure;
  constructor(kind: RenderFailure) {
    super(`note render worker: ${kind}`);
    this.kind = kind;
  }
}

/** Kill the worker and fail every in-flight waiter; the waiter whose budget
 *  ran out gets `timeout`, the others `recycled`, a worker that failed to
 *  load fails everyone with `load`. Lane jobs still queued never reached the
 *  worker: they start on a fresh one (with the usual retry/fallback) instead
 *  of being rejected with nothing to catch them. */
function resetWorker(kind: 'load' | 'timeout', hungId?: number): void {
  clearIdleTimer();
  for (const [id, p] of pending) p.reject(new NoteRenderError(kind === 'load' ? 'load' : id === hungId ? 'timeout' : 'recycled'));
  pending.clear();
  activeByLane.clear();
  worker?.terminate();
  worker = null;
  for (const lane of [...queuedByLane.keys()]) flushLaneQueue(lane);
}

function flushLaneQueue(lane: string | undefined): void {
  if (!lane || activeByLane.has(lane)) return;
  const next = queuedByLane.get(lane);
  if (!next) return;
  queuedByLane.delete(lane);
  if (next.isStale?.()) {
    next.resolve({ html: '', timedOut: false, stale: true });
    return;
  }
  void renderNoteOffThread(next.raw, next.outgoing, { lane: next.lane, isStale: next.isStale, retried: next.retried })
    .then(next.resolve, next.reject);
}

function getWorker(): Worker | null {
  clearIdleTimer();
  if (worker) return worker;
  if (typeof Worker === 'undefined') return null;
  try {
    worker = new Worker(new URL('./noteRender.worker.ts', import.meta.url), { type: 'module' });
  } catch {
    return null;
  }
  worker.onmessage = (e: MessageEvent<NoteRenderOut>) => {
    const p = pending.get(e.data.id);
    if (!p) return;
    pending.delete(e.data.id);
    if (p.lane && activeByLane.get(p.lane) === e.data.id) activeByLane.delete(p.lane);
    if (pending.size === 0 && queuedByLane.size === 0) scheduleIdleTerminate();
    // Superseded only by a newer job STARTED on the lane; a queued job is a
    // separate request (judged by its own isStale on flush), and treating it as
    // superseding left a still-current note on its plain preview forever.
    const superseded = p.lane ? latestSeqByLane.get(p.lane) !== e.data.id : false;
    if ('html' in e.data) {
      if (superseded || p.isStale?.()) {
        p.resolve({ html: '', timedOut: false, stale: true });
      } else {
        p.resolve({ html: sanitizeHtml(e.data.html, postProcessVaultHtml), timedOut: false });
      }
    } else {
      p.reject(new Error(e.data.error));
    }
    flushLaneQueue(p.lane);
  };
  // A worker that failed to load: fail every waiter (callers fall back to
  // the main-thread render) and let the next call try a fresh one.
  worker.onerror = () => resetWorker('load');
  return worker;
}

/** The result of an off-thread render: SANITIZED html, or — when the note
 *  hung the worker — the escaped plain preview plus `timedOut` so the view
 *  can offer Retry (and must not cache it). */
export interface NoteRenderResult {
  html: string;
  timedOut: boolean;
  stale?: boolean;
}

export interface RenderOffThreadOptions {
  lane?: string;
  isStale?: () => boolean;
  retried?: boolean;
}

/** Render a large note off the main thread. Falls back to the synchronous
 *  renderer only when workers are unavailable or fail to LOAD; a render that
 *  times out resolves with the plain preview (`timedOut: true`) instead of
 *  re-running the hanging parse on the main thread. */
export function renderNoteOffThread(
  raw: string,
  outgoing: VaultOutgoingLink[],
  optsOrRetried: boolean | RenderOffThreadOptions = false,
): Promise<NoteRenderResult> {
  const opts: RenderOffThreadOptions = typeof optsOrRetried === 'boolean' ? { retried: optsOrRetried } : optsOrRetried;
  const retried = Boolean(opts.retried);
  const lane = opts.lane;
  const isStale = opts.isStale;
  if (isStale?.()) return Promise.resolve({ html: '', timedOut: false, stale: true });
  const fallback = (): string =>
    renderNote(stripFrontmatter(raw), { resolve: resolverFrom(outgoing), assetUrl: () => null, lazyAssets: true });
  const w = getWorker();
  if (!w) return Promise.resolve({ html: fallback(), timedOut: false });

  // Coalesce rapid updates per lane so obsolete drafts never queue in the worker
  // and never reach DOMPurify on completion.
  if (lane && activeByLane.has(lane)) {
    const prevQueued = queuedByLane.get(lane);
    if (prevQueued) {
      queuedByLane.delete(lane);
      prevQueued.resolve({ html: '', timedOut: false, stale: true });
    }
    return new Promise<NoteRenderResult>((resolve, reject) => {
      queuedByLane.set(lane, { raw, outgoing: plainLinks(outgoing), retried, lane, isStale, resolve, reject });
    });
  }

  const id = ++seq;
  if (lane) {
    activeByLane.set(lane, id);
    latestSeqByLane.set(lane, id);
  }
  return new Promise<NoteRenderResult>((resolve, reject) => {
    // A hung worker used to leave the note on its plain preview forever (and
    // the caller's in-flight key pinned): time out and recycle the worker.
    const timer = setTimeout(() => {
      if (pending.has(id)) resetWorker('timeout', id);
    }, renderTimeoutMs(raw.length));
    pending.set(id, {
      lane,
      isStale,
      resolve: (res) => { clearTimeout(timer); resolve(res); },
      reject: (e) => { clearTimeout(timer); reject(e); },
    });
    w.postMessage({ id, raw, outgoing: plainLinks(outgoing) } satisfies NoteRenderIn);
  }).then(
    (res) => res,
    (e: unknown) => {
      if (isStale?.() || (lane && latestSeqByLane.get(lane) !== id)) {
        return { html: '', timedOut: false, stale: true };
      }
      // A worker-side parse error (`{error}` reply) is not a hang: render here.
      const kind: RenderFailure = e instanceof NoteRenderError ? e.kind : 'load';
      switch (renderFailurePlan(kind, retried)) {
        case 'main-thread':
          return { html: fallback(), timedOut: false };
        case 'retry':
          return renderNoteOffThread(raw, outgoing, { lane, isStale, retried: true });
        default:
          return { html: plainPreview(stripFrontmatter(raw)), timedOut: true };
      }
    },
  );
}

/** Svelte state proxies can't be structured-cloned; copy the fields we use. */
function plainLinks(outgoing: VaultOutgoingLink[]): VaultOutgoingLink[] {
  return outgoing.map((o) => ({ ...o }));
}
