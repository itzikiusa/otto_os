// Memory retained by an open runtime view or a parked projection.
import type { RuntimeEvent, TurnItem } from '../../../lib/api/types';
import type { Measurement } from '../../../lib/telemetry';
import {
  appendBoundedOutput,
  applyEvents,
  isCommandOutputOverlay,
  isStreamingMessageOverlay,
  type RuntimeProjection,
} from './projection';

export interface View {
  refs: number;
  /** Live events held while a replay is in flight; null when none is. */
  held: ReplayBuffer | null;
  older?: AbortController;
  /** Set when another replay was requested while `held !== null`. */
  dirty: boolean;
  /** Highest sequence reported on the session row (`session.last_sequence`). */
  knownSequence: number;
  /** Epoch ms of the latest live WS event or idle liveness check. */
  lastLiveAt: number;
  /** Epoch ms of the latest actual WS `agent_runtime_event` (`0` before first). */
  lastWsEventAt: number;
  /** Epoch ms when live WS events were last folded into `projections[id]`. */
  lastLiveFlushAt: number;
  /** Queued streaming deltas coalesced into one ~32ms frame fold. */
  pendingLive: RuntimeEvent[];
  liveFlushTimer: ReturnType<typeof setTimeout> | null;
  /** Consecutive failed replay count for bounded backoff. */
  failures: number;
  retryTimer: ReturnType<typeof setTimeout> | null;
  /** Catch-up fetches in a row that applied nothing new. */
  chase: number;
  chaseTimer: ReturnType<typeof setTimeout> | null;
  /** The next replay asks for a snapshot (`after_sequence=0`). */
  forceSnapshot: boolean;
  openSpan: Measurement | null;
  /** Per-view cancellation scope: aborted when the last consumer releases. */
  abortCtrl: AbortController;
  /** Latest buffered in-place streaming overlay event per item id (older full-text
   *  revisions of the same item are superseded), not yet folded into `p.items`. */
  overlayEvents: Map<string, RuntimeEvent>;
  /** Buffered streaming `command_output.delta` text per item id, not yet folded into `p.output`. */
  overlayOutput: Map<string, string>;
  overlaySeq: number;
}

/** Route a contiguous batch of streaming message/reasoning/stdout deltas into
 *  the per-thread live overlays without cloning `RuntimeProjection`. */
export function applyOverlayBatch(
  prev: RuntimeProjection | undefined,
  view: View,
  batch: readonly RuntimeEvent[],
  curItems: Record<string, TurnItem> | undefined,
  curOutput: Record<string, string> | undefined,
): { matched: boolean; nextItems?: Record<string, TurnItem>; nextOutput?: Record<string, string> } {
  if (!prev) return { matched: false };
  let seqFloor = Math.max(prev.lastSequence, view.overlaySeq);
  for (let i = 0; i < batch.length; i++) {
    const ev = batch[i];
    if (isStreamingMessageOverlay(prev, ev, seqFloor) || isCommandOutputOverlay(prev, ev, seqFloor)) {
      seqFloor = ev.sequence;
      continue;
    }
    return { matched: false };
  }
  let nextItems: Record<string, TurnItem> | undefined;
  let nextOutput: Record<string, string> | undefined;
  for (let i = 0; i < batch.length; i++) {
    const ev = batch[i];
    if (ev.type === 'turn_item.updated') {
      nextItems ??= { ...curItems };
      nextItems[ev.turn_item.id] = ev.turn_item;
      view.overlayEvents.set(ev.turn_item.id, ev);
      view.overlaySeq = ev.sequence;
    } else if (ev.type === 'command_output.delta') {
      nextOutput ??= { ...curOutput };
      const base = nextOutput[ev.item_id] ?? prev.output[ev.item_id];
      const appended = appendBoundedOutput(base, ev.chunk);
      nextOutput[ev.item_id] = appended;
      view.overlayOutput.set(ev.item_id, appended);
      view.overlaySeq = ev.sequence;
    }
  }
  return { matched: true, nextItems, nextOutput };
}

export const isAbortError = (e: unknown): boolean =>
  Boolean(e && typeof e === 'object' && (e as { name?: unknown }).name === 'AbortError');

