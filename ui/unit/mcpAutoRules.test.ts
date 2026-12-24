import { test } from 'node:test';
import assert from 'node:assert/strict';
import { loadSource } from './sourceHarness.ts';

/** `saveGlobalRule` with each confirm answered in turn. */
async function turnOn(irreversible: boolean, answers: boolean[]) {
  const asked: string[] = [];
  const created: unknown[] = [];
  const { saveGlobalRule } = loadSource(new URL('../src/modules/mcp/autoRules.ts', import.meta.url), {
    '../../lib/confirm.svelte': { confirmer: { ask: async (text: string) => { asked.push(text); return answers.shift() ?? false; } } },
    '../../lib/toastError': { toastError: () => assert.fail('no save failed') },
    './cp-api': { mcpCpExtraApi: { createAutoApprove: async (body: unknown) => { created.push(body); } } },
  });
  const saved = await saveGlobalRule({ kind: 'tool', target: 'otto.merge_pr', rule: undefined, on: true, what: 'otto.merge_pr', irreversible }, async () => {});
  return { asked, created: created.length, saved };
}

test('running a tool without asking everywhere is confirmed by name and reach', async () => {
  const cancelled = await turnOn(false, [false]);
  assert.deepEqual([cancelled.asked.length, cancelled.created, cancelled.saved], [1, 0, false]);
  const { asked, created, saved } = await turnOn(false, [true]);
  assert.deepEqual([asked.length, created, saved], [1, 1, true]);
  assert.match(asked[0], /otto\.merge_pr in all workspaces/);
});

test('an irreversible tool is confirmed twice, each time by name and reach', async () => {
  const half = await turnOn(true, [true, false]);
  assert.deepEqual([half.asked.length, half.created, half.saved], [2, 0, false], 'the first yes alone saves nothing');
  const { asked, created } = await turnOn(true, [true, true]);
  assert.deepEqual([asked.length, created], [2, 1]);
  for (const text of asked) {
    assert.match(text, /otto\.merge_pr/);
    assert.match(text, /all workspaces/);
  }
});
