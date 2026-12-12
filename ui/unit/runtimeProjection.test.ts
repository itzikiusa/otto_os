// The structured-runtime projection (modules/threads/runtime/projection.ts):
// whole-entity upserts by id, sequence dedupe + gap detection, replay
// (events and snapshot), the approval lifecycle and interrupt.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import {
  applyEvents,
  applyReplay,
  emptyProjection,
  getItemsDelta,
  getItemsTaskRev,
  type RuntimeProjection,
} from '../src/modules/threads/runtime/projection.ts';
import { approvalOutcome, groupSummary, isRunning, pendingApprovals, timelineRows, toolError, workLabel, type TimelineRow } from '../src/modules/threads/runtime/timeline.ts';
import type { RuntimeEvent, RuntimeEventBody, RuntimeRequest, TurnItem } from '../src/lib/api/types';

const TS = '2026-11-04T10:00:00Z';
const ev = (sequence: number, body: RuntimeEventBody): RuntimeEvent => ({ session_id: 's1', sequence, ts: TS, ...body }) as RuntimeEvent;

const base = { turn_id: 't1', status: 'running', title: null, started_at: TS, completed_at: null, updated_at: TS } as const;
const assistant = (text: string, streaming: boolean, ordinal = 2): TurnItem => ({
  ...base,
  id: 'a1',
  ordinal,
  type: 'assistant_message',
  message_id: 'm1',
  text,
  streaming,
});
const user = (ordinal = 1): TurnItem => ({ ...base, id: 'u1', ordinal, status: 'completed', type: 'user_message', text: 'hi' });
const turn = (sequence: number, status: 'running' | 'completed' | 'interrupted') =>
  ev(sequence, { type: 'provider_turn.updated', provider_turn: { id: 't1', ordinal: 1, status, started_at: TS, completed_at: null } });

function fold(events: RuntimeEvent[], from: RuntimeProjection = emptyProjection()): RuntimeProjection {
  const { projection, gap } = applyEvents(from, events);
  assert.equal(gap, false);
  return projection;
}

test('streaming upserts replace the item by id; duplicates are skipped', () => {
  let p = fold([
    ev(1, { type: 'turn_item.updated', turn_item: user() }),
    ev(2, { type: 'turn_item.updated', turn_item: assistant('Hel', true) }),
    ev(3, { type: 'turn_item.updated', turn_item: assistant('Hello', true) }),
  ]);
  assert.deepEqual(p.items.map((i) => i.id), ['u1', 'a1']);
  // A replayed duplicate (sequence 2) must not roll the text back.
  p = fold([ev(2, { type: 'turn_item.updated', turn_item: assistant('Hel', true) })], p);
  const a = p.items[1];
  assert.equal(a.type === 'assistant_message' && a.text, 'Hello');
  assert.equal(p.lastSequence, 3);
});

test('items keep ordinal order even when a later ordinal arrives first', () => {
  const p = fold([
    ev(1, { type: 'turn_item.updated', turn_item: assistant('x', false, 5) }),
    ev(2, { type: 'turn_item.updated', turn_item: user(1) }),
  ]);
  assert.deepEqual(p.items.map((i) => i.ordinal), [1, 5]);
});

test('a batch is folded in sequence order; a jump reports a gap and stops', () => {
  const p = fold([
    ev(2, { type: 'turn_item.updated', turn_item: assistant('Hello', true) }),
    ev(1, { type: 'turn_item.updated', turn_item: assistant('Hel', true) }),
  ]);
  const a = p.items[0];
  assert.equal(a.type === 'assistant_message' && a.text, 'Hello');
  const { projection, gap } = applyEvents(p, [ev(5, { type: 'turn_item.updated', turn_item: user() })]);
  assert.equal(gap, true);
  assert.equal(projection.lastSequence, 2, 'nothing past the gap is applied');
  assert.equal(projection.items.length, 1);
});