export function createProjectionProxy<B extends { v: RuntimeProjection | undefined }>(
  makeBox: () => B,
  onMissingRead: () => void,
): Record<string, RuntimeProjection> {
  const boxes = new Map<string, B>();
  const added = makeBox();
  let n = 0;
  const box = (id: string): B => {
    let b = boxes.get(id);
    if (!b) {
      boxes.set(id, (b = makeBox()));
      added.v = { n: ++n } as unknown as RuntimeProjection;
    }
    return b;
  };
  const live = (k: string | symbol): k is string => typeof k === 'string' && boxes.get(k)?.v !== undefined;
  return new Proxy({} as Record<string, RuntimeProjection>, {
    get: (_t, k) => {
      if (typeof k !== 'string') return undefined;
      const b = boxes.get(k);
      if (!b) {
        onMissingRead();
        void added.v;
        return undefined;
      }
      return b.v;
    },
    set: (_t, k, v: RuntimeProjection | undefined) => {
      if (typeof k === 'string') box(k).v = v;
      return true;
    },
    deleteProperty: (_t, k) => {
      if (typeof k === 'string') {
        const b = boxes.get(k);
        if (b) {
          b.v = undefined;
          boxes.delete(k);
        }
      }
      return true;
    },
    has: (_t, k) => live(k),
    ownKeys: () => [...boxes.keys()].filter(live),
    getOwnPropertyDescriptor: (_t, k) => (live(k) ? { enumerable: true, configurable: true, writable: true, value: boxes.get(k)!.v } : undefined),
  });
}

// Count retained JSON values without stringifying large inline images, tool
// inputs or before/after file contents. Unusually deep data is never parked.
function payloadBytes(value: unknown, depth = 0): number {
  if (typeof value === 'string') return 16 + value.length * 2;
  if (value === null || typeof value !== 'object') return 8;
  if (depth >= 64) return Infinity;
  let bytes = 32;
  for (const field in value) {
    bytes += 16 + field.length * 2 + payloadBytes((value as Record<string, unknown>)[field], depth + 1);
  }
  return bytes;
}

// Turn items are immutable replacements, shared across projections.
const itemSizes = new WeakMap<TurnItem, number>();
export function estimateProjectionBytes(p: RuntimeProjection): number {
  const { items, ...rest } = p;
  let bytes = payloadBytes(rest);
  for (const item of items) {
    let size = itemSizes.get(item);
    if (size === undefined) {
      size = payloadBytes(item);
      itemSizes.set(item, size);
    }
    bytes += 8 + size;
  }
  return bytes;
}

const REPLAY_BUFFER_BYTES = 4 * 1024 * 1024;

/** During a slow replay keep a contiguous prefix. A full revision of the
 * same streaming message supersedes its predecessor, but commands, approvals
 * and gaps always break that run. On overflow knownSequence will drive the
 * existing replay loop from the last sequence we actually applied. */
export class ReplayBuffer {
  private readonly events: RuntimeEvent[] = [];
  private readonly starts = new Map<RuntimeEvent, number>();
  private lastSize = 0;
  private full = false;
  latest = 0;
  bytes = 0;
  get length(): number { return this.events.length; }

  push(ev: RuntimeEvent): void {
    this.latest = Math.max(this.latest, ev.sequence);
    if (this.full) return;
    const prev = this.events.at(-1);
    const replace = prev?.type === 'turn_item.updated' && ev.type === 'turn_item.updated' &&
      prev.sequence + 1 === ev.sequence &&
      prev.turn_item.type === 'assistant_message' && prev.turn_item.streaming &&
      ev.turn_item.type === 'assistant_message' && ev.turn_item.streaming &&
      prev.turn_item.status === ev.turn_item.status && prev.turn_item.ordinal === ev.turn_item.ordinal &&
      prev.turn_item.started_at === ev.turn_item.started_at && prev.turn_item.message_id === ev.turn_item.message_id &&
      prev.turn_item.id === ev.turn_item.id && prev.turn_item.turn_id === ev.turn_item.turn_id;
    const size = payloadBytes(ev);
    const next = this.bytes + size - (replace ? this.lastSize : 0);
    if (next > REPLAY_BUFFER_BYTES) {
      this.full = true;
      return;
    }
    if (replace && prev) {
      this.starts.set(ev, this.starts.get(prev) ?? prev.sequence);
      this.starts.delete(prev);
      this.events.pop();
    }
    this.events.push(ev);
    this.lastSize = size;
    this.bytes = next;
  }

  fold(base: RuntimeProjection): { projection: RuntimeProjection; gap: boolean } {
    return applyEvents(base, this.events, this.starts);
  }
}
