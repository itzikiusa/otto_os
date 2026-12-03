// The live-chat head trim of `transcript.svelte.ts` (re-exported there): a
// pure function over turns + their page bounds, so it carries no store state.
import type { Turn } from '../api/types';

/** A chat left open on a working agent keeps appending turns. Past TURN_CAP
 *  the oldest are dropped down to TURN_KEEP ("Load earlier" pages them back),
 *  so memory and per-delta work stay bounded however long the session runs. */
export const TURN_CAP = 600;
export const TURN_KEEP = 500;

/** Byte budget complements the turn count for tool-heavy conversations. */
const TURN_BYTES_CAP = 8 * 1024 * 1024;
const TURN_BYTES_KEEP = 6 * 1024 * 1024;
const turnCharges = new WeakMap<Turn, number>();

function approxValueBytes(v: unknown, depth = 0): number {
  if (v == null) return 8;
  if (typeof v === 'string') return v.length * 2 + 16;
  if (typeof v === 'number' || typeof v === 'boolean') return 16;
  if (depth >= 4) return 64;
  if (Array.isArray(v)) {
    let total = 32;
    for (let i = 0; i < v.length; i++) total += approxValueBytes(v[i], depth + 1);
    return total;
  }
  if (typeof v === 'object') {
    let total = 32;
    for (const [k, val] of Object.entries(v as Record<string, unknown>)) {
      total += k.length * 2 + approxValueBytes(val, depth + 1);
    }
    return total;
  }
  return 16;
}

/** Fast field-based byte estimator for a Turn (avoids JSON.stringify allocations on every 700ms delta). */
export function estimateTurnBytes(turn: Turn): number {
  let charge = turnCharges.get(turn);
  if (charge !== undefined) return charge;
  let bytes = 128 + (turn.id?.length ?? 0) * 2 + (turn.ts?.length ?? 0) * 2 + (turn.model?.length ?? 0) * 2;
  const blocks = turn.blocks;
  if (Array.isArray(blocks)) {
    for (let i = 0; i < blocks.length; i++) {
      const b = blocks[i];
      if (!b) continue;
      switch (b.kind) {
        case 'text':
          bytes += 64 + (b.md?.length ?? 0) * 2;
          break;
        case 'thinking':
          bytes += 48 + (b.text?.length ?? 0) * 2;
          break;
        case 'image':
          bytes += 96 + (b.id?.length ?? 0) * 2 + (b.alt?.length ?? 0) * 2;
          break;
        case 'tool_call':
          bytes += 160 + (b.name?.length ?? 0) * 2 + (b.title?.length ?? 0) * 2 + approxValueBytes(b.input);
          if (b.result) {
            bytes +=
              96 +
              (b.result.text?.length ?? 0) * 2 +
              (b.result.patch?.length ?? 0) * 2 +
              (b.result.file_path?.length ?? 0) * 2 +
              (b.result.image_ids?.length ?? 0) * 48;
          }
          break;
        case 'subagent':
          bytes += 128 + (b.description?.length ?? 0) * 2;
          break;
        case 'tasks':
          bytes += 64 + (b.tasks?.length ?? 0) * 96;
          break;
        case 'queued':
          bytes += 64 + (b.text?.length ?? 0) * 2;
          break;
        case 'artifact':
          bytes +=
            128 +
            (b.artifact?.label?.length ?? 0) * 2 +
            (b.artifact?.path?.length ?? 0) * 2 +
            (b.artifact?.url?.length ?? 0) * 2;
          break;
        case 'notice':
          bytes += 64 + (b.note?.title?.length ?? 0) * 2 + (b.note?.body?.length ?? 0) * 2;
          break;
        default:
          bytes += approxValueBytes(b);
      }
    }
  }
  const sys = turn.system;
  if (Array.isArray(sys)) {
    for (let i = 0; i < sys.length; i++) {
      const n = sys[i];
      if (n) bytes += 64 + (n.title?.length ?? 0) * 2 + (n.body?.length ?? 0) * 2;
    }
  }
  turnCharges.set(turn, bytes);
  return bytes;
}

function turnCharge(turn: Turn): number {
  return estimateTurnBytes(turn);
}

/**
 * Drop the head of a live turn list that outgrew `cap`. The server pages by
 * RECORD index (`before` = exclusive first-record index), which turns don't
 * carry, so the list may only be cut in front of a turn with a known `before`
 * bound (`bounds`: turn id → a cursor B such that every turn ahead of it
 * started before B). Over-estimated bounds are safe — "Load earlier" dedupes
 * by id. Returns null when nothing can be dropped; otherwise the kept turns
 * and the cursor to page earlier from. `bounds` loses the dropped ids.
 */
export function trimTurnHead(
  turns: Turn[],
  bounds: Map<string, string>,
  cap = TURN_CAP,
  keep = TURN_KEEP,
): { turns: Turn[]; cursor: string; dropped: number } | null {
  const bytes = turns.reduce((total, turn) => total + turnCharge(turn), 0);
  const byteOverflow = bytes > TURN_BYTES_CAP;
  if (turns.length <= cap && !byteOverflow) return null;
  let start = Math.max(1, turns.length - keep);
  if (byteOverflow) {
    let retained = bytes;
    for (let i = 0; i < turns.length - 1; i++) {
      retained -= turnCharge(turns[i]);
      if (retained <= TURN_BYTES_KEEP) { start = Math.max(start, i + 1); break; }
    }
  }
  // A byte-heavy window may need fewer turns. Always retain its newest turn.
  const end = byteOverflow ? turns.length - 1 : turns.length - Math.ceil(keep / 2);
  for (let j = start; j <= end; j++) {
    const cursor = bounds.get(turns[j].id);
    if (cursor === undefined) continue;
    for (let i = 0; i < j; i++) bounds.delete(turns[i].id);
    return { turns: turns.slice(j), cursor, dropped: j };
  }
  return null;
}