test('replay events fill the gap and may skip ahead (restart floor)', () => {
  const p = fold([ev(1, { type: 'turn_item.updated', turn_item: user() })]);
  const next = applyReplay(p, {
    kind: 'events',
    events: [ev(1, { type: 'turn_item.updated', turn_item: user() }), ev(70_000, { type: 'turn_item.updated', turn_item: assistant('ok', false) })],
    last_sequence: 70_000,
  });
  assert.equal(next.lastSequence, 70_000);
  assert.deepEqual(next.items.map((i) => i.id), ['u1', 'a1']);
  // Live folding continues contiguously after the replay.
  assert.equal(applyEvents(next, [turn(70_001, 'completed')]).gap, false);
});

test('a native goal survives a compacted replay snapshot and cannot return from an older update after clear', () => {
  const thread = { native_thread_id: 'native', updated_at: TS };
  const goal = { objective: 'Ship the release', status: 'paused', tokens_used: 18, token_budget: 90 };
  const update = ev(1, { type: 'provider_thread.updated', provider_thread: { ...thread, goal } });
  const active = fold([update, turn(2, 'running'), turn(3, 'completed')]);
  assert.deepEqual(active.thread?.goal, goal);
  const replay = applyReplay(emptyProjection(), { kind: 'snapshot', snapshot_sequence: 3, snapshot: {
    provider_session: null, provider_thread: active.thread, turns: [], turn_items: [], runtime_requests: [], plans: [],
  } });
  assert.deepEqual(replay.thread?.goal, goal);
  const cleared = fold([ev(4, { type: 'provider_thread.updated', provider_thread: thread }), update], replay);
  assert.equal(cleared.thread?.goal, undefined);
});

test('a snapshot replaces the projection unless it is older than what is applied', () => {
  const p = fold([ev(1, { type: 'turn_item.updated', turn_item: user() }), turn(2, 'running')]);
  const snapshot = {
    provider_session: null,
    provider_thread: null,
    turns: [],
    turn_items: [assistant('done', false, 2), user(1)],
    runtime_requests: [],
    plans: [],
  };
  const older = applyReplay(p, { kind: 'snapshot', snapshot_sequence: 1, snapshot });
  assert.equal(older, p);
  const fresh = applyReplay(p, { kind: 'snapshot', snapshot_sequence: 9, snapshot });
  assert.equal(fresh.lastSequence, 9);
  assert.deepEqual(fresh.items.map((i) => i.id), ['u1', 'a1'], 'sorted by ordinal');
  assert.equal(isRunning(fresh), false);
});

test('approval lifecycle: pending pairs with its item, resolves away, not_resumable cannot answer', () => {
  const request = (status: 'pending' | 'resolved', live = true): RuntimeRequest => ({
      id: 'r1',
      turn_id: 't1',
      kind: 'command',
      status,
      response_capability: live ? { type: 'live' } : { type: 'not_resumable', reason: 'daemon restarted' },
      created_at: TS,
      resolved_at: null,
    });
  const item: TurnItem = {
    ...base,
    id: 'ap1',
    ordinal: 3,
    status: 'waiting',
    type: 'approval_request',
    request_id: 'r1',
    request_kind: 'command',
    prompt: 'rm -rf build',
    options: [
      { decision: 'accept', label: 'Approve' },
      { decision: 'accept_for_session', label: 'Always allow this session' },
      { decision: 'decline', label: 'Decline' },
    ],
  };
  let p = fold([
    ev(1, { type: 'turn_item.updated', turn_item: item }),
    ev(2, { type: 'runtime_request.updated', runtime_request: request('pending') }),
  ]);
  const [a] = pendingApprovals(p);
  assert.equal(a.requestId, 'r1');
  assert.equal(a.prompt, 'rm -rf build');
  assert.equal(a.options.length, 3);
  assert.equal(a.canRespond, true);
  assert.equal(pendingApprovals(fold([ev(3, { type: 'runtime_request.updated', runtime_request: { ...request('pending', false) } })], p))[0].canRespond, false);
  p = fold([ev(3, { type: 'runtime_request.updated', runtime_request: { ...request('resolved'), decision: 'accept' } })], p);
  assert.deepEqual(pendingApprovals(p), []);
});

