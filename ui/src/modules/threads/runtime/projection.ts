// The client-side projection of one structured runtime session: folds the
// sequenced `agent_runtime_event` stream (docs/contracts/ws.md) and the
// `GET /runtime-sessions/{id}/events` replay into entity lists.
//
// Ported from T3 Code (MIT, Copyright (c) 2026 T3 Tools Inc.):
// - packages/client-runtime/src/state/orchestrationV2Projection.ts — entities
//   are upserted WHOLE by id; a streaming item is searched from the end;
// - packages/client-runtime/src/state/threads.ts (`applyEventsLocked`) — an
//   event at or below the applied sequence is skipped.
// What the view derives from it lives in timeline.ts (loaded with the view).
// Otto's sequences are contiguous within a daemon run, so a jump means a
// lost event: the caller replays from `lastSequence` (`gap`).

import type {
  McpServerStatus,
  PlanArtifact,
  ProviderCommand,
  ProviderSession,
  ProviderThread,
  ProviderTurn,
  QueuedPrompt,
  RuntimeEvent,
  RuntimeReplay,
  RuntimeRequest,
  RuntimeSnapshot,
  TurnItem,
} from '../../../lib/api/types';

export interface RuntimeProjection {
  lastSequence: number;
  session: ProviderSession | null;
  thread: ProviderThread | null;
  turns: ProviderTurn[];
  /** Ordered by `ordinal`. */
  items: TurnItem[];
  requests: RuntimeRequest[];
  plans: PlanArtifact[];
  /** Messages queued behind the running turn (`queue.updated`), oldest first. */
  queued: QueuedPrompt[];
  /** Live `command_output.delta` text per command item (never persisted). */
  output: Record<string, string>;
  /** True when the daemon holds older turns before `oldestTurnOrdinal`. */
  hasOlder: boolean;
  /** Lowest turn `ordinal` loaded into `turns` (or `null` when none). */
  oldestTurnOrdinal: number | null;
  /** Count of older turns still unloaded on the daemon. */
  olderTurns: number;
  /** The agent's own slash commands (`commands.updated`). */
  commands: ProviderCommand[];
  /** The MCP servers its agent has (`mcp_servers.updated`). */
  mcpServers: McpServerStatus[];
}

export function emptyProjection(): RuntimeProjection {
  return {
    lastSequence: 0,
    session: null,
    thread: null,
    turns: [],
    items: [],
    requests: [],
    plans: [],
    queued: [],
    output: {},
    hasOlder: false,
    oldestTurnOrdinal: null,
    olderTurns: 0,
    commands: [],
    mcpServers: [],
  };
}

function minTurnOrdinal(turns: readonly ProviderTurn[]): number | null {
  let min: number | null = null;
  for (let i = 0; i < turns.length; i++) {
    const ord = turns[i].ordinal;
    if (min === null || ord < min) min = ord;
  }
  return min;
}

export function fromSnapshot(snapshot: RuntimeSnapshot, sequence: number): RuntimeProjection {
  const turns = [...snapshot.turns].sort((a, b) => a.ordinal - b.ordinal);
  return {
    lastSequence: sequence,
    session: snapshot.provider_session,
    thread: snapshot.provider_thread,
    turns,
    items: [...snapshot.turn_items].sort((a, b) => a.ordinal - b.ordinal),
    requests: snapshot.runtime_requests,
    plans: snapshot.plans,
    queued: snapshot.queued_prompts ?? [],
    output: {},
    commands: snapshot.commands ?? [],
    mcpServers: snapshot.mcp_servers ?? [],
    hasOlder: !!snapshot.has_older,
    oldestTurnOrdinal: snapshot.oldest_turn_ordinal ?? minTurnOrdinal(turns),
    olderTurns: snapshot.older_turns ?? 0,
  };
}

function mergeById<T extends { id: string }>(older: readonly T[], newer: readonly T[]): T[] {
  if (older.length === 0) return [...newer];
  const seen = new Set(newer.map((x) => x.id));
  const prefix = older.filter((x) => !seen.has(x.id));
  return prefix.length === 0 ? [...newer] : [...prefix, ...newer];
}

