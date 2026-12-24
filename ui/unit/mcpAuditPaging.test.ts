import { test } from 'node:test';
import assert from 'node:assert/strict';
import { componentFunctions } from './componentFunctions.ts';

// MCP → Audit: the tool box applies on Enter / Apply. Load more must page the
// filters of the rows on screen, not a tool name typed but not yet applied.

test('Load more pages the applied filters, not the half-typed tool box', async () => {
  const calls: Record<string, unknown>[] = [];
  const s = componentFunctions(
    new URL('../src/modules/mcp/AuditTab.svelte', import.meta.url),
    ['query', 'load', 'loadMore'],
    {
      PAGE: 200, generation: 0, nextOffset: 0, hasMore: false, loading: false, loadingMore: false,
      moreError: null, loadError: null, rows: [], seenIds: new Set<string>(),
      applied: { server: '', tool: '', decision: '' }, filtered: false,
      fServer: 'srv', fTool: ' fs.read ', fDecision: 'denied', fRule: 'rule-one',
      loadErrorText: (e: Error) => e.message,
      mcpCpApi: {
        cpAudit: async (q: Record<string, unknown>) => {
          calls.push(q);
          return { rows: [{ id: calls.length }], next_offset: 200 * calls.length, has_more: true };
        },
      },
    },
  );
  await s.load();
  s.fTool = 'shell.ex'; // typed, not applied
  s.fDecision = '';
  s.fRule = 'rule-two';
  await s.loadMore();
  assert.deepEqual(calls.map((c) => c.rule_id), ['rule-one', 'rule-one']);
  assert.deepEqual(calls.map((c) => [c.server_id, c.tool, c.decision, c.offset]), [
    ['srv', 'fs.read', 'denied', 0],
    ['srv', 'fs.read', 'denied', 200],
  ]);
  assert.equal(s.rows.length, 2);
  assert.equal(s.filtered, true);
});

test('a filter change during Load more does not leave Load more stuck', async () => {
  // The first Load more hangs until released; a reload lands meanwhile.
  let release: (v: unknown) => void = () => {};
  let n = 0;
  const s = componentFunctions(
    new URL('../src/modules/mcp/AuditTab.svelte', import.meta.url),
    ['query', 'load', 'loadMore'],
    {
      PAGE: 200, generation: 0, nextOffset: 0, hasMore: false, loading: false, loadingMore: false,
      moreError: null, loadError: null, rows: [], seenIds: new Set<string>(),
      applied: { server: '', tool: '', decision: '' }, filtered: false,
      fServer: '', fTool: '', fDecision: '', fRule: '',
      loadErrorText: (e: Error) => e.message,
      mcpCpApi: {
        cpAudit: (q: Record<string, unknown>) => {
          n++;
          if (q.offset === 200 && n === 2) return new Promise((r) => { release = r; });
          return Promise.resolve({ rows: [{ id: n }], next_offset: 200, has_more: true });
        },
      },
    },
  );
  await s.load();
  const pending = s.loadMore();
  assert.equal(s.loadingMore, true);
  s.fServer = 'other';
  await s.load(); // the filters changed mid-page
  release({ rows: [{ id: 99 }], next_offset: 400, has_more: false });
  await pending;
  assert.equal(s.loadingMore, false, 'Load more is usable again');
  assert.ok(!s.rows.some((r: { id: number }) => r.id === 99), 'the stale page is dropped');
});

test('approvalTriageAction ignores key repeats and unrelated queue controls when activeCardId is provided', async () => {
  const { approvalTriageAction } = await import('../src/modules/mcp/approvalKeys.ts');
  const pending = ['p1', 'p2'];
  assert.equal(approvalTriageAction({ key: 'a', repeat: true }, pending, 'p1', { activeCardId: 'p1' }), null);
  assert.equal(approvalTriageAction({ key: 'd', repeat: true }, pending, 'p1', { activeCardId: 'p1' }), null);
  assert.equal(approvalTriageAction({ key: 'a' }, pending, 'p1', { activeCardId: null }), null);
  assert.equal(approvalTriageAction({ key: 'd' }, pending, 'p1', { activeCardId: 'decided-1' }), null);
  assert.deepEqual(approvalTriageAction({ key: 'a' }, pending, 'p1', { activeCardId: 'p2' }), { kind: 'approve', id: 'p2' });
});

test('A and D reach only the card that has the keyboard focus, also after a link to a request that is gone', async () => {
  const { approvalTriageAction } = await import('../src/modules/mcp/approvalKeys.ts');
  const press = (key: string, activeElement: object, inQueue = true) => {
    const decided: [string, boolean][] = [];
    const tab = componentFunctions(new URL('../src/modules/mcp/ApprovalsTab.svelte', import.meta.url), ['onTriageKey'], {
      approvalTriageAction, queueEl: { contains: () => inQueue }, document: { activeElement },
      // The link named a request that is gone: the queue holds two others and marks the first.
      approvals: [{ id: 'newer' }, { id: 'other' }], pendingIds: ['newer', 'other'], focusedId: 'newer',
      allowFor: null, busy: {}, canDecide: () => true,
      decide: (row: { id: string }, approved: boolean) => decided.push([row.id, approved]),
    });
    tab.onTriageKey({ key, target: activeElement, preventDefault() {} });
    return decided;
  };
  const outside = { closest: () => null };
  const card = (id: string) => ({ closest: (selector: string) => (selector === '[data-approval-id]' ? { dataset: { approvalId: id } } : null) });
  for (const key of ['a', 'd']) {
    assert.deepEqual(press(key, outside, false), [], 'focus stayed outside the queue');
    assert.deepEqual(press(key, outside), [], 'on the queue or its toolbar, not on a card');
    assert.deepEqual(press(key, card('gone')), [], 'on a card that no longer waits');
    assert.deepEqual(press(key, card('other')), [['other', key === 'a']], 'its own card, not the marked one');
  }
});

test('an in-flight tool stats read cannot overwrite a newer MCP refresh', async () => {
  const { deferred } = await import('./sourceHarness.ts');
  for (const outcome of ['success', 'failure']) {
    const slow = deferred<unknown>();
    let calls = 0;
    const view = componentFunctions(new URL('../src/modules/mcp/StatsTab.svelte', import.meta.url), ['load'], {
      generation: 0, stats: [], loading: false, loadError: null,
      mcpCpApi: { cpStats: () => ++calls === 1 ? slow.promise : Promise.resolve([{ calls: 2 }]) },
      loadErrorText: (e: Error) => e.message,
    });
    const older = view.load();
    await view.load();
    if (outcome === 'success') slow.resolve([{ calls: 1 }]);
    else slow.reject(Error('old read failed'));
    await older;
    assert.equal(view.stats[0].calls, 2);
    assert.equal(view.loadError, null);
    assert.equal(view.loading, false);
  }
});