test('interrupt: running until the terminal event; command output accumulates', () => {
  let p = fold([
    turn(1, 'running'),
    ev(2, { type: 'turn_item.updated', turn_item: { ...base, id: 'c1', ordinal: 2, type: 'command_execution', input: 'make' } }),
    ev(3, { type: 'command_output.delta', item_id: 'c1', chunk: 'a\n' }),
    ev(4, { type: 'command_output.delta', item_id: 'c1', chunk: 'b\n' }),
  ]);
  assert.equal(isRunning(p), true);
  assert.equal(p.output.c1, 'a\nb\n');
  p = fold([ev(5, { type: 'turn.terminal', turn_id: 't1', status: 'interrupted' })], p);
  assert.equal(isRunning(p), false);
  assert.equal(p.turns[0].status, 'interrupted');
});

test('timeline groups consecutive work items between messages', () => {
  const work = (id: string, ordinal: number): TurnItem => ({ ...base, id, ordinal, type: 'reasoning', text: 'hmm', streaming: false });
  const rows = timelineRows([user(1), work('w1', 2), work('w2', 3), assistant('ok', false, 4)]);
  assert.deepEqual(
    rows.map((r) => (r.kind === 'work' ? r.parts.map((x) => (x.kind === 'item' ? x.entry.item.id : '?')).join('+') : r.kind === 'day' || r.kind === 'agent_turn' ? r.label : r.kind === 'message' ? r.item.id : r.id)),
    ['u1', 'w1+w2', 'a1'],
  );
  assert.equal(workLabel(work('w', 1)), 'Thinking');
});

// ── Runtime polish: parallel groups, folded approvals, outcomes, errors ──
const at = (s: number): string => new Date(Date.parse(TS) + s * 1000).toISOString();
const tool = (id: string, ordinal: number, start: number, end: number | null, extra: Partial<TurnItem> = {}): TurnItem =>
  ({
    ...base,
    id,
    ordinal,
    status: end === null ? 'running' : 'completed',
    started_at: at(start),
    completed_at: end === null ? null : at(end),
    type: 'web_search',
    title: 'WebFetch',
    patterns: [`https://x/${id}`],
    ...extra,
  }) as TurnItem;
const ask = (id: string, ordinal: number, toolId: string | undefined, extra: Partial<TurnItem> = {}): TurnItem =>
  ({
    ...base,
    id,
    ordinal,
    status: 'pending',
    type: 'approval_request',
    request_id: `r-${id}`,
    request_kind: 'permission',
    title: 'WebFetch',
    options: [],
    ...(toolId ? { tool_item_id: toolId } : {}),
    ...extra,
  }) as TurnItem;
const shape = (rows: TimelineRow[]): string[] =>
  rows.map((r) =>
    r.kind === 'message'
      ? r.item.id
      : r.kind === 'day' || r.kind === 'agent_turn'
        ? r.label
        : r.kind !== 'work'
          ? r.id
          : r.parts
          .map((x) =>
            x.kind === 'item'
              ? x.entry.item.id + (x.entry.approval ? `[${x.entry.approval.id}]` : '')
              : `(${x.entries.map((e) => e.item.id + (e.approval ? `[${e.approval.id}]` : '')).join(',')})`,
          )
          .join('+'),
  );