function isSortedByOrdinal<T extends { ordinal: number }>(list: readonly T[]): boolean {
  for (let i = 1; i < list.length; i++) if (list[i].ordinal < list[i - 1].ordinal) return false;
  return true;
}

function mergeOrderedById<T extends { id: string; ordinal: number }>(older: readonly T[], newer: readonly T[]): T[] {
  if (older.length === 0) return [...newer];
  const seen = new Set(newer.map((x) => x.id));
  const prefix = older.filter((x) => !seen.has(x.id));
  if (prefix.length === 0) return [...newer];
  if (!isSortedByOrdinal(prefix)) prefix.sort((a, b) => a.ordinal - b.ordinal);
  if (newer.length === 0 || prefix[prefix.length - 1].ordinal <= newer[0].ordinal) {
    return [...prefix, ...newer];
  }
  return [...prefix, ...newer].sort((a, b) => a.ordinal - b.ordinal);
}

/** Prepend an older history page (`GET …/events?before_turn_ordinal=…`) onto
 *  the live projection without losing newer turns/items or mutating `lastSequence`. */
export function mergeHistoryPage(p: RuntimeProjection, page: RuntimeSnapshot): RuntimeProjection {
  const turns = mergeOrderedById(page.turns, p.turns);
  const items = mergeOrderedById(page.turn_items, p.items);
  const requests = mergeById(page.runtime_requests, p.requests);
  const plans = mergeById(page.plans, p.plans);
  return {
    ...p,
    turns,
    items,
    requests,
    plans,
    hasOlder: !!page.has_older,
    oldestTurnOrdinal: page.oldest_turn_ordinal ?? minTurnOrdinal(turns),
    olderTurns: page.older_turns ?? 0,
  };
}

/** Trim older history turns from a live projection when returning to the live tail
 *  or exceeding the active-view byte ceiling, preserving `hasOlder` and cursor. */
export function trimProjectionToTail(
  p: RuntimeProjection, keepTurns: number, selectedItemId?: string, readingIds?: ReadonlySet<string>,
): RuntimeProjection {
  if (p.turns.length <= keepTurns) return p;
  let dropCount = p.turns.length - keepTurns;
  // One projection is shared by layouts and split panes. Keep the contiguous
  // suffix back to the oldest saved line, plus one turn for vertical context.
  // The parked byte ceiling still applies when the last reader leaves.
  if (readingIds?.size) {
    const turns = new Set(p.items.filter(i => readingIds.has(i.id)).map(i => i.turn_id));
    const first = p.turns.findIndex(t => turns.has(t.id));
    if (first >= 0) dropCount = Math.min(dropCount, Math.max(0, first - 1));
    if (!dropCount) return p;
  }
  const keptTurns = p.turns.slice(dropCount);
  const keptTurnIds = new Set(keptTurns.map((t) => t.id));
  const minOrd = minTurnOrdinal(keptTurns);
  // Keep old live cards and the inspected subagent together with their activity.
  const byId = getItemIndex(p.items);
  const active = new Set(p.session?.background_tasks?.flatMap((task) => task.item_id ? [task.item_id] : []) ?? []);
  if (selectedItemId) active.add(selectedItemId);
  const children = new Map<string, string[]>();
  for (const item of p.items) {
    if (!isTerminalItem(item.status)) active.add(item.id);
    if (item.parent_item_id) {
      const siblings = children.get(item.parent_item_id);
      if (siblings) siblings.push(item.id);
      else children.set(item.parent_item_id, [item.id]);
    }
  }
  // Iterating a Set visits the children added during iteration, once each.
  for (const id of active) for (const child of children.get(id) ?? []) active.add(child);
  const protectedItems = new Set<string>();
  for (const id of active) {
    let cur: TurnItem | undefined = p.items[byId.get(id) ?? -1];
    while (cur && !protectedItems.has(cur.id)) {
      protectedItems.add(cur.id);
      cur = p.items[byId.get(cur.parent_item_id ?? '') ?? -1];
    }
  }
  const keptItems = p.items.filter((it) => !it.turn_id || keptTurnIds.has(it.turn_id) || protectedItems.has(it.id));
  const keptRequests = p.requests.filter((r) => r.status === 'pending' || !r.turn_id || keptTurnIds.has(r.turn_id));
  const keptPlans = p.plans.filter((pl) => !pl.turn_id || keptTurnIds.has(pl.turn_id));
  return {
    ...p,
    turns: keptTurns,
    items: keptItems,
    requests: keptRequests,
    plans: keptPlans,
    hasOlder: true,
    oldestTurnOrdinal: minOrd,
    olderTurns: p.olderTurns + dropCount,
  };
}

