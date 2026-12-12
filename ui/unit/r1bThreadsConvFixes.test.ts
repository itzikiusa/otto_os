import { test } from 'node:test';
import assert from 'node:assert/strict';
import { register } from 'node:module';
import {
  applyEvents,
  emptyProjection,
  getItemsFileChangeRev,
  isStreamingMessageOverlay,
  mergeHistoryPage,
  trimProjectionToTail,
} from '../src/modules/threads/runtime/projection.ts';
import { renderWindowRange, timelineRowKey } from '../src/modules/threads/runtime/follow.ts';
import { streamingBlocksRenderer } from '../src/modules/agents/conversation/streamingMd.ts';
import { loadSource } from './sourceHarness.ts';
import * as transcriptTrim from '../src/lib/stores/transcriptTrim.ts';
import { TranscriptLifecycle } from '../src/lib/stores/transcriptLifecycle.ts';
import * as paneHeader from '../src/lib/paneHeader.ts';
import type { RuntimeEvent, TurnItem } from '../src/lib/api/types';

const tsHook =
  'export async function resolve(s, c, n) {' +
  "  if (/^\\.{1,2}\\//.test(s) && !/\\.[a-z]+$/i.test(s)) { try { return await n(s + '.ts', c); } catch {} }" +
  '  return n(s, c);' +
  '}';
register('data:text/javascript,' + encodeURIComponent(tsHook));
const { turnChangesByTurn } = await import('../src/modules/threads/runtime/turnChanges.ts');
const { evictSharedAgentTasks, sharedAgentTasks } = await import('../src/modules/threads/runtime/agentTasks.ts');

const TS = '2026-12-03T18:00:00Z';
const baseItem = { turn_id: 't1', status: 'completed' as const, title: null, started_at: TS, completed_at: TS, updated_at: TS };

test('streamingMd.parts returns plain open code fence without HTML escaping', () => {
  const renderer = streamingBlocksRenderer((md) => `<p>${md}</p>`);
  const md = `${'Intro paragraph that settles cleanly. '.repeat(12)}\n\n\`\`\`ts\nconst ok = a < b && c > d;\n`;
  const res = renderer.parts(md);
  assert.equal(res.blocks.length, 1);
  assert.deepEqual(res.openFence, { lang: 'ts', code: 'const ok = a < b && c > d;\n' });
});

test('getItemsFileChangeRev stays stable on prose updates and turnChangesByTurn skips refiltering', () => {
  let p = emptyProjection();
  const fc: TurnItem = {
    ...baseItem,
    id: 'fc1',
    ordinal: 1,
    type: 'file_change',
    file_name: '/repo/a.ts',
    old_str: 'a',
    new_str: 'b',
  };
  const msg1: TurnItem = {
    ...baseItem,
    id: 'a1',
    ordinal: 2,
    status: 'running',
    completed_at: null,
    type: 'assistant_message',
    message_id: 'm1',
    text: 'hello',
    streaming: true,
  };
  p = applyEvents(p, [
    { session_id: 's1', sequence: 1, ts: TS, type: 'turn_item.updated', turn_item: fc },
    { session_id: 's1', sequence: 2, ts: TS, type: 'turn_item.updated', turn_item: msg1 },
  ]).projection;
  const revBefore = getItemsFileChangeRev(p.items);
  const firstMap = turnChangesByTurn(p.items, '/repo');
  assert.equal(firstMap.get('t1')?.length, 1);

  const msg2: TurnItem = { ...msg1, text: 'hello world' };
  const nextEv: RuntimeEvent = { session_id: 's1', sequence: 3, ts: TS, type: 'turn_item.updated', turn_item: msg2 };
  assert.equal(isStreamingMessageOverlay(p, nextEv, p.lastSequence), true);
  p = applyEvents(p, [nextEv]).projection;
  assert.equal(getItemsFileChangeRev(p.items), revBefore);
  assert.equal(turnChangesByTurn(p.items, '/repo'), firstMap);
});

test('renderWindowRange preserves anchor while bounding mounted window size', () => {
  const rows = Array.from({ length: 500 }, (_, i) => ({ kind: 'message', item: { id: `m-${i}` } }));
  const range = renderWindowRange(rows, 200, 'm-100', timelineRowKey, 200);
  assert.equal(range.start, 100);
  assert.equal(range.end, 300);
});

test('mergeHistoryPage preserves ordinal order and trimProjectionToTail caps active history with cursor', () => {
  let p = emptyProjection();
  const turns = Array.from({ length: 10 }, (_, i) => ({
    id: `t-${i + 10}`,
    ordinal: i + 10,
    status: 'completed' as const,
    started_at: TS,
    completed_at: TS,
  }));
  const items: TurnItem[] = turns.map((t, i) => ({
    ...baseItem,
    id: `m-${i + 10}`,
    turn_id: t.id,
    ordinal: t.ordinal,
    type: 'user_message',
    text: `msg ${t.ordinal}`,
  }));
  p = mergeHistoryPage(p, {
    provider_session: null,
    provider_thread: null,
    turns,
    turn_items: items,
    runtime_requests: [],
    plans: [],
    has_older: true,
    oldest_turn_ordinal: 10,
    older_turns: 9,
  });
  const trimmed = trimProjectionToTail(p, 4);
  assert.equal(trimmed.turns.length, 4);
  assert.equal(trimmed.turns[0].ordinal, 16);
  assert.equal(trimmed.hasOlder, true);
  assert.equal(trimmed.oldestTurnOrdinal, 16);
  assert.equal(trimmed.olderTurns, 15);
});