test('tool calls that overlap in time group; sequential ones and non-tools stay rows', () => {
  const think: TurnItem = { ...base, id: 'th', ordinal: 2, type: 'reasoning', text: 'x', streaming: false };
  const rows = timelineRows([
    user(1),
    think,
    tool('f1', 3, 0, 5),
    tool('f2', 4, 1, 3),
    tool('f3', 5, 4, 6), // starts before f1 ends
    tool('c1', 6, 10, 11, { type: 'command_execution', input: 'ls', title: null } as Partial<TurnItem>), // after all ended
    tool('c2', 7, 11, 12, { type: 'command_execution', input: 'pwd', title: null } as Partial<TurnItem>), // starts exactly at c1's end
  ]);
  assert.deepEqual(shape(rows), ['u1', 'th+(f1,f2,f3)+c1+c2']);
  const group = rows[1].kind === 'work' ? rows[1].parts[1] : null;
  assert.equal(group?.kind, 'group');
  if (group?.kind === 'group') assert.equal(groupSummary(group.entries), 'Fetched 3 web pages');
  // A call still running hasn't ended: the next one joins it.
  assert.deepEqual(shape(timelineRows([tool('r1', 1, 0, null), tool('r2', 2, 30, null)])), ['(r1,r2)']);
});

test('group summary follows T3 summarizeToolGroup phrasing', () => {
  const e = (item: TurnItem) => ({ item });
  const cmd = tool('c', 1, 0, 1, { type: 'command_execution', input: 'ls', title: null } as Partial<TurnItem>);
  const search = tool('s', 2, 0, 1, { title: 'WebSearch' } as Partial<TurnItem>);
  const dyn = tool('d', 3, 0, 1, { type: 'dynamic_tool', tool_name: 'mcp', input: {}, title: null } as Partial<TurnItem>);
  assert.equal(groupSummary([e(cmd), e(cmd)]), 'Ran 2 commands');
  assert.equal(groupSummary([e(cmd), e(search)]), 'Ran 1 command and searched the web 1 time');
  assert.equal(groupSummary([e(cmd), e(search), e(dyn), e(dyn)]), 'Ran 1 command, searched the web 1 time, and used 2 tools');
});

test('an approval with tool_item_id folds into its tool; an unknown or missing one stays its own row', () => {
  const rows = timelineRows([
    user(1),
    tool('f1', 2, 0, 5),
    ask('a1', 3, 'f1'),
    tool('f2', 4, 1, null),
    ask('a2', 5, 'f2'),
    ask('a3', 6, 'nope'),
    ask('a4', 7, undefined),
  ]);
  assert.deepEqual(shape(rows), ['u1', '(f1[a1],f2[a2])+a3+a4']);
});

test('several pending approvals are all answerable', () => {
  const req = (id: string): RuntimeRequest => ({
    id,
    turn_id: 't1',
    kind: 'permission',
    status: 'pending',
    response_capability: { type: 'live' },
    created_at: TS,
    resolved_at: null,
  });
  const p = fold([
    ev(1, { type: 'turn_item.updated', turn_item: ask('a1', 1, 'f1') }),
    ev(2, { type: 'turn_item.updated', turn_item: ask('a2', 2, 'f2') }),
    ev(3, { type: 'runtime_request.updated', runtime_request: req('r-a1') }),
    ev(4, { type: 'runtime_request.updated', runtime_request: req('r-a2') }),
  ]);
  assert.deepEqual(
    pendingApprovals(p).map((a) => [a.requestId, a.canRespond]),
    [
      ['r-a1', true],
      ['r-a2', true],
    ],
  );
});