export const MAX_STREAM_OUTPUT_BYTES = 128 * 1024;
const STREAM_OUTPUT_TRUNC_MARKER = '…[truncated]\n';

export function appendBoundedOutput(prev: string | undefined, chunk: string): string {
  const combined = (prev ?? '') + chunk;
  if (combined.length <= MAX_STREAM_OUTPUT_BYTES) return combined;
  const keep = Math.max(0, MAX_STREAM_OUTPUT_BYTES - STREAM_OUTPUT_TRUNC_MARKER.length);
  return STREAM_OUTPUT_TRUNC_MARKER + combined.slice(combined.length - keep);
}

function upsertMut<T extends { id: string }>(list: T[], next: T): void {
  for (let i = list.length - 1; i >= 0; i--) {
    if (list[i].id === next.id) {
      list[i] = next;
      return;
    }
  }
  list.push(next);
}

/** O(1) item-id → array-index lookup keyed by `items` array identity. Lives in
 *  a WeakMap so it drops automatically with old projections without altering
 *  the serialized `RuntimeProjection` shape. Shared across in-place item
 *  updates (copy-on-write only when inserting or reordering). */
const itemIndexCache = new WeakMap<readonly TurnItem[], Map<string, number>>();
const turnIndexCache = new WeakMap<readonly ProviderTurn[], Map<string, number>>();

export interface ItemsDelta {
  prevRev: number;
  rev: number;
  firstMutatedIdx: number;
  structural: boolean;
  /** True when every mutated item was an in-place top-level `assistant_message`
   *  or `reasoning` update whose `started_at` did not change. */
  proseOnly: boolean;
}

let nextItemsRev = 1;
const itemsRevCache = new WeakMap<readonly TurnItem[], number>();
const itemsTaskRevCache = new WeakMap<readonly TurnItem[], number>();
const itemsSubagentRevCache = new WeakMap<readonly TurnItem[], number>();
const itemsFileChangeRevCache = new WeakMap<readonly TurnItem[], number>();

/** Monotonic numeric revision for an `items` array. Uses primitives instead of
 *  strong predecessor references so superseded projections remain GC-eligible. */
export function getItemsRev(items: readonly TurnItem[]): number {
  let rev = itemsRevCache.get(items);
  if (rev === undefined) {
    rev = nextItemsRev++;
    itemsRevCache.set(items, rev);
  }
  return rev;
}

/** Revision that stays stable across pure prose/reasoning streaming updates. */
export function getItemsTaskRev(items: readonly TurnItem[]): number {
  return itemsTaskRevCache.get(items) ?? getItemsRev(items);
}

/** Revision that stays stable while no subagent child item (`parent_item_id`) changes. */
export function getItemsSubagentRev(items: readonly TurnItem[]): number {
  return itemsSubagentRevCache.get(items) ?? getItemsRev(items);
}

/** Revision that stays stable while no top-level `file_change` item changes. */
export function getItemsFileChangeRev(items: readonly TurnItem[]): number {
  return itemsFileChangeRevCache.get(items) ?? getItemsRev(items);
}

/** Incremental change hint attached to a freshly folded `items` array so
 *  downstream views (`timeline.ts`, `agentTasks.ts`) can skip unchanged
 *  settled prefixes in O(1) without retaining prior array versions. */
const itemsDeltaCache = new WeakMap<readonly TurnItem[], ItemsDelta>();

export function getItemsDelta(items: readonly TurnItem[]): ItemsDelta | undefined {
  return itemsDeltaCache.get(items);
}

