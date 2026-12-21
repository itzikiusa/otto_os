import { test } from 'node:test';
import assert from 'node:assert/strict';
import { componentFunctions } from './componentFunctions.ts';
import { loadSource } from './sourceHarness.ts';
import { hexRows } from '../src/modules/ide/debug/ideMemoryModel.ts';
import { parseRule } from '../src/modules/workflows/editor/conditionRule.ts';
import { buildTriggerSpec, defaultTriggerForm } from '../src/modules/workflows/triggerForm.ts';

function deferred<T>() {
  let resolve!: (v: T) => void;
  let reject!: (e: unknown) => void;
  const promise = new Promise<T>((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
}

const src = (rel: string) => new URL(`../src/${rel}`, import.meta.url);

// 1. insights/InsightsPage.svelte — invalid created_at must not throw RangeError in Intl.DateTimeFormat
test('InsightsPage formatCreatedAt survives invalid timestamps instead of throwing RangeError', () => {
  const fmt = new Intl.DateTimeFormat(undefined, { dateStyle: 'medium', timeStyle: 'short' });
  const c = componentFunctions(src('modules/insights/InsightsPage.svelte'), ['formatCreatedAt'], {
    INSIGHTS_TIME_FMT: fmt,
  });
  assert.equal(c.formatCreatedAt('not-a-date'), 'not-a-date');
  assert.equal(c.formatCreatedAt(''), '');
  const valid = c.formatCreatedAt('2026-06-15T12:30:00Z');
  assert.ok(typeof valid === 'string' && valid.length > 0 && valid !== '2026-06-15T12:30:00Z');
});

// 2. mcp/ApprovalsTab.svelte & mcp/StatsTab.svelte — invalid timestamps must not crash Intl formatter
test('MCP ApprovalsTab and StatsTab time formatters survive invalid timestamps', () => {
  const fmt = new Intl.DateTimeFormat(undefined, { dateStyle: 'medium', timeStyle: 'short' });
  const appr = componentFunctions(src('modules/mcp/ApprovalsTab.svelte'), ['formatApprTime'], {
    APPR_TIME_FMT: fmt,
  });
  assert.equal(appr.formatApprTime('bad-ts'), 'bad-ts');
  assert.ok(appr.formatApprTime('2026-06-15T12:30:00Z').length > 0);

  const stats = componentFunctions(src('modules/mcp/StatsTab.svelte'), ['formatStatsTime'], {
    STATS_TIME_FMT: fmt,
  });
  assert.equal(stats.formatStatsTime(null), '—');
  assert.equal(stats.formatStatsTime('bad-ts'), 'bad-ts');
  assert.ok(stats.formatStatsTime('2026-06-15T12:30:00Z').length > 0);
});

// 3. panels/ActivityPanel.svelte — invalid timestamps must not crash Intl formatter
test('ActivityPanel formatActivityTime survives invalid timestamps', () => {
  const fmt = new Intl.DateTimeFormat(undefined, { hour: '2-digit', minute: '2-digit', second: '2-digit' });
  const c = componentFunctions(src('modules/panels/ActivityPanel.svelte'), ['formatActivityTime'], {
    ACTIVITY_TIME_FMT: fmt,
  });
  assert.equal(c.formatActivityTime('not-a-date'), 'not-a-date');
  assert.ok(c.formatActivityTime('2026-06-15T12:30:00Z').length > 0);
});

// 4. threads/threadMeta.svelte.ts — invalid or out-of-range ended timestamp must not throw RangeError in writeSeen
test('ThreadMeta writeSeen survives invalid or extreme ended timestamps without throwing RangeError', async () => {
  const patches: Array<{ id: string; body: { meta?: { thread_seen_at?: string } } }> = [];
  const callbacks: Array<() => void> = [];
  const threads: Record<string, { id: string; created_by: string; status: string; updated_at: string; meta: Record<string, unknown> }> = {
    s1: { id: 's1', created_by: 'u1', status: 'idle', updated_at: 'not-a-timestamp', meta: {} },
    s2: { id: 's2', created_by: 'u1', status: 'idle', updated_at: '+275760-09-13T00:00:00.000Z', meta: {} },
  };
  const mod = loadSource(src('modules/threads/threadMeta.svelte.ts'), {
    '../../lib/api/client': {
      api: {
        patch: async (url: string, body: { meta?: { thread_seen_at?: string } }) => {
          patches.push({ id: url, body });
          return { meta: body.meta };
        },
      },
    },
    '../../lib/stores/auth.svelte': { auth: { me: { id: 'u1' } } },
    '../../lib/stores/workspace.svelte': { ws: { getSession: () => null, otherWsSessions: [], archivedSessions: [] } },
    '../../lib/live': { onLive: () => () => {} },
    '../../lib/toastError': { toastError() {} },
    './runtime/runtimeThreads.svelte': {
      runtimeThreads: {
        get: (id: string) => threads[id] ?? null,
        removed: () => false,
        patchMeta() {},
      },
    },
    './threadInbox': { migrationPatches: () => [], unseen: () => true },
  }, {
    setTimeout: (fn: () => void) => {
      callbacks.push(fn);
      return callbacks.length;
    },
    clearTimeout: () => {},
  });
  mod.threadMeta.markSeen('s1');
  mod.threadMeta.markSeen('s2');
  assert.equal(callbacks.length, 2);
  assert.doesNotThrow(() => {
    for (const fn of callbacks) fn();
  });
  await Promise.resolve();
  assert.equal(patches.length, 2);
  for (const p of patches) {
    const seen = p.body.meta?.thread_seen_at;
    assert.ok(typeof seen === 'string' && !Number.isNaN(Date.parse(seen)));
  }
});

// 5. ide/debug/ideMemoryModel.ts — invalid base64, non-numeric address, or huge unreadable count must not crash
test('ideMemoryModel hexRows handles malformed base64, invalid address, and extreme unreadable count safely', () => {
  assert.deepEqual(hexRows('0x1000', '%%%not-base64%%%', 0), []);
  const badAddr = hexRows('not-an-address', btoa('AB'), 2);
  assert.equal(badAddr.length, 1);
  assert.equal(badAddr[0].address, '0x000000000000');
  assert.deepEqual(badAddr[0].hex, ['41', '42', '??', '??']);
  assert.equal(badAddr[0].ascii, 'AB..');

  const huge = hexRows('0x10', btoa('A'), 1e12);
  assert.ok(huge.length <= Math.ceil((1 + 65_536) / 16));
  const neg = hexRows('0x10', btoa('A'), -50);
  assert.deepEqual(neg[0].hex, ['41']);
});

// 6. workflows/editor/conditionRule.ts & workflows/triggerForm.ts — malformed JSON/escapes handled gracefully
test('Workflows parseRule and buildTriggerSpec survive malformed escapes and invalid filter JSON', () => {
  assert.equal(parseRule('output.result == "\\q"'), null);
  assert.deepEqual(parseRule('output.result == "ok"'), { field: 'output.result', op: 'is', value: 'ok' });

  const form = defaultTriggerForm();
  form.kind = 'event';
  form.filter = '{ invalid json';
  assert.throws(() => buildTriggerSpec(form), /valid JSON object/i);
  form.filter = '[]';
  assert.throws(() => buildTriggerSpec(form), /JSON object/i);
  form.filter = '{"branch":"main"}';
  const spec = buildTriggerSpec(form);
  assert.deepEqual(spec.filter_json, { branch: 'main' });
});

// 7. plugins/PluginFrame.svelte — malformed baseUrl() must not crash resolveOrigin
test('PluginFrame resolveOrigin falls back to location.origin when baseUrl is malformed', () => {
  const c = componentFunctions(src('modules/plugins/PluginFrame.svelte'), ['resolveOrigin'], {
    location: { origin: 'http://127.0.0.1:7700' },
  });
  assert.equal(c.resolveOrigin('http://127.0.0.1:7700/api/v1'), 'http://127.0.0.1:7700');
  assert.equal(c.resolveOrigin('not a valid url ://'), 'http://127.0.0.1:7700');
});

// 8. settings/FullBackup.svelte — independent exportSeq prevents picking an import file from freezing exporting=true
test('FullBackup exportArchive stays independent from import generation and rejects re-entrancy', async () => {
  const fetchReq = deferred<{ ok: boolean; blob: () => Promise<{ text: () => Promise<string> }> }>();
  let fetchCalls = 0;
  const c = componentFunctions(src('modules/settings/FullBackup.svelte'), ['exportArchive'], {
    exporting: false,
    busy: false,
    cancel: null,
    progress: '',
    AbortController,
    exportSeq: 0,
    generation: 0,
    destroyed: false,
    error: '',
    downloaded: null,
    getToken: () => null,
    baseUrl: () => 'http://127.0.0.1:7700',
    fetch: () => {
      fetchCalls++;
      return fetchReq.promise;
    },
    msg: String,
    URL: { createObjectURL: () => 'blob:test', revokeObjectURL() {} },
    document: { createElement: () => ({ href: '', download: '', click() {} }) },
    setTimeout: () => 0,
    toasts: { success() {}, error() {} },
  });
  const p1 = c.exportArchive();
  const p2 = c.exportArchive(); // blocked while c.exporting === true
  assert.equal(fetchCalls, 1);
  // Picking an import file bumps `generation`, NOT `exportSeq`
  c.generation++;
  fetchReq.resolve({
    ok: true,
    blob: async () => ({
      text: async () => JSON.stringify({ records: { sessions: [{}] }, files: ['a.txt'], excluded: [], reconnect: [] }),
    }),
  });
  await Promise.all([p1, p2]);
  assert.equal(c.exporting, false, 'exporting must reset to false even if import generation changed mid-export');
  assert.deepEqual(JSON.parse(JSON.stringify(c.downloaded)), { records: 1, files: 1, excluded: [], reconnect: [] });
  c.downloadBlob = async () => false;
  await c.exportArchive();
  assert.equal(c.exporting, false);
  assert.equal(c.downloaded, null, 'dismissing Save must not report a new backup');
  assert.equal(c.error, '');
});

// 9. vault/{NoteView,RightPanel,GraphView,StructuredNote}.svelte — abort note creation if vault/workspace switches across confirm
test('Vault ghost-note creation handlers abort if vault or workspace switches while confirmation is open', async () => {
  const created: string[] = [];
  const makeHarness = () => {
    const ask = deferred<boolean>();
    const vault = {
      current: { id: 'v1' },
      wsId: 'ws-1',
      note: { outgoing: [] },
      switcherQuery: async () => [],
      open: async () => {},
      openFile: async () => {},
      searchTag: () => {},
      createNote: async (p: string) => { created.push(`${vault.current?.id}:${vault.wsId}:${p}`); },
    };
    const confirmer = { ask: () => ask.promise };
    return { ask, vault, confirmer };
  };

  // RightPanel
  {
    const { ask, vault, confirmer } = makeHarness();
    const c = componentFunctions(src('modules/vault/RightPanel.svelte'), ['openOrCreateOutgoing'], {
      vault,
      confirmer,
      linkPreview: { hide() {} },
      resolverFrom: () => () => null,
    });
    const p = c.openOrCreateOutgoing(null, 'NewNote');
    vault.current = { id: 'v2' };
    ask.resolve(true);
    await p;
    assert.equal(created.length, 0);
  }
  // StructuredNote
  {
    const { ask, vault, confirmer } = makeHarness();
    const c = componentFunctions(src('modules/vault/StructuredNote.svelte'), ['openOrCreate'], {
      vault,
      confirmer,
      hidePreview() {},
    });
    c.openOrCreate(null, 'StructuredTarget');
    vault.wsId = 'ws-2';
    ask.resolve(true);
    await Promise.resolve();
    await Promise.resolve();
    assert.equal(created.length, 0);
  }
  // GraphView
  {
    const { ask, vault, confirmer } = makeHarness();
    const c = componentFunctions(src('modules/vault/GraphView.svelte'), ['onListOpen'], {
      vault,
      confirmer,
      toggleGroup() {},
    });
    c.onListOpen({ index: 0, path: 'Ghost.md', title: 'Ghost', meta: '', degree: 0, isGroup: false, isGhost: true, isTag: false }, false);
    vault.current = { id: 'v2' };
    ask.resolve(true);
    await Promise.resolve();
    await Promise.resolve();
    assert.equal(created.length, 0);
  }
  // NoteView
  {
    const { ask, vault, confirmer } = makeHarness();
    const c = componentFunctions(src('modules/vault/NoteView.svelte'), ['onReadClick'], {
      vault,
      confirmer,
      readEl: null,
      passages: { remember() {} },
      scrollToHeading() {},
      HTMLInputElement: class {},
      HTMLImageElement: class {},
    });
    const fakeLink = {
      matches: () => false,
      classList: { contains: () => false },
      getAttribute: (k: string) => (k === 'data-raw' ? 'Missing' : k === 'data-unresolved' ? '1' : null),
    };
    c.onReadClick({
      target: { closest: (sel: string) => (sel.includes('internal-link') ? fakeLink : null) },
      metaKey: false,
      ctrlKey: false,
      preventDefault() {},
    });
    vault.wsId = 'ws-2';
    ask.resolve(true);
    await Promise.resolve();
    await Promise.resolve();
    assert.equal(created.length, 0);
  }
});

// 10. settings/PhoneAccess.svelte — stale loadDevices dropped after revoke & re-entrancy prevented
test('PhoneAccess drops stale loadDevices after revoke and blocks concurrent revokes', async () => {
  const devLoad = deferred<Array<{ id: string; name: string }>>();
  const ask = deferred<boolean>();
  let revokeCalls = 0;
  const c = componentFunctions(src('modules/settings/PhoneAccess.svelte'), ['loadDevices', 'revoke', 'mark'], {
    devices: [{ id: 'd1', name: 'iPhone' }, { id: 'd2', name: 'iPad' }],
    devicesSeq: 0,
    devicesLoading: false,
    devicesError: '',
    busy: new Set<string>(),
    revokingAll: false,
    destroyed: false,
    confirmer: { ask: () => ask.promise },
    phoneApi: {
      devices: () => devLoad.promise,
      revoke: async () => { revokeCalls++; },
    },
    toasts: { success() {}, error() {} },
    loadErrorText: String,
  });
  const loadP = c.loadDevices();
  const revP1 = c.revoke({ id: 'd1', name: 'iPhone' });
  const revP2 = c.revoke({ id: 'd1', name: 'iPhone' });
  ask.resolve(true);
  await Promise.all([revP1, revP2]);
  // Resolve stale loadDevices AFTER revoke — must NOT resurrect d1
  devLoad.resolve([{ id: 'd1', name: 'iPhone' }, { id: 'd2', name: 'iPad' }]);
  await loadP;
  assert.equal(revokeCalls, 1);
  assert.deepEqual(c.devices.map((d: { id: string }) => d.id), ['d2']);
});

// 11. settings/AccessGroups.svelte — removeRole snapshots targetRoleId across confirm
test('AccessGroups removeRole deletes the snapshotted preset even if roleId changes during confirm', async () => {
  const ask = deferred<boolean>();
  const deleted: string[] = [];
  const c = componentFunctions(src('modules/settings/AccessGroups.svelte'), ['removeRole', 'mutate'], {
    roleId: 'role-A',
    busy: false,
    roles: [{ id: 'role-B', name: 'B' }],
    error: '',
    destroyed: false,
    confirmer: { ask: () => ask.promise },
    accessApi: {
      deleteRole: async (id: string) => { deleted.push(id); },
      roles: async () => [{ id: 'role-B', name: 'B' }],
    },
    resourceAccess: { invalidate() {} },
    editRole() {},
    toasts: { success() {} },
    loadErrorText: String,
  });
  const p = c.removeRole();
  c.roleId = 'role-B'; // switched while confirm was open
  ask.resolve(true);
  await p;
  assert.deepEqual(deleted, ['role-A']);
});

// 12. settings/AdminSessions.svelte — encodes id in URL and blocks concurrent bulk/single mutations
test('AdminSessions encodes session id in act() URL and guards terminate/runBulk re-entrancy', async () => {
  const urls: string[] = [];
  const ask = deferred<boolean>();
  const c = componentFunctions(src('modules/settings/AdminSessions.svelte'), ['act', 'terminate', 'runBulk'], {
    busy: new Set<string>(),
    bulkBusy: false,
    selected: new Set<string>(),
    destroyed: false,
    api: { post: async (u: string) => { urls.push(u); } },
    confirmer: { ask: () => ask.promise },
    toasts: { success() {}, error() {} },
    toastError() {},
    plural: (n: number, w: string) => `${n} ${w}`,
    load: async () => {},
  });
  const p1 = c.terminate('a/b?c=1', 'Slash Session');
  const p2 = c.terminate('a/b?c=1', 'Slash Session');
  ask.resolve(true);
  await Promise.all([p1, p2]);
  assert.deepEqual(urls, ['/admin/sessions/a%2Fb%3Fc%3D1/terminate']);
});

// 13. settings/ClipboardSettings.svelte — stale load dropped after act() and turnOff blocks double confirm
test('ClipboardSettings drops stale load after turnOff and blocks concurrent turnOff calls', async () => {
  const statusLoad = deferred<{ enabled: boolean; paused: boolean; count: number; access: string; accessibility: boolean }>();
  const ask = deferred<boolean>();
  let setCalls = 0;
  const c = componentFunctions(src('modules/settings/ClipboardSettings.svelte'), ['load', 'act', 'turnOff'], {
    status: { enabled: true },
    loadSeq: 0,
    busy: false,
    loadError: '',
    actionError: '',
    destroyed: false,
    confirmer: { ask: () => ask.promise },
    clip: {
      status: () => statusLoad.promise,
      set: async () => { setCalls++; return { enabled: false }; },
    },
    loadErrorText: String,
  });
  const loadP = c.load();
  const off1 = c.turnOff();
  const off2 = c.turnOff();
  ask.resolve(true);
  await Promise.all([off1, off2]);
  statusLoad.resolve({ enabled: true, paused: false, count: 5, access: 'allowed', accessibility: true });
  await loadP;
  assert.equal(setCalls, 1);
  assert.equal(c.status?.enabled, false);
});

// 14. settings/SelfImprovementBulk.svelte — run() aborts after destroy and blocks re-entrancy
test('SelfImprovementBulk run() aborts when destroyed during confirmation', async () => {
  const ask = deferred<boolean>();
  let called = 0;
  let changed = 0;
  const c = componentFunctions(src('modules/settings/SelfImprovementBulk.svelte'), ['run'], {
    destroyed: false,
    busy: false,
    confirmer: { ask: () => ask.promise },
    toasts: { success() {} },
    toastError() {},
    bulkResultText: () => '',
    refresh: async () => {},
    onchanged: () => { changed++; },
  });
  const p = c.run('off', 'msg', { title: 't', confirmLabel: 'ok' }, async () => {
    called++;
    return {};
  });
  c.destroyed = true;
  ask.resolve(true);
  await p;
  assert.equal(called, 0);
  assert.equal(changed, 0);
});

// 15. mcp/TokensPanel.svelte — prevents double rotation of same token
test('TokensPanel rotateToken blocks concurrent double-rotation of the same token', async () => {
  const ask = deferred<boolean>();
  const rot = deferred<{ token: string; info: { id: string } }>();
  let rotateCalls = 0;
  const c = componentFunctions(src('modules/mcp/TokensPanel.svelte'), ['rotateToken', 'setTokenBusy'], {
    tokenBusy: new Set<string>(),
    revealedTokens: [],
    revealSeq: 0,
    destroyed: false,
    confirmer: { ask: () => ask.promise },
    mcpCpExtraApi: {
      rotateToken: () => {
        rotateCalls++;
        return rot.promise;
      },
    },
    toasts: { success() {} },
    toastError() {},
    loadTokens: async () => {},
  });
  const tok = { id: 'tok-1', label: 'CI', token_prefix: 'otto_', username: 'alice' };
  const p1 = c.rotateToken(tok);
  const p2 = c.rotateToken(tok);
  ask.resolve(true);
  await Promise.resolve();
  rot.resolve({ token: 'secret-1', info: { id: 'tok-1' } });
  await Promise.all([p1, p2]);
  assert.equal(rotateCalls, 1);
});

// 16. mcp/ProfilesTab.svelte — makeDefault and remove guard busy & destroy
test('ProfilesTab makeDefault and remove block overlapping calls and abort when destroyed', async () => {
  const ask = deferred<boolean>();
  let deleteCalls = 0;
  const c = componentFunctions(src('modules/mcp/ProfilesTab.svelte'), ['makeDefault', 'remove'], {
    busy: false,
    destroyed: false,
    selectedId: 'p1',
    confirmer: { ask: () => ask.promise },
    mcpCpApi: {
      cpDeleteProfile: async () => { deleteCalls++; },
      cpSetDefaultProfile: async () => {},
    },
    toasts: { success() {} },
    toastError() {},
    reload: async () => {},
    tick: async () => {},
    moreBtn: null,
  });
  const p = c.remove({ id: 'p1', name: 'DB', is_default: false });
  c.destroyed = true;
  ask.resolve(true);
  await p;
  assert.equal(deleteCalls, 0);
});

// 17. mcp/AutoApprovePanel.svelte — setEnabled restores checkbox if aborted by busy/destroy across confirm
test('AutoApprovePanel setEnabled restores checkbox and skips API when destroyed during confirm', async () => {
  const ask = deferred<boolean>();
  let updates = 0;
  const input = { checked: true };
  const c = componentFunctions(src('modules/mcp/AutoApprovePanel.svelte'), ['setEnabled', 'targetLabel', 'scopeLabel'], {
    destroyed: false,
    busy: null,
    confirmer: { ask: () => ask.promise },
    mcpCpExtraApi: { updateAutoApprove: async () => { updates++; } },
    load: async () => {},
    onchange() {},
    toastError() {},
  });
  const rule = { id: 'r1', name: 'Rule', enabled: false, target_kind: 'tool', target: 'git.push', scope: 'global' };
  const p = c.setEnabled(rule, true, input);
  c.destroyed = true;
  ask.resolve(true);
  await p;
  assert.equal(updates, 0);
  assert.equal(input.checked, false);
});

// 18. mcp/ToolsTab.svelte — changeRiskLabel aborts and restores select when server switches during confirm
test('ToolsTab changeRiskLabel restores select and skips patch if server switches during confirm', async () => {
  const ask = deferred<boolean>();
  let patches = 0;
  const selectEl = { value: 'write' };
  const c = componentFunctions(src('modules/mcp/ToolsTab.svelte'), ['changeRiskLabel', 'patchTool'], {
    selectedServerId: 'srv-1',
    busyTool: {},
    destroyed: false,
    confirmer: { ask: () => ask.promise },
    mcpCpApi: { cpPatchTool: async () => { patches++; return {}; } },
    replaceTool() {},
    toastError() {},
  });
  const tool = { id: 't1', name: 'drop_db', risk_label: 'dangerous', require_approval: true };
  const p = c.changeRiskLabel(tool, 'write', selectEl);
  c.selectedServerId = 'srv-2';
  ask.resolve(true);
  await p;
  assert.equal(patches, 0);
  assert.equal(selectEl.value, 'dangerous');
});

// 19. scheduled-tasks/ScheduledTasksPage.svelte — per-id removingIds/stoppingRunIds prevent duplicate deletes/stops
test('ScheduledTasksPage remove and stopRun prevent duplicate concurrent calls for the same id', async () => {
  const askRemove = deferred<boolean>();
  const delCall = deferred<void>();
  let removeCalls = 0;
  const removingIds = new Set<string>();
  const stoppingRunIds = new Set<string>();
  const c = componentFunctions(src('modules/scheduled-tasks/ScheduledTasksPage.svelte'), ['remove', 'stopRun'], {
    removingIds,
    stoppingRunIds,
    destroyed: false,
    expandedId: null,
    ws: { currentId: 'ws-1' },
    confirmer: { ask: () => askRemove.promise },
    scheduledTasks: {
      remove: () => { removeCalls++; return delCall.promise; },
      loadRuns: async () => {},
    },
    scheduledTasksApi: { cancelRun: async () => {} },
    focusAppContent: async () => {},
    toasts: { success() {}, info() {} },
    toastError() {},
  });
  const task = { id: 't1', name: 'Nightly', workspace_id: 'ws-1' };
  const p1 = c.remove(task);
  const p2 = c.remove(task);
  askRemove.resolve(true);
  await Promise.resolve();
  delCall.resolve();
  await Promise.all([p1, p2]);
  assert.equal(removeCalls, 1);
  assert.equal(removingIds.size, 0);
});

// 20. skills-eval/GoldenTasksView.svelte — remove aborts UI mutation if workspace switches during deleteGolden
test('GoldenTasksView remove does not mutate new workspace tasks if workspace switches mid-delete', async () => {
  const delCall = deferred<void>();
  const ws = { currentId: 'ws-1' };
  let closed = 0;
  const deletingIds = new Set<string>();
  const c = componentFunctions(src('modules/skills-eval/GoldenTasksView.svelte'), ['remove'], {
    deletingIds,
    destroyed: false,
    editingId: 'g1',
    tasks: [{ id: 'g1', name: 'Task 1', workspace_id: 'ws-1' }],
    ws,
    confirmer: { ask: async () => true },
    skillsEvalApi: { deleteGolden: () => delCall.promise },
    closeForm: () => { closed++; },
    toasts: { success() {} },
    toastError() {},
  });
  const p = c.remove({ id: 'g1', name: 'Task 1', workspace_id: 'ws-1' });
  await Promise.resolve();
  ws.currentId = 'ws-2';
  c.tasks = [{ id: 'g1', name: 'Different WS item', workspace_id: 'ws-2' }];
  delCall.resolve();
  await p;
  assert.equal(c.tasks.length, 1);
  assert.equal(closed, 0);
  assert.equal(deletingIds.size, 0);
});

// 21. usage/BudgetsEditor.svelte — confirming + destroyed prevent double confirm and post-destroy save/close
test('BudgetsEditor saveBudgets and close block overlapping confirms and abort after destroy', async () => {
  const ask = deferred<boolean>();
  let saveCalls = 0;
  let closeCalls = 0;
  const c = componentFunctions(src('modules/usage/BudgetsEditor.svelte'), ['saveBudgets', 'close'], {
    confirming: false,
    destroyed: false,
    budgetsDirty: true,
    budgetValidation: '',
    budgetCfg: { enforce: true, block_on_exceed: true, window_days: 30, workspaces: [], providers: [] },
    usage: {
      savingBudgets: false,
      budgets: { config: { enforce: false, block_on_exceed: false, window_days: 30, workspaces: [], providers: [] }, rows: [] },
      summary: null,
      saveBudgets: async () => { saveCalls++; return true; },
    },
    wsName: (id: string) => id,
    confirmer: { ask: () => ask.promise },
    onclose: () => { closeCalls++; },
  });
  const p1 = c.saveBudgets();
  const p2 = c.saveBudgets(); // blocked while c.confirming === true
  const p3 = c.close(); // blocked while c.confirming === true
  c.destroyed = true;
  ask.resolve(true);
  await Promise.all([p1, p2, p3]);
  assert.equal(saveCalls, 0);
  assert.equal(closeCalls, 0);
  assert.equal(c.confirming, false);
});

// 22. usage/UnattendedEditor.svelte — stale refresh dropped after save & concurrent save prevented
test('UnattendedEditor save prevents double confirmation and cancels in-flight refresh', async () => {
  const getReq = deferred<{ config: null; windows: []; paused_reason: null; checked_at: string; valid_until: null }>();
  const ask = deferred<boolean>();
  let putCalls = 0;
  const resetCalls: unknown[] = [];
  const c = componentFunctions(src('modules/usage/UnattendedEditor.svelte'), ['refresh', 'save'], {
    path: '/usage/budgets/unattended',
    loading: false,
    saving: false,
    confirming: false,
    loadSeq: 0,
    dirty: false,
    problem: '',
    status: 'Off',
    scope: 'scope',
    row: { label: 'Codex' },
    draft: { reserve_percent: 20, interval_minutes: 15, stop_at: '2026-06-15T10:00', renew_until: null, timezone: 'UTC' },
    loadError: '',
    saveError: '',
    destroyed: false,
    $state: { snapshot: (x: unknown) => x },
    readingText: () => 'ok',
    confirmer: { ask: () => ask.promise },
    api: {
      get: () => getReq.promise,
      put: async () => { putCalls++; return { config: null, windows: [], paused_reason: null, checked_at: '2026-06-15T10:01:00Z', valid_until: null }; },
    },
    reset: (v: unknown) => { resetCalls.push(v); },
    announce() {},
    onclose() {},
    loadErrorText: String,
  });
  const refreshP = c.refresh();
  c.loading = false;
  const s1 = c.save(true);
  const s2 = c.save(true);
  ask.resolve(true);
  await Promise.all([s1, s2]);
  getReq.resolve({ config: null, windows: [], paused_reason: null, checked_at: '2026-06-15T09:00:00Z', valid_until: null });
  await refreshP;
  assert.equal(putCalls, 1);
  assert.equal(resetCalls.length, 1);
});

// 23. loops/LoopDetail.svelte & kubernetes/ClustersOverview.svelte — confirm/test re-entrancy and id-switch navigation guards
test('LoopDetail del() blocks concurrent delete and skips onback on loop switch; ClustersOverview guards concurrent test/remove', async () => {
  // LoopDetail
  {
    const ask = deferred<boolean>();
    const removed: string[] = [];
    let backCalls = 0;
    const c = componentFunctions(src('modules/loops/LoopDetail.svelte'), ['del'], {
      id: 'loop-1',
      deleting: false,
      destroyed: false,
      loop: { name: 'Loop One' },
      confirmer: { ask: () => ask.promise },
      loops: { remove: async (lid: string) => { removed.push(lid); } },
      toasts: { success() {} },
      toastError() {},
      onback: () => { backCalls++; },
    });
    const p1 = c.del();
    const p2 = c.del();
    c.id = 'loop-2';
    ask.resolve(true);
    await Promise.all([p1, p2]);
    assert.deepEqual(removed, ['loop-1']);
    assert.equal(backCalls, 0, 'must not navigate away from loop-2 after deleting loop-1');
  }
  // ClustersOverview
  {
    const testReq = deferred<{ ok: boolean; latency_ms: number }>();
    const ask = deferred<boolean>();
    const removingIds = new Set<string>();
    let testCalls = 0;
    let deleteCalls = 0;
    const c = componentFunctions(src('modules/kubernetes/ClustersOverview.svelte'), ['test', 'remove'], {
      testing: {},
      removingIds,
      destroyed: false,
      confirmer: { ask: () => ask.promise },
      k8sApi: { testCluster: () => { testCalls++; return testReq.promise; } },
      k8s: {
        loadCapabilities: async () => {},
        deleteCluster: async () => { deleteCalls++; },
      },
      toasts: { success() {}, error() {} },
      toastError() {},
    });
    const cluster = { id: 'c1', name: 'prod', source: 'kubeconfig' };
    const t1 = c.test(cluster);
    const t2 = c.test(cluster);
    testReq.resolve({ ok: true, latency_ms: 12 });
    await Promise.all([t1, t2]);
    assert.equal(testCalls, 1);

    const r1 = c.remove(cluster);
    const r2 = c.remove(cluster);
    ask.resolve(true);
    await Promise.all([r1, r2]);
    assert.equal(deleteCalls, 1);
    assert.equal(removingIds.size, 0);
  }
});