test('approval outcome: withdrawn by the agent, interrupt, closed, declined; approved says nothing', () => {
  const item = (cancel?: string) => ask('a', 1, 'f', { status: 'cancelled', ...(cancel ? { cancel_reason: cancel } : {}) } as Partial<TurnItem>);
  const narrow = (i: TurnItem) => (i.type === 'approval_request' ? i : assert.fail('not an approval'));
  assert.equal(approvalOutcome(narrow(item('agent')), undefined, 'Claude'), 'Withdrawn by Claude');
  assert.equal(approvalOutcome(narrow(item('interrupt')), undefined, 'Claude'), 'Canceled when the turn stopped');
  assert.equal(approvalOutcome(narrow(item('closed')), undefined, 'Claude'), 'Canceled when the thread closed');
  // The reason may arrive on the request instead of the item.
  const req: RuntimeRequest = {
    id: 'r-a',
    turn_id: 't1',
    kind: 'permission',
    status: 'cancelled',
    response_capability: { type: 'live' },
    created_at: TS,
    resolved_at: TS,
    cancel_reason: 'agent',
  };
  assert.equal(approvalOutcome(narrow(ask('a', 1, 'f')), req, 'Codex'), 'Withdrawn by Codex');
  const done = narrow(ask('a', 1, 'f', { status: 'completed' } as Partial<TurnItem>));
  assert.equal(approvalOutcome(done, { ...req, status: 'resolved', decision: 'decline', cancel_reason: undefined }, 'Claude'), 'Denied');
  assert.equal(approvalOutcome(done, { ...req, status: 'resolved', decision: 'accept', cancel_reason: undefined }, 'Claude'), 'Allowed once');
  assert.equal(approvalOutcome(done, { ...req, status: 'resolved', decision: 'accept_for_session', cancel_reason: undefined }, 'Claude'), 'Allowed for this thread');
  assert.equal(approvalOutcome(done, { ...req, status: 'resolved', decision: 'cancel', cancel_reason: undefined }, 'Claude'), 'Denied and stopped');
});

test('a failed tool exposes its error text', () => {
  assert.equal(toolError(tool('f', 1, 0, 1, { status: 'failed', error: 'HTTP 403' } as Partial<TurnItem>)), 'HTTP 403');
  assert.equal(toolError(tool('f', 1, 0, 1)), null);
  assert.equal(toolError(user()), null);
});

test('timelineRows settled turn-prefix memoization reuses historical rows across streaming chunks', () => {
  const items: TurnItem[] = [];
  const turns = [];
  for (let t = 0; t < 120; t++) {
    const tid = `turn-${t}`;
    const tIso = new Date(Date.parse(TS) + t * 60_000).toISOString();
    turns.push({ id: tid, ordinal: t + 1, status: 'completed' as const, started_at: tIso, completed_at: tIso });
    items.push({ ...base, turn_id: tid, id: `u-${t}`, ordinal: t * 3 + 1, status: 'completed', started_at: tIso, updated_at: tIso, type: 'user_message', text: `prompt ${t}` });
    items.push({ ...base, turn_id: tid, id: `c-${t}`, ordinal: t * 3 + 2, status: 'completed', started_at: tIso, completed_at: tIso, updated_at: tIso, type: 'command_execution', input: `cmd ${t}` });
    items.push({ ...base, turn_id: tid, id: `a-${t}`, ordinal: t * 3 + 3, status: 'completed', started_at: tIso, completed_at: tIso, updated_at: tIso, type: 'assistant_message', message_id: `m-${t}`, text: `answer ${t}`, streaming: false });
  }
  let p = emptyProjection();
  let seq = 1;
  p = fold(
    [
      ...turns.map((provider_turn) => ev(seq++, { type: 'provider_turn.updated', provider_turn })),
      ...items.map((turn_item) => ev(seq++, { type: 'turn_item.updated', turn_item })),
    ],
    p,
  );
  // Active streaming turn appended at the end.
  const activeIso = new Date(Date.parse(TS) + 125 * 60_000).toISOString();
  p = fold(
    [
      ev(seq++, { type: 'provider_turn.updated', provider_turn: { id: 'turn-live', ordinal: 121, status: 'running', started_at: activeIso, completed_at: null } }),
      ev(seq++, { type: 'turn_item.updated', turn_item: { ...base, turn_id: 'turn-live', id: 'u-live', ordinal: 1000, status: 'completed', started_at: activeIso, updated_at: activeIso, type: 'user_message', text: 'live prompt' } }),
      ev(seq++, { type: 'turn_item.updated', turn_item: { ...base, turn_id: 'turn-live', id: 'a-live', ordinal: 1001, status: 'running', started_at: activeIso, updated_at: activeIso, type: 'assistant_message', message_id: 'm-live', text: 'chunk 1', streaming: true } }),
    ],
    p,
  );
  const rows1 = timelineRows(p.items, p.turns);
  // Stream 20 delta updates to the active last assistant message.
  let rowsPrev = rows1;
  for (let k = 2; k <= 21; k++) {
    p = fold(
      [
        ev(seq++, {
          type: 'turn_item.updated',
          turn_item: { ...base, turn_id: 'turn-live', id: 'a-live', ordinal: 1001, status: 'running', started_at: activeIso, updated_at: activeIso, type: 'assistant_message', message_id: 'm-live', text: `chunk ${k}`, streaming: true },
        }),
      ],
      p,
    );
    const rowsNext = timelineRows(p.items, p.turns);
    assert.equal(rowsNext.length, rowsPrev.length);
    // Every settled row before the active assistant message keeps strict object identity.
    for (let i = 0; i < rowsNext.length - 1; i++) {
      assert.equal(rowsNext[i], rowsPrev[i], `settled row ${i} should retain strict reference`);
    }
    const last = rowsNext[rowsNext.length - 1];
    assert.equal(last.kind === 'message' && last.item.type === 'assistant_message' && last.item.text, `chunk ${k}`);
    rowsPrev = rowsNext;
  }
});