function recordItemsDelta(
  prevItems: readonly TurnItem[],
  nextItems: readonly TurnItem[],
  firstMutatedIdx: number,
  structural: boolean,
  proseOnly: boolean,
  subagentTouched: boolean,
  fileChangeTouched: boolean,
): void {
  const prevRev = getItemsRev(prevItems);
  const rev = nextItemsRev++;
  itemsRevCache.set(nextItems, rev);
  itemsTaskRevCache.set(nextItems, proseOnly && !structural ? getItemsTaskRev(prevItems) : rev);
  itemsSubagentRevCache.set(nextItems, !subagentTouched ? getItemsSubagentRev(prevItems) : rev);
  itemsFileChangeRevCache.set(nextItems, !fileChangeTouched ? getItemsFileChangeRev(prevItems) : rev);
  itemsDeltaCache.set(nextItems, {
    prevRev,
    rev,
    firstMutatedIdx,
    structural,
    proseOnly: proseOnly && !structural,
  });
}

function buildItemIndex(items: readonly TurnItem[]): Map<string, number> {
  const map = new Map<string, number>();
  for (let i = 0; i < items.length; i++) map.set(items[i].id, i);
  return map;
}

function getItemIndex(items: readonly TurnItem[]): Map<string, number> {
  let map = itemIndexCache.get(items);
  if (!map) {
    map = buildItemIndex(items);
    itemIndexCache.set(items, map);
  }
  return map;
}

function getTurnIndex(turns: readonly ProviderTurn[]): Map<string, number> {
  let map = turnIndexCache.get(turns);
  if (!map) {
    map = new Map<string, number>();
    for (let i = 0; i < turns.length; i++) map.set(turns[i].id, i);
    turnIndexCache.set(turns, map);
  }
  return map;
}

function isTerminalItem(status: TurnItem['status']): boolean {
  return status === 'completed' || status === 'failed' || status === 'cancelled' || status === 'interrupted';
}

const IMMUTABLE_DETAIL_FIELDS = ['prompt', 'input'] as const;

function mergeMissingDetail(prev: TurnItem, detail: TurnItem): TurnItem {
  if (prev.type !== detail.type) return prev;
  const old = prev as TurnItem & Partial<Record<typeof IMMUTABLE_DETAIL_FIELDS[number], unknown>>;
  const incoming = detail as typeof old;
  const missing = IMMUTABLE_DETAIL_FIELDS.filter((key) => old[key] == null && incoming[key] != null);
  return missing.length
    ? { ...prev, ...Object.fromEntries(missing.map((key) => [key, incoming[key]])) }
    : prev;
}

function isLaterTimestamp(a: string, b: string): boolean {
  const aMs = Date.parse(a);
  const bMs = Date.parse(b);
  if (aMs !== bMs) return aMs > bMs;
  // Provider events can differ within one millisecond. Date.parse truncates
  // that precision, so compare fractional seconds when it reports a tie.
  const fraction = (value: string): number => Number(/:\d{2}(\.\d+)/.exec(value)?.[1] ?? 0);
  return fraction(a) > fraction(b);
}

export function replaceHydratedItem(p: RuntimeProjection, item: TurnItem): RuntimeProjection {
  let mergedItem = item;
  const baseIndex = getItemIndex(p.items);
  const prevIdx = baseIndex.get(item.id);
  const prev = prevIdx === undefined ? undefined : p.items[prevIdx];
  if (prev) {
    const newer = isLaterTimestamp(prev.updated_at, item.updated_at);
    const regressed = isTerminalItem(prev.status) && !isTerminalItem(item.status);
    if (newer || regressed) {
      mergedItem = mergeMissingDetail(prev, item);
      if (mergedItem === prev) return p;
    } else if (item.type === 'file_change' && prev.type === 'file_change' && !item.diff_str && prev.diff_str) {
      mergedItem = { ...item, diff_str: prev.diff_str };
    }
  }
  const items = p.items.slice();
  if (prevIdx !== undefined && items[prevIdx]?.id === mergedItem.id) {
    const subagentTouched = Boolean(p.items[prevIdx]?.parent_item_id || mergedItem.parent_item_id);
    const fileChangeTouched = p.items[prevIdx]?.type === 'file_change' || mergedItem.type === 'file_change';
    items[prevIdx] = mergedItem;
    itemIndexCache.set(items, baseIndex);
    recordItemsDelta(p.items, items, prevIdx, false, false, subagentTouched, fileChangeTouched);
    return { ...p, items };
  }
  const nextIndex = new Map(baseIndex);
  const at = upsertItemMut(items, mergedItem, nextIndex);
  itemIndexCache.set(items, nextIndex);
  recordItemsDelta(p.items, items, at, true, false, Boolean(mergedItem.parent_item_id), mergedItem.type === 'file_change');
  return { ...p, items };
}

