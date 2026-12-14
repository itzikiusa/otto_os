// SEC17-216: the Security page keeps the picked saved report across a reload,
// per user + workspace + project, and stores nothing but that report's ID.
import assert from 'node:assert/strict';
import { test } from 'node:test';
import type { SecurityScanSummary } from '../src/lib/api/types/ide-security.ts';
import { loadSource } from './sourceHarness.ts';

const source = (name: string) => new URL('../src/modules/ide/security/' + name, import.meta.url);

function fixture() {
  const storage = new Map<string, string>();
  const localStorage = {
    getItem: (key: string) => storage.get(key) ?? null,
    setItem: (key: string, value: string) => { storage.set(key, String(value)); },
    removeItem: (key: string) => { storage.delete(key); },
  };
  const data = loadSource(source('projectSecurityData.ts'), { '../../../lib/api/client': { api: {} } }, { localStorage }, { relative: true });
  const memory = loadSource(source('selectedReportMemory.ts'), {}, { localStorage }, { relative: true });
  return { storage, data, memory };
}

const scan = (id: string, created_at: string): SecurityScanSummary => ({
  id, status: 'completed', created_at, started_at: null, finished_at: created_at, engine: null, metrics: null,
  error: null, count: 0, trigger: 'manual', skipped: [], engines: [],
});
// Newest first, as the overview returns them.
const history = [scan('done-0', '2026-12-03T00:00:00Z'), scan('done-1', '2026-12-02T00:00:00Z'), scan('partial-2', '2026-12-01T00:00:00Z')];
const scope = { user: 'u1', workspace: 'w1', project: 'p1' };

test('a picked report is restored after a reload only for the same user, workspace and project', () => {
  const { data } = fixture();
  assert.equal(data.chooseReport(history, 'partial-2', 'done-0', scope)?.id, 'partial-2');
  // Reload: nothing in view, so the remembered pick opens.
  assert.equal(data.chooseReport(history, undefined, '', scope)?.id, 'partial-2');
  for (const other of [
    { ...scope, user: 'u2' }, { ...scope, workspace: 'w2' }, { ...scope, project: 'p2' },
    { ...scope, user: null }, { ...scope, workspace: undefined }, { ...scope, project: '' },
  ]) {
    assert.equal(data.chooseReport(history, undefined, '', other)?.id, 'done-0', JSON.stringify(other));
  }
  // A pick in another scope does not move this one.
  data.chooseReport(history, 'done-1', '', { ...scope, project: 'p2' });
  assert.equal(data.chooseReport(history, undefined, '', scope)?.id, 'partial-2');
  assert.equal(data.chooseReport(history, undefined, '', { ...scope, project: 'p2' })?.id, 'done-1');
});

test('a report that is no longer in the history falls back to the newest and clears the stored pick', () => {
  const { data, memory, storage } = fixture();
  data.chooseReport(history, 'partial-2', '', scope);
  const key = memory.selectedReportKey(scope);
  assert.equal(storage.get(key), 'partial-2');
  const pruned = history.filter((item) => item.id !== 'partial-2');
  assert.equal(data.chooseReport(pruned, undefined, '', scope)?.id, 'done-0');
  assert.equal(storage.has(key), false);
  // The report coming back later does not revive the cleared pick.
  assert.equal(data.chooseReport(history, undefined, '', scope)?.id, 'done-0');
  // An unreadable stored value is dropped the same way.
  storage.set(key, ' ');
  assert.equal(data.chooseReport(history, undefined, '', scope)?.id, 'done-0');
  assert.equal(storage.has(key), false);
  // An empty history opens nothing and keeps nothing.
  data.chooseReport(history, 'done-1', '', scope);
  assert.equal(data.chooseReport([], undefined, '', scope), undefined);
  assert.equal(storage.has(key), false);
});

test('only the picked report ID is stored, and an automatic choice is never remembered', () => {
  const { data, memory, storage } = fixture();
  // First open and polls: newest by default, nothing written.
  assert.equal(data.chooseReport(history, undefined, '', scope)?.id, 'done-0');
  assert.equal(data.chooseReport(history, undefined, 'done-0', scope)?.id, 'done-0');
  assert.equal(storage.size, 0);
  // An ID the history does not have is not remembered either.
  assert.equal(data.chooseReport(history, 'missing-9', '', scope)?.id, 'done-0');
  assert.equal(storage.size, 0);
  data.chooseReport(history, 'done-1', 'done-0', scope);
  assert.deepEqual([...storage.entries()], [[memory.selectedReportKey(scope), 'done-1']]);
  // The key names the scope; the value is the bare ID, not JSON or a report.
  assert.equal(memory.selectedReportKey(scope), 'otto.security.selectedReport.v1.["u1","w1","p1"]');
  assert.equal(memory.readSelectedReport(scope), 'done-1');
  // The person's in-memory selection wins over the stored one within a session.
  assert.equal(data.chooseReport(history, undefined, 'partial-2', scope)?.id, 'partial-2');
  memory.rememberSelectedReport(scope, '');
  assert.equal(storage.size, 0);
});