test('T01/T04: streaming items deltas hold no predecessor references and keep taskRev stable across prose updates', async () => {
  let p = emptyProjection();
  p = fold(
    [
      ev(1, { type: 'turn_item.updated', turn_item: user(1) }),
      ev(2, { type: 'turn_item.updated', turn_item: assistant('a', true, 2) }),
    ],
    p,
  );
  const initialTaskRev = getItemsTaskRev(p.items);
  const refs: WeakRef<readonly TurnItem[]>[] = [];
  for (let seq = 3; seq <= 202; seq++) {
    refs.push(new WeakRef(p.items));
    p = fold(
      [ev(seq, { type: 'turn_item.updated', turn_item: assistant('x'.repeat((seq - 1) * 64), true, 2) })],
      p,
    );
  }
  const delta = getItemsDelta(p.items);
  assert.ok(delta);
  assert.equal(delta.proseOnly, true);
  assert.equal(typeof delta.prevRev, 'number');
  assert.equal(typeof delta.rev, 'number');
  assert.equal('prev' in delta, false);
  assert.equal(getItemsTaskRev(p.items), initialTaskRev);
  const maybeGc = (globalThis as { gc?: () => void }).gc;
  if (typeof maybeGc === 'function') {
    await new Promise((r) => setTimeout(r, 0));
    maybeGc();
    await new Promise((r) => setTimeout(r, 0));
    maybeGc();
    const alive = refs.filter((r) => r.deref() !== undefined).length;
    assert.equal(alive, 0, `expected 0 retained superseded items arrays, found ${alive}`);
  }
});