function preserveHydratedItems(prevItems: readonly TurnItem[], nextItems: TurnItem[]): TurnItem[] {
  if (prevItems.length === 0 || nextItems.length === 0) return nextItems;
  let hydrated: Map<string, TurnItem> | null = null;
  for (let i = 0; i < prevItems.length; i++) {
    const it = prevItems[i];
    if (!it.detail_omitted) {
      hydrated ??= new Map();
      hydrated.set(it.id, it);
    }
  }
  if (!hydrated) return nextItems;
  let changed = false;
  const merged = nextItems.map((it) => {
    if (!it.detail_omitted) return it;
    const prev = hydrated!.get(it.id);
    if (!prev || prev.updated_at !== it.updated_at) return it;
    changed = true;
    return prev;
  });
  return changed ? merged : nextItems;
}

function upsertItemMut(items: TurnItem[], item: TurnItem, index?: Map<string, number>): number {
  if (index) {
    const existing = index.get(item.id);
    if (existing !== undefined && items[existing]?.id === item.id) {
      items[existing] = item;
      return existing;
    }
  } else {
    let i = items.length - 1;
    while (i >= 0 && items[i].id !== item.id) i--;
    if (i >= 0) {
      items[i] = item;
      return i;
    }
  }
  let at = items.length;
  while (at > 0 && items[at - 1].ordinal > item.ordinal) at--;
  if (at === items.length) {
    items.push(item);
    index?.set(item.id, at);
  } else {
    items.splice(at, 0, item);
    if (index) {
      for (let i = at; i < items.length; i++) index.set(items[i].id, i);
    }
  }
  return at;
}

function sortedEvents(events: readonly RuntimeEvent[]): readonly RuntimeEvent[] {
  for (let i = 1; i < events.length; i++) {
    if (events[i].sequence < events[i - 1].sequence) {
      return [...events].sort((a, b) => a.sequence - b.sequence);
    }
  }
  return events;
}

