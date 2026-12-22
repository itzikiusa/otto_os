// Keep a list honest across clients (ws.md § `resource_changed`). The daemon
// sends one id-only `resource_changed` cue after every successful write to a
// listed resource — from this window, another window, a phone or a second
// computer. `syncResource` is the one way a store or page follows it:
//
//  - a matching cue (its kind, its workspace or a workspace-less one) refetches
//    the list once, trailing-debounced, so a burst costs one read;
//  - a reconnect / lag resync / long-hidden window (`appLive.onResync`, fed
//    by lib/events.svelte.ts) refetches too: cues sent while the socket was
//    down are gone for good. Every list hears it at the same instant, so each
//    waits a random share of `resyncSpreadMs` first, as `liveQuery` does;
//  - while the document (or its kept-alive page) is hidden nothing is
//    fetched: the list is marked stale and read once when shown again, as it
//    is after the window was hidden for `LONG_HIDDEN_MS`;
//  - every read goes in the background lane, behind what the person clicks;
//  - `ignoreOwn` skips the echo of this window's own write (`origin`), for a
//    store that applies its own results;
//  - a deleted open object calls `onOpenDeleted` (from the cue's id, or —
//    for an id-less cue — when the refetched list no longer `has` it), so the
//    view returns to its list with a calm inline notice instead of a 404.
//
// `unit/resourceSync.test.ts` fails on a kind in `LIVE_RESOURCE_KINDS` that no
// source file passes to `syncResource` (or to `cueMatches`, in a `liveQuery`).

import { appLive, type LiveEvent, type LiveSource } from './live';
import { inLane } from './api/lane';
import { CLIENT_ORIGIN } from './api/origin';
import type { LiveResourceKind } from './api/types';

export interface ResourceSyncOptions {
  /** The kinds this list shows. */
  kinds: readonly LiveResourceKind[];
  /** Re-read the list (errors are the caller's to show). */
  refetch: () => unknown;
  /** A cue the next refetch is for, as it arrives (also while hidden); null:
   *  some may have been missed. For a list that re-reads only what changed. */
  onCue?: (cue: ResourceChangedCue | null) => void;
  /** The workspace the list belongs to; cues for another workspace are
   *  skipped. Omit for a global list. */
  workspaceId?: () => string | null | undefined;
  /** The object open in a detail view, if any. */
  openId?: () => string | null | undefined;
  /** After a refetch: is the open object still in the list? Lets an id-less
   *  (workspace-less) delete close the open view too. */
  has?: (id: string) => boolean;
  /** The open object was deleted elsewhere. */
  onOpenDeleted?: (id: string) => void;
  /** Skip cues caused by this window's own writes (the store applied them). */
  ignoreOwn?: boolean;
  /** Trailing debounce (default 250 ms), capped at `maxWaitMs` (2 s). */
  debounceMs?: number;
  maxWaitMs?: number;
  /** Random spread of the read after a reconnect or a long hide (default 1.5 s). */
  resyncSpreadMs?: number;
  /** Is the page showing? A kept-alive page that is not marks the list
   *  stale instead of fetching; call `resume()` when it shows again
   *  (`useResourceSync` in resourceSync.svelte.ts does both). */
  active?: () => boolean;
  /** Event source (default: this document's `appLive`). */
  source?: LiveSource;
}

export interface ResourceSync {
  stop(): void;
  /** Refetch now if a cue arrived while hidden (a kept-alive page shown). */
  resume(): void;
}

export interface ResourceChangedCue {
  type: 'resource_changed';
  kind: string;
  op: 'created' | 'updated' | 'deleted';
  workspace_id?: string;
  id?: string;
  origin?: string;
}

function isCue(ev: LiveEvent): ev is LiveEvent & ResourceChangedCue {
  return ev.type === 'resource_changed' && typeof ev.kind === 'string';
}

/** Does `ev` concern a list of `kinds` in workspace `workspaceId`? */
export function cueMatches(ev: LiveEvent, kinds: readonly string[], workspaceId?: string | null): boolean {
  if (!isCue(ev) || !kinds.includes(ev.kind)) return false;
  return !ev.workspace_id || !workspaceId || ev.workspace_id === workspaceId;
}