test('T03: multi-day timelineRows reuses settled prefix and returns identical array for invisible tail updates', () => {
  const day1 = '2026-11-04T10:00:00Z';
  const day2 = '2026-11-05T10:00:00Z';
  let p = emptyProjection();
  p = fold(
    [
      ev(1, { type: 'turn_item.updated', turn_item: { ...base, id: 'u1', ordinal: 1, status: 'completed', started_at: day1, updated_at: day1, type: 'user_message', text: 'day 1' } }),
      ev(2, { type: 'turn_item.updated', turn_item: { ...base, id: 'a1', ordinal: 2, status: 'completed', started_at: day1, updated_at: day1, type: 'assistant_message', message_id: 'm1', text: 'reply 1', streaming: false } }),
      ev(3, { type: 'turn_item.updated', turn_item: { ...base, id: 'u2', ordinal: 3, status: 'completed', started_at: day2, updated_at: day2, type: 'user_message', text: 'day 2' } }),
      ev(4, { type: 'turn_item.updated', turn_item: { ...base, id: 'a2', ordinal: 4, status: 'running', started_at: day2, updated_at: day2, type: 'assistant_message', message_id: 'm2', text: 'stream 1', streaming: true } }),
    ],
    p,
  );
  const r1 = timelineRows(p.items, p.turns);
  assert.equal(r1.filter((r) => r.kind === 'day').length, 2);
  p = fold(
    [ev(5, { type: 'turn_item.updated', turn_item: { ...base, id: 'a2', ordinal: 4, status: 'running', started_at: day2, updated_at: day2, type: 'assistant_message', message_id: 'm2', text: 'stream 2', streaming: true } })],
    p,
  );
  const r2 = timelineRows(p.items, p.turns);
  assert.equal(r2.length, r1.length);
  for (let i = 0; i < r1.length - 1; i++) assert.equal(r2[i], r1[i]);
  // Updating an invisible subagent child item returns the exact same finalRows array.
  p = fold(
    [ev(6, { type: 'turn_item.updated', turn_item: { ...base, id: 'sub1', parent_item_id: 'card1', ordinal: 5, status: 'running', started_at: day2, updated_at: day2, type: 'command_execution', input: 'ls' } })],
    p,
  );
  const r3 = timelineRows(p.items, p.turns);
  assert.equal(r3, r2);
});

test('incremental timelineRows retains approval attached across an assistant checkpoint', () => {
  const approvalItem: TurnItem = {
    ...base,
    id: 'ap-cross',
    ordinal: 1,
    status: 'completed',
    type: 'approval_request',
    request_id: 'req-cross',
    request_kind: 'command',
    prompt: 'Run rm?',
    reason: undefined,
    tool_item_id: 'cmd-cross',
    options: [],
  };
  const midMsg: TurnItem = {
    ...base,
    id: 'msg-mid',
    ordinal: 2,
    status: 'completed',
    type: 'assistant_message',
    message_id: 'm-mid',
    text: 'Running command…',
    streaming: false,
  };
  const runningCmd: TurnItem = {
    ...base,
    id: 'cmd-cross',
    ordinal: 3,
    status: 'running',
    type: 'command_execution',
    input: 'ls',
  };
  const doneCmd: TurnItem = { ...runningCmd, status: 'completed', completed_at: TS };

  let p = fold([
    ev(1, { type: 'turn_item.updated', turn_item: approvalItem }),
    ev(2, { type: 'turn_item.updated', turn_item: midMsg }),
    ev(3, { type: 'turn_item.updated', turn_item: runningCmd }),
  ]);
  const r1 = timelineRows(p.items, p.turns);
  const w1 = r1.find((r) => r.kind === 'work');
  assert.ok(w1 && w1.kind === 'work');
  assert.equal(w1.parts[0].kind === 'item' && w1.parts[0].entry.approval?.id, 'ap-cross');

  // Update the tool after the assistant checkpoint: incremental rebuild MUST retain the approval.
  p = fold([ev(4, { type: 'turn_item.updated', turn_item: doneCmd })], p);
  const r2 = timelineRows(p.items, p.turns);
  const fresh = timelineRows([...p.items], p.turns);
  const w2 = r2.find((r) => r.kind === 'work');
  assert.ok(w2 && w2.kind === 'work');
  assert.equal(w2.parts[0].kind === 'item' && w2.parts[0].entry.approval?.id, 'ap-cross');
  assert.equal(w2.parts[0].kind === 'item' && w2.parts[0].entry.item.status, 'completed');
  assert.deepEqual(r2, fresh, 'incremental build must match full rebuild');
});