function foldEventBatch(
  p: RuntimeProjection,
  events: readonly RuntimeEvent[],
  strictContiguous: boolean,
  revisionStarts?: ReadonlyMap<RuntimeEvent, number>,
): { projection: RuntimeProjection; gap: boolean } {
  if (events.length === 0) return { projection: p, gap: false };
  const ordered = sortedEvents(events);

  let lastSequence = p.lastSequence;
  let session = p.session;
  let thread = p.thread;
  let turns = p.turns;
  let turnsCloned = false;
  let turnIndex: Map<string, number> | null = null;
  let turnIndexCloned = false;
  let items = p.items;
  let itemsCloned = false;
  let itemIndex: Map<string, number> | null = null;
  let itemIndexCloned = false;
  let firstMutatedIdx = Infinity;
  let itemsStructural = false;
  let itemsProseOnly = true;
  let itemsSubagentTouched = false;
  let itemsFileChangeTouched = false;
  let requests = p.requests;
  let requestsCloned = false;
  let plans = p.plans;
  let plansCloned = false;
  let queued = p.queued;
  let commands = p.commands;
  let mcpServers = p.mcpServers;
  let output = p.output;
  let outputCloned = false;
  let mutated = false;
  let gap = false;

  for (let idx = 0; idx < ordered.length; idx++) {
    const ev = ordered[idx];
    if (ev.sequence <= lastSequence) continue;
    if (strictContiguous && (revisionStarts?.get(ev) ?? ev.sequence) > lastSequence + 1) {
      gap = true;
      break;
    }
    lastSequence = ev.sequence;
    mutated = true;
    switch (ev.type) {
      case 'provider_session.updated':
        session = ev.provider_session;
        break;
      case 'provider_thread.updated':
        thread = ev.provider_thread;
        break;
      case 'provider_turn.updated': {
        if (!turnsCloned) {
          turnIndex = getTurnIndex(turns);
          turns = turns.slice();
          turnsCloned = true;
        }
        const existing = turnIndex!.get(ev.provider_turn.id);
        const prev = existing !== undefined && turns[existing]?.id === ev.provider_turn.id ? turns[existing] : undefined;
        const usage = ev.provider_turn.turn_token_usage ?? prev?.turn_token_usage;
        const nextTurn = usage ? { ...ev.provider_turn, turn_token_usage: usage } : ev.provider_turn;
        if (prev && existing !== undefined) {
          turns[existing] = nextTurn;
        } else {
          if (!turnIndexCloned) {
            turnIndex = new Map(turnIndex!);
            turnIndexCloned = true;
          }
          turnIndex!.set(nextTurn.id, turns.length);
          turns.push(nextTurn);
        }
        break;
      }
      case 'turn_item.updated': {
        if (!itemsCloned) {
          itemIndex = getItemIndex(items);
          items = items.slice();
          itemsCloned = true;
        }
        const existing = itemIndex!.get(ev.turn_item.id);
        let at: number;
        if (existing !== undefined && items[existing]?.id === ev.turn_item.id) {
          // Fast path: updating an existing item in place preserves order and
          // every id → index mapping, so `itemIndex` is shared without cloning.
          const prevItem = items[existing];
          const nextItem = ev.turn_item;
          if (
            itemsProseOnly &&
            ((prevItem.type !== 'assistant_message' && prevItem.type !== 'reasoning') ||
              nextItem.type !== prevItem.type ||
              prevItem.parent_item_id ||
              nextItem.parent_item_id ||
              !prevItem.started_at ||
              prevItem.started_at !== nextItem.started_at)
          ) {
            itemsProseOnly = false;
          }
          if (!itemsSubagentTouched && (prevItem.parent_item_id || nextItem.parent_item_id)) {
            itemsSubagentTouched = true;
          }
          if (!itemsFileChangeTouched && (prevItem.type === 'file_change' || nextItem.type === 'file_change')) {
            itemsFileChangeTouched = true;
          }
          items[existing] = nextItem;
          at = existing;
        } else {
          if (!itemIndexCloned) {
            itemIndex = new Map(itemIndex!);
            itemIndexCloned = true;
          }
          itemsStructural = true;
          itemsProseOnly = false;
          if (!itemsSubagentTouched && ev.turn_item.parent_item_id) itemsSubagentTouched = true;
          if (!itemsFileChangeTouched && ev.turn_item.type === 'file_change') itemsFileChangeTouched = true;
          at = upsertItemMut(items, ev.turn_item, itemIndex!);
        }
        if (at < firstMutatedIdx) firstMutatedIdx = at;
        const st = ev.turn_item.status;
        const settled = st !== 'running' && st !== 'pending' && st !== 'waiting';
        if (
          settled &&
          'output' in ev.turn_item &&
          ev.turn_item.output !== undefined &&
          ev.turn_item.output !== null &&
          ev.turn_item.id in output
        ) {
          if (!outputCloned) {
            output = { ...output };
            outputCloned = true;
          }
          delete output[ev.turn_item.id];
        }
        break;
      }
      case 'runtime_request.updated':
        if (!requestsCloned) {
          requests = requests.slice();
          requestsCloned = true;
        }
        upsertMut(requests, ev.runtime_request);
        break;
      case 'plan.updated':
        if (!plansCloned) {
          plans = plans.slice();
          plansCloned = true;
        }
        upsertMut(plans, ev.plan);
        break;
      case 'queue.updated':
        queued = ev.queued_prompts;
        break;
      case 'commands.updated':
        commands = ev.commands;
        break;
      case 'mcp_servers.updated':
        mcpServers = ev.mcp_servers;
        break;
      case 'command_output.delta':
        if (!outputCloned) {
          output = { ...output };
          outputCloned = true;
        }
        output[ev.item_id] = appendBoundedOutput(output[ev.item_id], ev.chunk);
        break;
      case 'turn.terminal': {
        const tIdx = (turnIndex ?? getTurnIndex(turns)).get(ev.turn_id);
        if (tIdx !== undefined && turns[tIdx]?.id === ev.turn_id) {
          if (!turnsCloned) {
            turnIndex = getTurnIndex(turns);
            turns = turns.slice();
            turnsCloned = true;
          }
          turns[tIdx] = { ...turns[tIdx], status: ev.status };
        }
        break;
      }
    }
  }

  if (!mutated) return { projection: p, gap };
  if (turnsCloned && turnIndex) turnIndexCache.set(turns, turnIndex);
  if (itemsCloned && itemIndex) {
    itemIndexCache.set(items, itemIndex);
    if (firstMutatedIdx !== Infinity) {
      recordItemsDelta(
        p.items,
        items,
        firstMutatedIdx,
        itemsStructural,
        itemsProseOnly,
        itemsSubagentTouched,
        itemsFileChangeTouched,
      );
    }
  }
  return {
    projection: {
      ...p,
      lastSequence,
      session,
      thread,
      turns,
      items,
      requests,
      plans,
      queued,
      commands,
      mcpServers,
      output,
    },
    gap,
  };
}