/** A window hidden at least this long re-reads its lists when shown. */
export const LONG_HIDDEN_MS = 5 * 60_000;

const docHidden = (): boolean => typeof document !== 'undefined' && document.visibilityState === 'hidden';

export function syncResource(opts: ResourceSyncOptions): ResourceSync {
  const source = opts.source ?? appLive;
  const debounceMs = opts.debounceMs ?? 250;
  const maxWaitMs = opts.maxWaitMs ?? 2_000;
  let timer: ReturnType<typeof setTimeout> | undefined;
  let missedTimer: ReturnType<typeof setTimeout> | undefined;
  let firstAt = 0;
  let stale = false;
  let stopped = false;
  const hidden = (): boolean => docHidden() || (opts.active ? !opts.active() : false);

  const checkOpen = (): void => {
    const open = opts.openId?.();
    if (open && opts.has && opts.onOpenDeleted && !opts.has(open)) opts.onOpenDeleted(open);
  };
  const fire = (): void => {
    timer = undefined;
    // This read covers a gap whose turn has not come yet.
    if (missedTimer !== undefined) clearTimeout(missedTimer);
    missedTimer = undefined;
    if (stopped) return;
    if (hidden()) {
      stale = true;
      return;
    }
    stale = false;
    let out: unknown;
    try {
      out = inLane('bg', opts.refetch);
    } catch {
      return;
    }
    if (out && typeof (out as Promise<unknown>).then === 'function') {
      (out as Promise<unknown>).then(() => { if (!stopped) checkOpen(); }, () => {});
    } else checkOpen();
  };
  const schedule = (): void => {
    if (stopped) return;
    if (hidden()) {
      stale = true;
      return;
    }
    const now = Date.now();
    if (timer === undefined) firstAt = now;
    else if (now - firstAt >= maxWaitMs) return; // a continuous stream: let it fire
    else clearTimeout(timer);
    timer = setTimeout(fire, debounceMs);
  };

  const offs: (() => void)[] = [];
  offs.push(
    source.on(['resource_changed'], (ev) => {
      if (!cueMatches(ev, opts.kinds, opts.workspaceId?.())) return;
      const cue = ev as LiveEvent & ResourceChangedCue;
      const own = cue.origin !== undefined && cue.origin === CLIENT_ORIGIN;
      // The open object is gone (the writer's own window already moved on).
      if (!own && cue.op === 'deleted' && cue.id && cue.id === opts.openId?.()) opts.onOpenDeleted?.(cue.id);
      if (own && opts.ignoreOwn) return;
      opts.onCue?.(cue);
      schedule();
    }),
  );
  const missed = (): void => {
    opts.onCue?.(null);
    if (stopped || missedTimer !== undefined) return;
    missedTimer = setTimeout(() => {
      missedTimer = undefined;
      schedule();
    }, Math.round(Math.random() * Math.max(0, opts.resyncSpreadMs ?? 1_500)));
  };
  offs.push(source.onResync(missed));
  if (typeof document !== 'undefined' && typeof document.addEventListener === 'function') {
    // Hidden a long while (sleep, a backgrounded webview the OS throttled):
    // cues may have been missed even with the socket up, so re-read once.
    let hiddenAt = docHidden() ? Date.now() : 0;
    const onShow = (): void => {
      if (docHidden()) {
        if (!hiddenAt) hiddenAt = Date.now();
        return;
      }
      const long = hiddenAt > 0 && Date.now() - hiddenAt >= LONG_HIDDEN_MS;
      hiddenAt = 0;
      if (long) missed();
      else if (stale) schedule();
    };
    document.addEventListener('visibilitychange', onShow);
    offs.push(() => document.removeEventListener('visibilitychange', onShow));
  }

  return {
    stop() {
      if (stopped) return;
      stopped = true;
      if (timer !== undefined) clearTimeout(timer);
      if (missedTimer !== undefined) clearTimeout(missedTimer);
      for (const off of offs) off();
    },
    resume() {
      if (stale) schedule();
    },
  };
}
