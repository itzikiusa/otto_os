import { test } from 'node:test';
import assert from 'node:assert/strict';
import { availableModules, goToEntries } from '../src/lib/sidebar.ts';
import { fuzzyMatch, rankCommands, type FrecencyMap, type Rankable } from '../src/lib/commandSearch.ts';

const now = 1_800_000_000_000;

test('the bounded command list equals a full stable sort across batch boundaries', () => {
  const titles = ['Go to Git', 'Open git', 'Go to Settings', 'Focus Session', 'İçerik', 'Open 🚀', 'סקירה'];
  const commands: Rankable[] = Array.from({ length: 353 }, (_, i) => ({
    id: 'item-' + (i % 200), title: titles[i % titles.length],
    keywords: i % 3 ? 'workspace git history' : undefined,
    group: i % 4 ? 'Git' : 'Navigate',
  }));
  const usage: FrecencyMap = {};
  for (let i = 0; i < commands.length; i += 7) {
    usage[commands[i].id] = { count: i % 11, lastUsed: now - i * 86_400_000 };
  }
  for (const term of ['  ', 'git', 'go to', 'gs', 'git h', 'F', 'wsg', 'İç', '🚀', 'ה', 'absent']) {
    // Infinite limit skips all intermediate truncations.
    const all = rankCommands(commands, term, usage, now, Infinity);
    for (const k of [0, 1, 2, 8, 14, 25, 125, 353, 2.5, -2]) {
      const actual = rankCommands(commands, term, usage, now, k);
      assert.deepEqual(actual, all.slice(0, k));
      actual.forEach((row, i) => assert.equal(row.cmd, all[i].cmd));
    }
  }
});

test('a late command can outrank ties, then change its title, group and keywords', () => {
  const commands = Array.from({ length: 400 }, (_, i) => ({
    id: 'item-' + i, title: 'Go to Git', group: 'Navigate', keywords: 'inspector',
  }));
  const last = commands.at(-1)!;
  const usage = { [last.id]: { count: 5, lastUsed: now } };
  const results = rankCommands(commands, 'git', usage, now, 2);
  assert.equal(results[0].cmd, last);
  assert.equal(results[1].cmd, commands[0]);
  assert.deepEqual(results[0].indices, [6, 7, 8]);
  Object.assign(last, { title: 'Session', group: 'Agent', keywords: 'quartz' });
  assert.equal(rankCommands(commands, 'git', usage, now, 1)[0].cmd, commands[0]);
  const match = rankCommands(commands, 'snquartz', usage, now, 1);
  assert.equal(match[0].cmd, last);
  assert.deepEqual(match[0].indices, [0, 6]);
  assert.equal(rankCommands(commands, 'agent', usage, now, 1)[0].cmd, last);
});

test('the final character precheck accepts exact endings and scattered matches', () => {
  assert.deepEqual(fuzzyMatch('git', 'Git')?.indices, [0, 1, 2]);
  assert.deepEqual(fuzzyMatch('aba', 'a b a')?.indices, [0, 2, 4]);
  assert.deepEqual(fuzzyMatch('🚀', 'Open 🚀')?.indices, [5, 6]);
  assert.equal(fuzzyMatch('aba', 'ab'), null);
  assert.equal(fuzzyMatch('catalogZ', 'catalog-001'), null);
});

test('every available destination stays searchable behind a large prefix of other commands', () => {
  const initial = Array.from({ length: 3000 }, (_, i) => ({
    id: 'repo-' + i, title: 'Open repository catalog-' + i, group: 'Git',
  }));
  const denied = 'core.go-agents';
  const usage = { [denied]: { count: 12, lastUsed: now } };
  for (const allowed of [true, false]) {
    const modules = availableModules(() => allowed, [{ id: 'plugin/demo', icon: 'box', label: 'Demo' }]);
    const nav = goToEntries(modules).map(item => ({ ...item, group: 'Navigate' }));
    const commands = [...initial, ...nav];
    for (const item of nav) {
      const result = rankCommands(commands, item.title, usage, now, 8);
      assert.ok(result.some(r => r.cmd === item), item.title);
    }
    for (const query of ['', 'go', 'go to agents']) {
      const result = rankCommands(commands, query, usage, now, 8);
      assert.equal(result.some(r => r.cmd.id === denied), allowed);
    }
  }
});