export function isCoalesceableStreamEvent(ev: RuntimeEvent): boolean {
  if (ev.type === 'command_output.delta') return true;
  if (ev.type === 'turn_item.updated') {
    const it = ev.turn_item;
    return Boolean(('streaming' in it && it.streaming) || it.status === 'running');
  }
  return false;
}

/** True when `ev` is a contiguous in-place streaming update to an existing
 *  top-level assistant message or running reasoning item already in `p.items`,
 *  so the view can route it through a keyed live overlay without copying
 *  `p.items` on every delta. */
export function isStreamingMessageOverlay(p: RuntimeProjection | undefined, ev: RuntimeEvent, seqFloor: number): boolean {
  if (!p || ev.sequence !== seqFloor + 1 || ev.type !== 'turn_item.updated') return false;
  const next = ev.turn_item;
  if (next.status !== 'running' || next.parent_item_id) return false;
  if (next.type !== 'assistant_message' && next.type !== 'reasoning') return false;
  if (next.type === 'assistant_message' && !next.streaming) return false;
  const idx = getItemIndex(p.items).get(next.id);
  if (idx === undefined) return false;
  const prev = p.items[idx];
  if (!prev || prev.id !== next.id || prev.type !== next.type || prev.status !== 'running' || prev.started_at !== next.started_at) return false;
  return next.type === 'reasoning' ? true : Boolean(prev.streaming);
}

/** True when `ev` is a contiguous `command_output.delta` that can be routed
 *  through `RuntimeViews.liveOutput` without cloning `RuntimeProjection`. */
export function isCommandOutputOverlay(p: RuntimeProjection | undefined, ev: RuntimeEvent, seqFloor: number): boolean {
  return Boolean(p && ev.sequence === seqFloor + 1 && ev.type === 'command_output.delta');
}

/** Fold sequenced events in a single batched pass. Events at or below
 *  `lastSequence` are duplicates and skipped; a jump past `lastSequence + 1`
 *  stops the fold and reports `gap` (the caller replays from `lastSequence`). */
export function applyEvents(
  p: RuntimeProjection,
  events: readonly RuntimeEvent[],
  revisionStarts?: ReadonlyMap<RuntimeEvent, number>,
): { projection: RuntimeProjection; gap: boolean } {
  return foldEventBatch(p, events, true, revisionStarts);
}

/** Fold the latest buffered streaming-overlay event per item. Superseded
 *  full-text revisions were dropped, so sequences are not contiguous: fold
 *  non-strictly, then advance `lastSequence` to the overlay watermark. */
export function applyOverlayEvents(
  p: RuntimeProjection,
  latestPerItem: readonly RuntimeEvent[],
  upToSequence: number,
  overlayOutput?: ReadonlyMap<string, string>,
): RuntimeProjection {
  let cur = latestPerItem.length > 0 ? foldEventBatch(p, latestPerItem, false).projection : p;
  if (overlayOutput && overlayOutput.size > 0) {
    const output = { ...cur.output };
    for (const [itemId, text] of overlayOutput) output[itemId] = text;
    cur = { ...cur, output };
  }
  return cur.lastSequence < upToSequence ? { ...cur, lastSequence: upToSequence } : cur;
}