test('evictSharedAgentTasks drops cached task memo without throwing', () => {
  const res = sharedAgentTasks('thread-evict', [], []);
  assert.deepEqual(res, { running: [], finished: [] });
  evictSharedAgentTasks('thread-evict');
});

test('transcript.setDraft debounces sessionStorage writes and flushes on demand / identity change', () => {
  const writes: string[] = [];
  const storage = new Map<string, string>();
  const mockStorage = {
    getItem: (k: string) => storage.get(k) ?? null,
    setItem: (k: string, v: string) => { writes.push(`${k}=${v}`); storage.set(k, v); },
    removeItem: (k: string) => { storage.delete(k); },
  };
  const { transcript } = loadSource(new URL('../src/lib/stores/transcript.svelte.ts', import.meta.url), {
    './transcriptLifecycle': { TranscriptLifecycle },
    './transcriptTrim': transcriptTrim,
    '../paneHeader': paneHeader,
    '../win': { winKey: (k: string) => k },
    '../api/client': { api: {} },
    '../loadError': { loadErrorText: (e: unknown) => String(e) },
  }, { sessionStorage: mockStorage, localStorage: mockStorage });
  transcript.setDraft('s1', 'a');
  transcript.setDraft('s1', 'ab');
  transcript.setDraft('s1', 'abc');
  assert.equal(transcript.draft('s1'), 'abc');
  assert.equal(writes.length, 0, 'keystrokes should not synchronously hammer sessionStorage');
  transcript.flushDrafts();
  assert.equal(writes.length, 1);
  assert.ok(writes[0].endsWith('=abc'));
});

test('runComposerSlashIntent gates /plan prompt delivery on applyModeChange returning true', async () => {
  const { runComposerSlashIntent } = loadSource(new URL('../src/modules/agents/conversation/composerSlash.ts', import.meta.url), {
    '../../../lib/providerModels': { formatEffortLabel: () => '', formatInteractionModeLabel: () => '', formatModelLabel: () => '' },
    '../../../lib/stores/auth.svelte': { auth: { meta: null } },
    '../../../lib/stores/transcript.svelte': { transcript: {} },
    '../../../lib/stores/workspace.svelte': { ws: {} },
    '../../../lib/toast.svelte': { toasts: { info() {}, error() {} } },
    '../../../lib/toastError': { toastError() {} },
    './api': { interruptAgent: async () => {}, steerAgent: async () => {}, uploadInboxImage: async () => '' },
  });
  let sent = 0;
  const host = (modeOk: boolean) => ({
    openModelPicker() {},
    openEffortPicker() {},
    openModePicker() {},
    applyModelChange: async () => true,
    applyEffortChange: async () => true,
    applyModeChange: async () => modeOk,
    toggleStatusCard() {},
    sendPrompt: async () => { sent += 1; return true; },
    restoreFocus() {},
  });
  const okFail = await runComposerSlashIntent({ kind: 'set-mode', mode: 'plan', prompt: 'investigate bug' }, host(false));
  assert.equal(okFail, false);
  assert.equal(sent, 0, 'prompt must NOT send if mode change failed');
  const okPass = await runComposerSlashIntent({ kind: 'set-mode', mode: 'plan', prompt: 'investigate bug' }, host(true));
  assert.equal(okPass, true);
  assert.equal(sent, 1);
});

test('isPlanToggleKey preserves Shift+Tab and toggles on Ctrl+Shift+P', () => {
  const { isPlanToggleKey } = loadSource(new URL('../src/modules/threads/runtime/runtimeComposer.ts', import.meta.url), {
    '../../../lib/toastError': { toastError: () => {} },
    '../../../lib/telemetry': { startMeasurement: () => null },
    './hostCommands': { runHostSlash: () => false },
    './timeline': { errorText: (s: string) => s },
    '../../../lib/stores/runtimeDrafts.svelte': { runtimeDrafts: {} },
  });
  assert.equal(isPlanToggleKey({ key: 'Tab', shiftKey: true, ctrlKey: false, metaKey: false, altKey: false }), false);
  assert.equal(isPlanToggleKey({ key: 'P', code: 'KeyP', shiftKey: true, ctrlKey: true, metaKey: false, altKey: false }), true);
});

test('a terminal model change clears an incompatible effort in the same restart request', async () => {
  const changes: unknown[] = [];
  const { patchComposerModel } = loadSource(new URL('../src/modules/agents/conversation/composerSlash.ts', import.meta.url), {
    '../../../lib/providerModels': { formatModelLabel: (_p: string, m: string) => m },
    '../../../lib/stores/auth.svelte': { auth: { meta: null } },
    '../../../lib/stores/transcript.svelte': { transcript: {} },
    '../../../lib/stores/workspace.svelte': { ws: { updateSessionConfig: async (_id: string, change: unknown) => changes.push(change) } },
    '../../../lib/toast.svelte': { toasts: {} },
    '../../../lib/toastError': { toastError() {} },
    './api': {},
  });
  assert.equal(await patchComposerModel('s', 'codex', 'sol', true), true);
  assert.deepEqual(structuredClone(changes), [{ model: 'sol', effort: null }]);
});