/** A snapshot carries no live command output (it is never persisted): keep
 *  what was streamed so far for commands the snapshot says still run without
 *  a settled `output`, so a reconnect mid-command does not blank its output. */
function keepLiveOutput(prev: Record<string, string>, items: readonly TurnItem[]): Record<string, string> {
  const ids = Object.keys(prev);
  if (ids.length === 0) return {};
  const kept: Record<string, string> = {};
  const running = new Map<string, TurnItem>();
  for (const it of items) if (it.status === 'running') running.set(it.id, it);
  for (const id of ids) {
    const it = running.get(id);
    const settled = it && 'output' in it && it.output !== undefined && it.output !== null;
    if (it && !settled) kept[id] = prev[id];
  }
  return kept;
}

/** Apply a `GET …/events?after_sequence=` answer. Replayed events are
 *  authoritative for their range, so they may skip ahead (a daemon restart
 *  resumes sequences above a reserved floor). */
export function applyReplay(p: RuntimeProjection, replay: RuntimeReplay): RuntimeProjection {
  if (replay.kind === 'snapshot') {
    if (replay.snapshot_sequence < p.lastSequence) return p;
    const rawFresh = fromSnapshot(replay.snapshot, replay.snapshot_sequence);
    const fresh =
      p.items.length > 0
        ? {
            ...rawFresh,
            items: preserveHydratedItems(p.items, rawFresh.items),
            output: keepLiveOutput(p.output, rawFresh.items),
          }
        : rawFresh;
    if (
      fresh.hasOlder &&
      fresh.oldestTurnOrdinal !== null &&
      p.oldestTurnOrdinal !== null &&
      p.oldestTurnOrdinal < fresh.oldestTurnOrdinal &&
      !p.turns.some((pt) => fresh.turns.some((ft) => ft.ordinal === pt.ordinal && ft.id !== pt.id))
    ) {
      const turnFloor = fresh.oldestTurnOrdinal;
      const keptTurns = p.turns.filter((t) => t.ordinal < turnFloor);
      let maxPrevOrdinal = -Infinity;
      for (let i = 0; i < keptTurns.length; i++) {
        if (keptTurns[i].ordinal > maxPrevOrdinal) maxPrevOrdinal = keptTurns[i].ordinal;
      }
      if (keptTurns.length > 0 && maxPrevOrdinal + 1 >= turnFloor) {
        const itemFloor = fresh.items.length > 0 ? fresh.items[0].ordinal : Infinity;
        const keptTurnIds = new Set(keptTurns.map((t) => t.id));
        const keptItems = p.items.filter(
          (it) => it.ordinal < itemFloor && (!it.turn_id || keptTurnIds.has(it.turn_id)),
        );
        const keptRequestIds = new Set(
          keptItems.flatMap((it) => (it.type === 'approval_request' ? [it.request_id] : [])),
        );
        const keptRequests = p.requests.filter(
          (r) => (r.turn_id != null && keptTurnIds.has(r.turn_id)) || keptRequestIds.has(r.id),
        );
        const keptPlans = p.plans.filter((pl) => pl.turn_id != null && keptTurnIds.has(pl.turn_id));
        return {
          ...fresh,
          turns: mergeById(keptTurns, fresh.turns).sort((a, b) => a.ordinal - b.ordinal),
          items: mergeById(keptItems, fresh.items).sort((a, b) => a.ordinal - b.ordinal),
          requests: mergeById(keptRequests, fresh.requests),
          plans: mergeById(keptPlans, fresh.plans),
          hasOlder: p.hasOlder,
          oldestTurnOrdinal: p.oldestTurnOrdinal,
          olderTurns: p.olderTurns,
        };
      }
    }
    return fresh;
  }
  const cur = foldEventBatch(p, replay.events, false).projection;
  return cur.lastSequence < replay.last_sequence ? { ...cur, lastSequence: replay.last_sequence } : cur;
}
