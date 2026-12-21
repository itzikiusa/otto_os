// OT-16.02: Undo a refactor consistently across open tabs and files written straight to disk.
import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { test } from 'node:test';
import { componentFunctions } from './componentFunctions.ts';
import { plural } from '../src/lib/plural.ts';
import { parseLspWorkspaceEdit } from '../src/lib/components/cm-ide-lsp-workspace-edit.ts';
import { refactorUndoSummaryNote } from '../src/modules/ide/shell/ideTextEdits.ts';
import { deferred, loadSource } from './sourceHarness.ts';

class ApiError extends Error {
  status: number;
  constructor(status: number) { super(`HTTP ${status}`); this.status = status; }
}

const sha = (s: string): string => createHash('sha256').update(s, 'utf8').digest('hex');
const range = (sl: number, sc: number, el = sl, ec = sc) => ({
  start: { line: sl, character: sc },
  end: { line: el, character: ec },
});
const nextTick = () => new Promise((r) => setTimeout(r, 0));
const plain = <T>(v: T): T => JSON.parse(JSON.stringify(v));
async function waitUntil<T>(fn: () => T, tries = 40): Promise<T> {
  for (let i = 0; i < tries; i++) {
    const val = fn();
    if (val) return val;
    await nextTick();
  }
  return fn();
}

function makeUndoHarness(diskFiles: Map<string, string>, opts: {
  tabs?: Array<{ path: string; content: string; savedContent?: string; loading?: boolean; readOnly?: boolean }>;
  localHistoryEnabled?: boolean;
  root?: string;
  onBeforeGet?: (path: string) => Promise<void> | void;
  onBeforeMutate?: (op: string, path: string) => Promise<void> | void;
} = {}) {
  const writes: Array<{ path: string; content: string; expected_sha256?: string; create_dirs?: boolean }> = [];
  const mutations: Array<{ op: string; path: string; dest_path?: string; expected_sha256?: string }> = [];
  const snapshots: Array<{ path: string; content: string; label?: string }> = [];
  const agentEdits: Array<{ path: string; text: string; range?: { from: number; to: number } }> = [];
  const toastLog: Array<{ level: string; title: string; body?: string; action?: { label: string; run: () => void | Promise<void> } }> = [];
  const prefs = {
    autoSave: false,
    localHistoryEnabled: opts.localHistoryEnabled ?? true,
    localHistoryRetentionDays: 7,
    maxOpenTabs: 20,
  };
  const root = opts.root ?? '/repo';

  const api = {
    get: async (url: string) => {
      const qs = new URLSearchParams(url.split('?')[1] ?? '');
      const path = qs.get('path') ?? '';
      if (opts.onBeforeGet) await opts.onBeforeGet(path);
      if (!diskFiles.has(path)) throw new ApiError(404);
      const content = diskFiles.get(path)!;
      return { path, content, sha256: sha(content), size: content.length, read_only: false, truncated: false, line_count: content.split('\n').length };
    },
    put: async (_url: string, body: { path: string; content: string; expected_sha256?: string; create_dirs?: boolean }) => {
      const cur = diskFiles.get(body.path);
      const curSha = cur !== undefined ? sha(cur) : sha('');
      if (body.expected_sha256 && body.expected_sha256 !== curSha) {
        throw new ApiError(409);
      }
      writes.push({ ...body });
      diskFiles.set(body.path, body.content);
      return { path: body.path, sha256: sha(body.content), size: body.content.length };
    },
    post: async (url: string, body: { op?: string; path?: string; dest_path?: string; expected_sha256?: string; content?: string; label?: string }) => {
      if (url === '/ide/history/snapshot' && body.path) {
        snapshots.push({ path: body.path, content: body.content ?? '', label: body.label });
        return { ok: true };
      }
      if (url === '/ide/fs/mutate' && body.op && body.path) {
        if (opts.onBeforeMutate) await opts.onBeforeMutate(body.op, body.path);
        mutations.push({ op: body.op, path: body.path, dest_path: body.dest_path, expected_sha256: body.expected_sha256 });
        if (body.op === 'rename' && body.dest_path) {
          const prev = diskFiles.get(body.path) ?? '';
          diskFiles.delete(body.path);
          diskFiles.set(body.dest_path, prev);
        } else if (body.op === 'delete') {
          if (body.expected_sha256) {
            const cur = diskFiles.get(body.path);
            if (cur === undefined || sha(cur) !== body.expected_sha256) throw new ApiError(409);
          }
          diskFiles.delete(body.path);
        }
        return { ok: true, path: body.dest_path ?? body.path };
      }
      return { ok: true };
    },
    bg: {
      post: async (url: string, body: { path?: string; content?: string; label?: string }) => {
        if (url === '/ide/history/snapshot' && body.path) {
          snapshots.push({ path: body.path, content: body.content ?? '', label: body.label });
        }
        return { ok: true };
      },
    },
  };

  const toasts = {
    push: (
      level: string,
      title: string,
      body?: string,
      _ttl?: number,
      extra?: { action?: { label: string; run: () => void | Promise<void> } },
    ) => {
      toastLog.push({ level, title, body, action: extra?.action });
      return toastLog.length;
    },
    success: (title: string, body?: string) => { toastLog.push({ level: 'success', title, body }); return toastLog.length; },
    error: (title: string, body?: string) => { toastLog.push({ level: 'error', title, body }); return toastLog.length; },
    info: (title: string, body?: string) => { toastLog.push({ level: 'info', title, body }); return toastLog.length; },
  };

  const imports = {
    svelte: { tick: async () => {} },
    '../../../lib/api/client': { api, ApiError, getToken: () => '', laneFetch: () => { throw new Error('unused'); } },
    '../../../lib/components/cm-ide-drafts': {
      readIdeUndoDraft: () => null,
      removeIdeUndoDraft: () => {},
      writeIdeUndoDraftImmediate: () => {},
    },
    '../../../lib/components/cm-ide-prefs': { readIdePreferences: () => prefs },
    '../../../lib/confirm.svelte': { confirmer: { ask: async () => true, choose: async () => ({ value: null }) } },
    '../../../lib/toast.svelte': { toasts },
    '../../../lib/toastError': { toastError: (title: string, e?: unknown) => toastLog.push({ level: 'error', title, body: String(e) }) },
    '../../../lib/ideProjectsModel': {
      loadNamedIdeProjectsLocal: () => [],
      saveNamedIdeProjectsLocal: () => {},
      fetchNamedIdeProjectsFromServer: async () => [],
      parseNamedIdeProject: () => null,
    },
    '../../../lib/ideWorkspacePort.svelte': { ideWorkspacePort: { rootsForLocal: () => [] } },
    '../../../lib/storage': { lsGet: () => null, lsSet: () => {}, lsRemove: () => {} },
    '../../../lib/components/cm-ide-lsp': { disposePooledLspClients: async () => {} },
  };

  const cache = new Map();
  const g = { TextEncoder };
  const buf = loadSource(new URL('../src/modules/ide/store/ideBufferPerf.ts', import.meta.url), imports, g, { relative: true }, cache);
  const serverEdits = loadSource(new URL('../src/modules/ide/shell/ideServerEdits.ts', import.meta.url), imports, g, { relative: true }, cache);
  const preview = loadSource(new URL('../src/modules/ide/shell/ideEditPreview.svelte.ts', import.meta.url), imports, g, { relative: true }, cache).ideEditPreview;

  const perf = new buf.IdeBufferPerfController();
  const target = { kind: 'local', workspace_id: null, root, connection_id: null, connection_name: null };
  const tabs = (opts.tabs ?? []).map((t) => ({
    path: t.path,
    name: t.path.split('/').pop() ?? t.path,
    content: t.content,
    savedContent: t.savedContent ?? t.content,
    dirty: t.content !== (t.savedContent ?? t.content),
    eol: '\n' as const,
    sha256: sha(t.savedContent ?? t.content),
    language: 'typescript',
    readOnly: Boolean(t.readOnly),
    truncated: false,
    loading: Boolean(t.loading),
    error: null,
    preview: false,
  }));

  let treeRefreshes = 0;
  const host = {
    target,
    targetPayload: { ...target, project_folders: [root] },
    tabs,
    activePath: tabs[0]?.path ?? null,
    splitPath: null as string | null,
    canEditCollab: true,
    collabIsGuest: false,
    problems: [] as Array<{ path: string; line: number }>,
    gutterByPath: {},
    symbolsByPath: {},
    symbolsLoading: false,
    resolvePath: (p: string) => p,
    targetQuery: (extra: Record<string, string> = {}) => new URLSearchParams({ root, ...extra }).toString(),
    openFile: async (p: string) => { host.activePath = p; },
    loadTree: async () => { treeRefreshes += 1; },
    loadGutter: async () => {},
    loadSymbols: async () => {},
    applyAgentEdit: async (p: string, text: string, r?: { from: number; to: number }) => {
      agentEdits.push({ path: p, text, range: r });
      const tab = host.tabs.find((t) => t.path === p);
      if (!tab) return false;
      const cur = perf.getBuffer(host, p);
      const next = r ? cur.slice(0, r.from) + text + cur.slice(r.to) : text;
      tab.content = next;
      tab.dirty = next !== tab.savedContent;
      perf.liveBuffers.set(p, next);
      return true;
    },
  };

  return {
    host, perf, serverEdits, preview, writes, mutations, snapshots, agentEdits, toastLog,
    getTreeRefreshes: () => treeRefreshes,
    resetLogs: () => { writes.length = 0; mutations.length = 0; snapshots.length = 0; agentEdits.length = 0; },
  };
}

/** Helper: apply a 3-file refactor touching an open file, a closed file, and a new file. */
async function applyThreeFileRefactor(disk: Map<string, string>, closedContent: string) {
  const openBefore = 'export const alpha = 1;\n';
  disk.set('/repo/open.ts', openBefore);
  disk.set('/repo/closed.ts', closedContent);
  const h = makeUndoHarness(disk, { tabs: [{ path: '/repo/open.ts', content: openBefore }] });

  const wsEdit = parseLspWorkspaceEdit({
    documentChanges: [
      { textDocument: { uri: 'file:///repo/open.ts', version: null }, edits: [{ range: range(0, 13, 0, 18), newText: 'beta' }] },
      { textDocument: { uri: 'file:///repo/closed.ts', version: null }, edits: [{ range: range(0, 9, 0, 14), newText: 'beta' }] },
      { kind: 'create', uri: 'file:///repo/helper.ts' },
      { textDocument: { uri: 'file:///repo/helper.ts', version: null }, edits: [{ range: range(0, 0), newText: 'export const helper = true;\n' }] },
    ],
  });

  const pending = h.serverEdits.runApplyWorkspaceEdit(h.host, h.perf, wsEdit, 'Extract helper');
  await nextTick();
  assert.ok(h.preview.current, 'apply preview opens');
  h.preview.current.decide(true);
  assert.equal(await pending, true);

  assert.equal(h.host.tabs[0].content, 'export const beta = 1;\n');
  assert.equal(disk.get('/repo/helper.ts'), 'export const helper = true;\n');
  h.resetLogs();
  return h;
}

// ── OT-16.02: Core Verify Criteria ───────────────────────────────────────────

test('OT-16.02: open + closed + new file refactor, external edit to closed file -> unified undo plan preserves later edit by default', async () => {
  const disk = new Map<string, string>();
  const closedBefore = 'import { alpha } from "./open";\nconsole.log(alpha);\n';
  const h = await applyThreeFileRefactor(disk, closedBefore);

  // Verify receipt captured all 3 files with hashes + toast offers "Undo…" action.
  const receipt = h.serverEdits.getLastRefactorReceipt(h.host.target);
  assert.ok(receipt);
  assert.equal(receipt.title, 'Extract helper');
  assert.equal(receipt.entries.length, 3);
  const undoToast = h.toastLog.find((t) => t.action?.label === 'Undo…');
  assert.ok(undoToast, 'toast exposes an Undo… action after multi-file refactor');

  // External edit happens to the closed file after the refactor!
  const externalEditContent = 'import { beta } from "./open";\nconsole.log(alpha, "kept external edit");\n';
  disk.set('/repo/closed.ts', externalEditContent);

  // Launch unified undo via runUndoRefactor -> opens ONE undo plan preview BEFORE touching any file.
  const pendingUndo = h.serverEdits.runUndoRefactor(h.host, h.perf);
  const modal = await waitUntil(() => h.preview.current);

  assert.equal(h.writes.length, 0, 'zero disk writes before reviewing undo plan');
  assert.equal(h.mutations.length, 0, 'zero deletes/renames before reviewing undo plan');
  assert.equal(h.agentEdits.length, 0, 'zero open-tab edits before reviewing undo plan');

  assert.ok(modal?.undo, 'unified undo plan preview opened');
  const plan = modal.undo.plan;
  assert.equal(plan.title, 'Extract helper');
  assert.equal(plan.hasConflicts, true);
  assert.equal(plan.cleanCount, 1);
  assert.equal(plan.createdRemoveCount, 1);
  assert.equal(plan.conflictCount, 1);

  const byPath = new Map<string, any>(plan.items.map((it: { path: string }) => [it.path, it] as const));
  assert.equal(byPath.get('/repo/open.ts').classification, 'clean_revert');
  assert.equal(byPath.get('/repo/open.ts').location, 'tab');
  assert.equal(byPath.get('/repo/closed.ts').classification, 'external_edit_conflict');
  assert.equal(byPath.get('/repo/closed.ts').conflictReason, 'modified_on_disk');
  assert.equal(byPath.get('/repo/closed.ts').defaultResolution, 'keep_external');
  assert.ok(byPath.get('/repo/closed.ts').externalDiff.regions.length > 0, 'shows external edit diff');
  assert.ok(byPath.get('/repo/closed.ts').revertDiff.regions.length > 0, 'shows revert diff');
  assert.equal(byPath.get('/repo/helper.ts').classification, 'created_file_revert');
  assert.equal(byPath.get('/repo/helper.ts').location, 'disk');

  // Confirm with default resolution (preserves the later external edit on closed.ts).
  modal.undo.decide({ '/repo/closed.ts': 'keep_external' });
  const result = await pendingUndo;
  assert.ok(result?.ok);
  assert.deepEqual(plain(result.revertedPaths), ['/repo/open.ts']);
  assert.deepEqual(plain(result.removedPaths), ['/repo/helper.ts']);
  assert.deepEqual(plain(result.preservedPaths), ['/repo/closed.ts']);

  // Verify final filesystem + open tab state:
  assert.equal(h.host.tabs[0].content, 'export const alpha = 1;\n', 'open tab reverted cleanly');
  assert.equal(disk.get('/repo/closed.ts'), externalEditContent, 'later external edit on closed file preserved verbatim');
  assert.equal(disk.has('/repo/helper.ts'), false, 'unchanged created file cleanly removed');
  assert.equal(h.writes.length, 0, 'preserved closed file was never written to');
  assert.equal(h.serverEdits.getLastRefactorReceipt(h.host.target), null, 'completed receipt cleared from stack');
});

test('OT-16.02: explicitly choosing force_revert on conflicting closed file overwrites external edit, preserves CRLF, and snapshots Local History', async () => {
  const disk = new Map<string, string>();
  const closedBeforeCrlf = 'import { alpha } from "./open";\r\nconsole.log(alpha);\r\n';
  const h = await applyThreeFileRefactor(disk, closedBeforeCrlf);

  // Confirm refactor itself preserved CRLF on disk.
  assert.equal(disk.get('/repo/closed.ts'), 'import { beta } from "./open";\r\nconsole.log(alpha);\r\n');

  // External edit on disk.
  const externalCrlf = 'import { beta } from "./open";\r\nconsole.log(alpha, "external");\r\n';
  disk.set('/repo/closed.ts', externalCrlf);

  const receipt = h.serverEdits.getLastRefactorReceipt(h.host.target);
  const plan = await h.serverEdits.planRefactorUndo(h.host, h.perf, receipt);
  assert.equal(plan.items.find((i: { path: string }) => i.path === '/repo/closed.ts').classification, 'external_edit_conflict');

  const result = await h.serverEdits.executeRefactorUndo(h.host, h.perf, plan, {
    '/repo/closed.ts': 'force_revert',
  });
  assert.equal(result.ok, true);
  assert.deepEqual(plain(result.preservedPaths), []);
  assert.deepEqual(plain(result.removedPaths), ['/repo/helper.ts']);
  assert.deepEqual(plain(result.revertedPaths).sort(), ['/repo/closed.ts', '/repo/open.ts']);
  assert.equal(h.host.tabs[0].content, 'export const alpha = 1;\n');
  assert.equal(disk.get('/repo/closed.ts'), closedBeforeCrlf, 'pre-refactor CRLF bytes restored exactly');
  assert.equal(disk.has('/repo/helper.ts'), false);
  assert.equal(h.writes[0].expected_sha256, sha(externalCrlf), 'write guarded by inspected conflict sha256');
  assert.ok(h.snapshots.some((s) => s.path === '/repo/closed.ts' && s.content === externalCrlf), 'Local History kept external edit before overwriting');
});

test('OT-16.02: all-clean multi-file undo reverts open tab, closed disk file, created file, and renamed file consistently', async () => {
  const openBefore = 'export const v = 1;\n';
  const closedBefore = 'export const c = 2;\r\n';
  const oldBefore = 'export const oldName = 3;\n';
  const disk = new Map<string, string>([
    ['/repo/open.ts', openBefore],
    ['/repo/closed.ts', closedBefore],
    ['/repo/old.ts', oldBefore],
  ]);
  const h = makeUndoHarness(disk, { tabs: [{ path: '/repo/open.ts', content: openBefore }] });

  const wsEdit = parseLspWorkspaceEdit({
    documentChanges: [
      { textDocument: { uri: 'file:///repo/open.ts', version: null }, edits: [{ range: range(0, 13, 0, 14), newText: 'v2' }] },
      { textDocument: { uri: 'file:///repo/closed.ts', version: null }, edits: [{ range: range(0, 13, 0, 14), newText: 'c2' }] },
      { kind: 'create', uri: 'file:///repo/new.ts' },
      { textDocument: { uri: 'file:///repo/new.ts', version: null }, edits: [{ range: range(0, 0), newText: 'export const created = 1;\n' }] },
      { kind: 'rename', oldUri: 'file:///repo/old.ts', newUri: 'file:///repo/renamed.ts' },
      { textDocument: { uri: 'file:///repo/renamed.ts', version: null }, edits: [{ range: range(0, 13, 0, 20), newText: 'newName' }] },
    ],
  });

  const applyPending = h.serverEdits.runApplyWorkspaceEdit(h.host, h.perf, wsEdit, 'Big refactor');
  await nextTick();
  h.preview.current.decide(true);
  assert.equal(await applyPending, true);
  assert.equal(disk.has('/repo/old.ts'), false);
  assert.equal(disk.get('/repo/renamed.ts'), 'export const newName = 3;\n');

  const receipt = h.serverEdits.getLastRefactorReceipt(h.host.target);
  const plan = await h.serverEdits.planRefactorUndo(h.host, h.perf, receipt);
  assert.equal(plan.hasConflicts, false);
  assert.equal(plan.cleanCount, 3);
  assert.equal(plan.createdRemoveCount, 1);

  const res = await h.serverEdits.executeRefactorUndo(h.host, h.perf, plan);
  assert.equal(res.ok, true);
  assert.equal(h.host.tabs[0].content, openBefore);
  assert.equal(disk.get('/repo/closed.ts'), closedBefore, 'closed CRLF file reverted');
  assert.equal(disk.has('/repo/new.ts'), false, 'created file removed');
  assert.equal(disk.has('/repo/renamed.ts'), false, 'renamed file moved back');
  assert.equal(disk.get('/repo/old.ts'), oldBefore, 'original path and content restored');
  assert.deepEqual(plain(res.renamedBackPaths), [{ from: '/repo/renamed.ts', to: '/repo/old.ts' }]);
});

test('OT-16.02: created file edited externally classifies as conflict and is preserved by default unless force-removed', async () => {
  const disk = new Map<string, string>();
  const h = await applyThreeFileRefactor(disk, 'import { alpha } from "./open";\n');

  // External edit to the newly created file!
  const editedNewFile = 'export const helper = true;\nexport const extra = 99;\n';
  disk.set('/repo/helper.ts', editedNewFile);

  const receipt = h.serverEdits.getLastRefactorReceipt(h.host.target);
  const plan = await h.serverEdits.planRefactorUndo(h.host, h.perf, receipt);
  const helperItem = plan.items.find((i: { path: string }) => i.path === '/repo/helper.ts');
  assert.equal(helperItem.classification, 'external_edit_conflict');
  assert.equal(helperItem.conflictReason, 'created_modified_on_disk');
  assert.equal(helperItem.defaultResolution, 'keep_external');

  // Default execution preserves the externally edited created file while reverting clean files.
  const keepRes = await h.serverEdits.executeRefactorUndo(h.host, h.perf, plan);
  assert.equal(keepRes.ok, true);
  assert.deepEqual(plain(keepRes.preservedPaths), ['/repo/helper.ts']);
  assert.equal(disk.get('/repo/helper.ts'), editedNewFile, 'externally edited created file NOT deleted by default');
  assert.equal(h.host.tabs[0].content, 'export const alpha = 1;\n');
  assert.equal(disk.get('/repo/closed.ts'), 'import { alpha } from "./open";\n');

  // Re-plan and explicitly force-remove the created file.
  const plan2 = await h.serverEdits.planRefactorUndo(h.host, h.perf, receipt);
  assert.equal(plan2.items.find((i: { path: string }) => i.path === '/repo/open.ts').classification, 'already_reverted');
  assert.equal(plan2.items.find((i: { path: string }) => i.path === '/repo/closed.ts').classification, 'already_reverted');
  assert.equal(plan2.items.find((i: { path: string }) => i.path === '/repo/helper.ts').classification, 'external_edit_conflict');
  const forceRes = await h.serverEdits.executeRefactorUndo(h.host, h.perf, plan2, { '/repo/helper.ts': 'force_revert' });
  assert.equal(forceRes.ok, true);
  assert.deepEqual(plain(forceRes.removedPaths), ['/repo/helper.ts']);
  assert.equal(disk.has('/repo/helper.ts'), false);
});

test('OT-16.02: open tab edited after refactor classifies as modified_in_tab conflict and preserves tab edit while reverting clean disk files', async () => {
  const disk = new Map<string, string>();
  const h = await applyThreeFileRefactor(disk, 'import { alpha } from "./open";\n');

  // User makes a further edit in the open tab after the refactor.
  const laterTabEdit = 'export const beta = 1;\nexport const userAdded = 2;\n';
  h.host.tabs[0].content = laterTabEdit;
  h.perf.liveBuffers.set('/repo/open.ts', laterTabEdit);

  const receipt = h.serverEdits.getLastRefactorReceipt(h.host.target);
  const plan = await h.serverEdits.planRefactorUndo(h.host, h.perf, receipt);
  const openItem = plan.items.find((i: { path: string }) => i.path === '/repo/open.ts');
  assert.equal(openItem.classification, 'external_edit_conflict');
  assert.equal(openItem.conflictReason, 'modified_in_tab');
  assert.equal(openItem.defaultResolution, 'keep_external');

  const res = await h.serverEdits.executeRefactorUndo(h.host, h.perf, plan);
  assert.equal(res.ok, true);
  assert.equal(h.host.tabs[0].content, laterTabEdit, 'later edit in open tab preserved');
  assert.equal(disk.get('/repo/closed.ts'), 'import { alpha } from "./open";\n', 'clean closed file reverted');
  assert.equal(disk.has('/repo/helper.ts'), false, 'unchanged created file removed');
});

test('OT-16.02: cancelling undo plan writes zero files and keeps receipt available for retry', async () => {
  const disk = new Map<string, string>();
  const h = await applyThreeFileRefactor(disk, 'import { alpha } from "./open";\n');

  const pending = h.serverEdits.runUndoRefactor(h.host, h.perf);
  await waitUntil(() => h.preview.current?.undo);
  assert.ok(h.preview.current?.undo);
  h.preview.current.undo.decide(null);

  assert.equal(await pending, null);
  assert.equal(h.writes.length, 0);
  assert.equal(h.mutations.length, 0);
  assert.equal(h.agentEdits.length, 0);
  assert.equal(h.host.tabs[0].content, 'export const beta = 1;\n');
  assert.equal(disk.has('/repo/helper.ts'), true);
  assert.ok(h.serverEdits.getLastRefactorReceipt(h.host.target), 'receipt kept after cancel');
});

test('OT-16.02: concurrent external edit while undo modal is open aborts before mutating ANY file', async () => {
  const disk = new Map<string, string>();
  const h = await applyThreeFileRefactor(disk, 'import { alpha } from "./open";\n');

  const pending = h.serverEdits.runUndoRefactor(h.host, h.perf);
  await waitUntil(() => h.preview.current?.undo);
  assert.ok(h.preview.current?.undo);
  assert.equal(h.preview.current.undo.plan.hasConflicts, false);

  // Race: closed.ts is edited externally WHILE the user is looking at the undo modal!
  const racedEdit = 'import { beta } from "./open";\n// raced edit\n';
  disk.set('/repo/closed.ts', racedEdit);

  h.preview.current.undo.decide({});
  const result = await pending;
  assert.equal(result?.ok, false);
  assert.deepEqual(plain(result?.stalePaths), ['/repo/closed.ts']);
  assert.equal(h.writes.length, 0, 'zero disk writes on stale abort');
  assert.equal(h.mutations.length, 0, 'helper.ts must NOT be deleted when closed.ts drifted');
  assert.equal(h.agentEdits.length, 0, 'open.ts must NOT be reverted when closed.ts drifted');
  assert.equal(disk.get('/repo/closed.ts'), racedEdit);
  assert.equal(disk.has('/repo/helper.ts'), true);
  assert.ok(h.serverEdits.getLastRefactorReceipt(h.host.target), 'receipt kept after stale abort so user can re-plan');
});

test('OT-16.02: externally deleted closed file and rename origin occupied conflicts both preserve by default and restore on force_revert', async () => {
  const disk = new Map<string, string>([
    ['/repo/a.ts', 'export const a = 1;\n'],
    ['/repo/old.ts', 'export const o = 1;\n'],
  ]);
  const h = makeUndoHarness(disk);
  const wsEdit = parseLspWorkspaceEdit({
    documentChanges: [
      { textDocument: { uri: 'file:///repo/a.ts', version: null }, edits: [{ range: range(0, 13, 0, 14), newText: 'a2' }] },
      { kind: 'rename', oldUri: 'file:///repo/old.ts', newUri: 'file:///repo/new.ts' },
    ],
  });
  const applyPending = h.serverEdits.runApplyWorkspaceEdit(h.host, h.perf, wsEdit, 'Edit and rename');
  await nextTick();
  h.preview.current.decide(true);
  assert.equal(await applyPending, true);

  // Externally delete a.ts AND create a brand-new file at old.ts (occupying rename origin).
  disk.delete('/repo/a.ts');
  disk.set('/repo/old.ts', '// brand new file\n');

  const receipt = h.serverEdits.getLastRefactorReceipt(h.host.target);
  const plan = await h.serverEdits.planRefactorUndo(h.host, h.perf, receipt);
  assert.equal(plan.conflictCount, 2);
  assert.equal(plan.items.find((i: { path: string }) => i.path === '/repo/a.ts').conflictReason, 'deleted_externally');
  assert.equal(plan.items.find((i: { path: string }) => i.path === '/repo/new.ts').conflictReason, 'rename_origin_occupied');

  // Default preserves both external states.
  const keepRes = await h.serverEdits.executeRefactorUndo(h.host, h.perf, plan);
  assert.equal(keepRes.ok, true);
  assert.equal(disk.has('/repo/a.ts'), false);
  assert.equal(disk.get('/repo/old.ts'), '// brand new file\n');

  // Explicit force_revert recreates a.ts and moves new.ts back to old.ts.
  const forceRes = await h.serverEdits.executeRefactorUndo(h.host, h.perf, plan, {
    '/repo/a.ts': 'force_revert',
    '/repo/new.ts': 'force_revert',
  });
  assert.equal(forceRes.ok, true);
  assert.equal(disk.get('/repo/a.ts'), 'export const a = 1;\n');
  assert.equal(disk.get('/repo/old.ts'), 'export const o = 1;\n');
  assert.equal(disk.has('/repo/new.ts'), false);
});

test('OT-16.02: invoking Undo… toast action opens unified undo plan; switching target blocks cross-target undo', async () => {
  const disk = new Map<string, string>();
  const h = await applyThreeFileRefactor(disk, 'import { alpha } from "./open";\n');

  const undoToast = h.toastLog.find((t) => t.action?.label === 'Undo…');
  assert.ok(undoToast?.action);
  void undoToast.action.run();
  await waitUntil(() => h.preview.current?.undo);
  assert.ok(h.preview.current?.undo, 'clicking toast Undo… action opens unified undo preview');
  h.preview.current.undo.decide(null);
  await nextTick();

  // Switching workspace target rejects planning/executing the old target's receipt.
  const receipt = h.serverEdits.getLastRefactorReceipt(h.host.target);
  h.host.target = { kind: 'local', workspace_id: null, root: '/other-repo', connection_id: null, connection_name: null };
  await assert.rejects(() => h.serverEdits.planRefactorUndo(h.host, h.perf, receipt), /target changed/i);
});

test('OT-16.02: refactorUndoSummaryNote and IdeRenameModal undo helpers compute defaults, labels, and badges accurately', () => {
  assert.equal(
    refactorUndoSummaryNote({ cleanReverts: 1, createdRemoves: 1, conflicts: 1, alreadyReverted: 0 }),
    '1 clean revert · 1 created file to remove · 1 conflict (later external edit preserved by default)',
  );
  assert.equal(
    refactorUndoSummaryNote({ cleanReverts: 2, createdRemoves: 0, conflicts: 2, alreadyReverted: 1 }),
    '2 clean reverts · 2 conflicts (later external edits preserved by default) · 1 already reverted',
  );

  const state = {
    plural,
    undoResolutions: {} as Record<string, 'keep_external' | 'force_revert'>,
    undoDiffView: {} as Record<string, 'external' | 'revert'>,
  };
  const fns = componentFunctions(
    new URL('../src/modules/ide/editor/IdeRenameModal.svelte', import.meta.url),
    ['defaultUndoResolutions', 'setUndoResolution', 'undoActionCounts', 'undoConfirmLabel', 'undoBadgeMeta'],
    state,
  );

  const fakePlan = {
    receiptId: 'r-1',
    title: 'Extract helper',
    targetKey: 'local::/repo',
    items: [
      { id: '1', path: '/repo/open.ts', classification: 'clean_revert', location: 'tab', entry: { kind: 'modified' } },
      { id: '2', path: '/repo/helper.ts', classification: 'created_file_revert', location: 'disk', entry: { kind: 'created' } },
      { id: '3', path: '/repo/closed.ts', classification: 'external_edit_conflict', location: 'disk', defaultResolution: 'keep_external', conflictReason: 'modified_on_disk', entry: { kind: 'modified' } },
    ],
  };

  const defaults = fns.defaultUndoResolutions(fakePlan);
  assert.deepEqual(plain(defaults), { '/repo/closed.ts': 'keep_external' });
  assert.equal(fns.undoConfirmLabel(fakePlan, defaults), 'Undo 2 files (keep 1 edited)');
  assert.deepEqual(plain(fns.undoBadgeMeta(fakePlan.items[0], defaults)), { label: 'Revert tab', kindClass: 'op-edit' });
  assert.deepEqual(plain(fns.undoBadgeMeta(fakePlan.items[1], defaults)), { label: 'Remove created', kindClass: 'op-remove' });
  assert.deepEqual(plain(fns.undoBadgeMeta(fakePlan.items[2], defaults)), { label: 'Keep later edit', kindClass: 'op-conflict' });

  fns.undoResolutions = { ...defaults };
  fns.setUndoResolution('/repo/closed.ts', 'force_revert');
  assert.equal(fns.undoResolutions['/repo/closed.ts'], 'force_revert');
  assert.equal(fns.undoConfirmLabel(fakePlan, fns.undoResolutions), 'Undo 3 files (overwrite 1)');
  assert.deepEqual(plain(fns.undoBadgeMeta(fakePlan.items[2], fns.undoResolutions)), { label: 'Force revert', kindClass: 'op-remove' });

  const allConflictPlan = {
    ...fakePlan,
    items: [fakePlan.items[2]],
  };
  assert.equal(fns.undoConfirmLabel(allConflictPlan, { '/repo/closed.ts': 'keep_external' }), 'Nothing to undo');
});

test('OT-16.02: typing into open tab A while created file B disk verification is pending aborts undo with ZERO mutations', async () => {
  const disk = new Map<string, string>([
    ['/repo/c.ts', 'export const c = 1;\n'],
  ]);
  let holdNextBRead: ReturnType<typeof deferred<void>> | null = null;
  const h = makeUndoHarness(disk, {
    tabs: [{ path: '/repo/a.ts', content: 'old\n', savedContent: 'old\n' }],
    onBeforeGet: async (path) => {
      if (path === '/repo/b.ts' && holdNextBRead) {
        const d = holdNextBRead;
        holdNextBRead = null;
        await d.promise;
      }
    },
  });

  // 1. Apply refactor touching open A, creating B, and editing closed C.
  const refactorPlan = parseLspWorkspaceEdit({
    documentChanges: [
      { textDocument: { uri: 'file:///repo/a.ts', version: null }, edits: [{ range: range(0, 0, 0, 3), newText: 'abc' }] },
      { kind: 'create', uri: 'file:///repo/b.ts' },
      { textDocument: { uri: 'file:///repo/b.ts', version: null }, edits: [{ range: range(0, 0), newText: 'export const b = 1;\n' }] },
      { textDocument: { uri: 'file:///repo/c.ts', version: null }, edits: [{ range: range(0, 17, 0, 18), newText: '2' }] },
    ],
  });
  const applying = h.serverEdits.runApplyWorkspaceEdit(h.host, h.perf, refactorPlan, 'Extract B');
  const preview = await waitUntil(() => h.preview.current);
  preview.decide(true);
  assert.equal(await applying, true);
  assert.equal(h.perf.getBuffer(h.host, '/repo/a.ts'), 'abc\n');

  // 2. External edit lands on closed C.
  disk.set('/repo/c.ts', 'export const c = 999;\n');

  // 3. Plan undo: A is clean_revert, B is created_file_revert, C is external_edit_conflict (preserved by default).
  const receipt = h.serverEdits.getLastRefactorReceipt(h.host.target);
  assert.ok(receipt);
  const undoPlan = await h.serverEdits.planRefactorUndo(h.host, h.perf, receipt);
  h.writes.length = 0;
  h.mutations.length = 0;
  h.agentEdits.length = 0;

  // 4. Approve undo while holding B's disk verification read in verifyUndoFreshness.
  const pendingBRead = deferred<void>();
  holdNextBRead = pendingBRead;
  const undoing = h.serverEdits.executeRefactorUndo(h.host, h.perf, undoPlan, {});
  await nextTick();

  // While B's disk read is pending, user types X into open A (`abc\n` -> `Xabc\n`).
  h.perf.recordEdit(h.host, '/repo/a.ts', 'Xabc\n');
  pendingBRead.resolve();

  const res = await undoing;
  assert.equal(res.ok, false, 'undo must abort when open A changed during awaited disk verification');
  assert.ok(res.stalePaths?.includes('/repo/a.ts'));
  assert.equal(h.agentEdits.length, 0, 'A must NOT be replaced with beforeText');
  assert.equal(h.writes.length, 0, 'zero disk writes allowed');
  assert.equal(h.mutations.length, 0, 'created B must NOT be deleted when preflight aborts');
  assert.equal(h.perf.getBuffer(h.host, '/repo/a.ts'), 'Xabc\n', 'new keystroke X must be preserved');
  assert.equal(disk.get('/repo/b.ts'), 'export const b = 1;\n');
  assert.equal(disk.get('/repo/c.ts'), 'export const c = 999;\n', 'externally edited C remains preserved');
});

test('OT-16.02: typing into open tab A during a preceding undo step preserves A instead of overwriting', async () => {
  const disk = new Map<string, string>();
  let holdBDelete: ReturnType<typeof deferred<void>> | null = null;
  const h = makeUndoHarness(disk, {
    tabs: [{ path: '/repo/a.ts', content: 'old\n', savedContent: 'old\n' }],
    onBeforeMutate: async (op, path) => {
      if (op === 'delete' && path === '/repo/b.ts' && holdBDelete) {
        const d = holdBDelete;
        holdBDelete = null;
        await d.promise;
      }
    },
  });

  // Apply refactor: A first, then created B (so undo runs B first, then A).
  const refactorPlan = parseLspWorkspaceEdit({
    documentChanges: [
      { textDocument: { uri: 'file:///repo/a.ts', version: null }, edits: [{ range: range(0, 0, 0, 3), newText: 'abc' }] },
      { kind: 'create', uri: 'file:///repo/b.ts' },
      { textDocument: { uri: 'file:///repo/b.ts', version: null }, edits: [{ range: range(0, 0), newText: 'export const b = 1;\n' }] },
    ],
  });
  const applying = h.serverEdits.runApplyWorkspaceEdit(h.host, h.perf, refactorPlan, 'Create B');
  const preview = await waitUntil(() => h.preview.current);
  preview.decide(true);
  assert.equal(await applying, true);

  const receipt = h.serverEdits.getLastRefactorReceipt(h.host.target);
  assert.ok(receipt);
  const undoPlan = await h.serverEdits.planRefactorUndo(h.host, h.perf, receipt);
  h.agentEdits.length = 0;

  // Hold B's delete mutation; while B's delete is awaited, user types into open A!
  const pendingBDelete = deferred<void>();
  holdBDelete = pendingBDelete;
  const undoing = h.serverEdits.executeRefactorUndo(h.host, h.perf, undoPlan, {});
  await nextTick();
  await nextTick();
  h.perf.recordEdit(h.host, '/repo/a.ts', 'Xabc\n');
  pendingBDelete.resolve();

  const res = await undoing;
  assert.equal(res.ok, false, 'later undo step for A must detect intervening edit during B delete');
  assert.ok(res.stalePaths?.includes('/repo/a.ts'));
  assert.equal(h.agentEdits.length, 0, 'A must never be overwritten with entry.beforeText');
  assert.equal(h.perf.getBuffer(h.host, '/repo/a.ts'), 'Xabc\n', 'user keystroke X must remain intact');
});

test('OT-16.02 R2-1: occupied rename origin old.ts edits during review AND during awaited delete are detected and live buffer is preserved', async () => {
  // Part A: Disk edit to recreated old.ts while undo plan is open -> abort BEFORE delete/rename.
  const diskA = new Map<string, string>([['/repo/old.ts', 'export const orig = 1;\n']]);
  const hA = makeUndoHarness(diskA);
  const renamePlan = parseLspWorkspaceEdit({
    documentChanges: [{ kind: 'rename', oldUri: 'file:///repo/old.ts', newUri: 'file:///repo/new.ts' }],
  });
  const applyA = hA.serverEdits.runApplyWorkspaceEdit(hA.host, hA.perf, renamePlan, 'Rename old to new');
  const pA = await waitUntil(() => hA.preview.current);
  pA.decide(true);
  assert.equal(await applyA, true);

  // Recreate old.ts on disk and plan undo (rename_origin_occupied).
  diskA.set('/repo/old.ts', '// recreated v1\n');
  const receiptA = hA.serverEdits.getLastRefactorReceipt(hA.host.target);
  const undoPlanA = await hA.serverEdits.planRefactorUndo(hA.host, hA.perf, receiptA);
  assert.equal(undoPlanA.items[0].conflictReason, 'rename_origin_occupied');
  assert.equal(undoPlanA.items[0].originOccupiedSha256, sha('// recreated v1\n'));
  hA.resetLogs();

  // Disk edit lands on old.ts while user is reviewing the undo plan!
  diskA.set('/repo/old.ts', '// recreated v2 edited during review\n');
  const resA = await hA.serverEdits.executeRefactorUndo(hA.host, hA.perf, undoPlanA, { '/repo/new.ts': 'force_revert' });
  assert.equal(resA.ok, false, 'disk drift on occupied old.ts during review must abort undo');
  assert.ok(resA.stalePaths?.includes('/repo/old.ts'));
  assert.equal(hA.mutations.length, 0, 'zero deletes or renames allowed when old.ts drifted during review');
  assert.equal(diskA.get('/repo/old.ts'), '// recreated v2 edited during review\n');
  assert.equal(diskA.get('/repo/new.ts'), 'export const orig = 1;\n');

  // Part B: Recreate old.ts AND open it in a tab; choose Force revert; type into old.ts during awaited delete!
  const diskB = new Map<string, string>([['/repo/old.ts', 'export const orig = 1;\n']]);
  let holdOldDelete: ReturnType<typeof deferred<void>> | null = null;
  let oldDeleteStarted = false;
  const hB = makeUndoHarness(diskB, {
    onBeforeMutate: async (op, path) => {
      if (op === 'delete' && path === '/repo/old.ts' && holdOldDelete) {
        oldDeleteStarted = true;
        const d = holdOldDelete;
        holdOldDelete = null;
        await d.promise;
      }
    },
  });
  const applyB = hB.serverEdits.runApplyWorkspaceEdit(hB.host, hB.perf, renamePlan, 'Rename old to new');
  const pB = await waitUntil(() => hB.preview.current);
  pB.decide(true);
  assert.equal(await applyB, true);

  diskB.set('/repo/old.ts', '// recreated open v1\n');
  hB.host.tabs.push({
    path: '/repo/old.ts',
    name: 'old.ts',
    content: '// recreated open v1\n',
    savedContent: '// recreated open v1\n',
    dirty: false,
    eol: '\n',
    sha256: sha('// recreated open v1\n'),
    language: 'typescript',
    readOnly: false,
    truncated: false,
    loading: false,
    error: null,
    preview: false,
  });

  const receiptB = hB.serverEdits.getLastRefactorReceipt(hB.host.target);
  const undoPlanB = await hB.serverEdits.planRefactorUndo(hB.host, hB.perf, receiptB);
  assert.equal(undoPlanB.items[0].conflictReason, 'rename_origin_occupied');
  assert.equal(undoPlanB.items[0].originOccupiedTab, hB.host.tabs[0]);
  assert.equal(undoPlanB.items[0].originOccupiedText, '// recreated open v1\n');
  hB.resetLogs();

  const pendingOldDelete = deferred<void>();
  holdOldDelete = pendingOldDelete;
  const undoingB = hB.serverEdits.executeRefactorUndo(hB.host, hB.perf, undoPlanB, { '/repo/new.ts': 'force_revert' });
  while (!oldDeleteStarted) await nextTick();

  // Type into open old.ts while delete of old.ts is in flight!
  hB.perf.recordEdit(hB.host, '/repo/old.ts', '// recreated open v1\nexport const typedDuringDelete = true;\n');
  pendingOldDelete.resolve();

  const resB = await undoingB;
  assert.equal(resB.ok, false, 'typing into occupied old.ts during delete must abort before closing tab or renaming new.ts');
  assert.ok(resB.stalePaths?.includes('/repo/old.ts'));
  assert.equal(hB.mutations.some((m) => m.op === 'rename'), false, 'new.ts must NOT be renamed over old.ts');
  assert.equal(diskB.get('/repo/new.ts'), 'export const orig = 1;\n', 'new.ts stays intact');
  const keptOld = hB.host.tabs.find((t: { path: string }) => t.path === '/repo/old.ts');
  assert.ok(keptOld, 'open old.ts tab must NOT be closed when user typed during delete');
  assert.equal(keptOld.dirty, true, 'kept old.ts tab remains dirty so user can save');
  assert.equal(
    hB.perf.getBuffer(hB.host, '/repo/old.ts'),
    '// recreated open v1\nexport const typedDuringDelete = true;\n',
    'newly typed buffer in old.ts must be preserved verbatim',
  );
});

test('OT-16.02 R2-2: external edit to created file B during delayed deletion of C aborts before deleting B and preserves B', async () => {
  const disk = new Map<string, string>();
  let holdCDelete: ReturnType<typeof deferred<void>> | null = null;
  let cDeleteStarted = false;
  const h = makeUndoHarness(disk, {
    onBeforeMutate: async (op, path) => {
      if (op === 'delete' && path === '/repo/c.ts' && holdCDelete) {
        cDeleteStarted = true;
        const d = holdCDelete;
        holdCDelete = null;
        await d.promise;
      }
    },
  });

  // Create B and then C (so undo processes C first, then B).
  const createBC = parseLspWorkspaceEdit({
    documentChanges: [
      { kind: 'create', uri: 'file:///repo/b.ts' },
      { textDocument: { uri: 'file:///repo/b.ts', version: null }, edits: [{ range: range(0, 0), newText: 'export const b = 1;\n' }] },
      { kind: 'create', uri: 'file:///repo/c.ts' },
      { textDocument: { uri: 'file:///repo/c.ts', version: null }, edits: [{ range: range(0, 0), newText: 'export const c = 1;\n' }] },
    ],
  });
  const applying = h.serverEdits.runApplyWorkspaceEdit(h.host, h.perf, createBC, 'Create B and C');
  const preview = await waitUntil(() => h.preview.current);
  preview.decide(true);
  assert.equal(await applying, true);

  const receipt = h.serverEdits.getLastRefactorReceipt(h.host.target);
  const undoPlan = await h.serverEdits.planRefactorUndo(h.host, h.perf, receipt);
  assert.equal(undoPlan.createdRemoveCount, 2);
  h.resetLogs();

  // Delay deleting C; edit B externally on disk AFTER initial freshness verification!
  const pendingCDelete = deferred<void>();
  holdCDelete = pendingCDelete;
  const undoing = h.serverEdits.executeRefactorUndo(h.host, h.perf, undoPlan, {});
  while (!cDeleteStarted) await nextTick();

  const externalB = 'export const b = 1;\nexport const editedExternallyDuringCDelete = true;\n';
  disk.set('/repo/b.ts', externalB);
  pendingCDelete.resolve();

  const res = await undoing;
  assert.equal(res.ok, false, 'undo must abort on B when B changed externally during C deletion');
  assert.ok(res.stalePaths?.includes('/repo/b.ts'));
  assert.equal(disk.has('/repo/c.ts'), false, 'clean C was removed');
  assert.equal(disk.get('/repo/b.ts'), externalB, 'newer external edit on B must be preserved verbatim');
  assert.equal(h.mutations.some((m) => m.op === 'delete' && m.path === '/repo/b.ts'), false, 'delete must not even be sent for drifted B');
  // Also verify delete mutation for C carried the reviewed expected_sha256!
  const cDeleteMut = h.mutations.find((m) => m.op === 'delete' && m.path === '/repo/c.ts');
  assert.equal(cDeleteMut?.expected_sha256, sha('export const c = 1;\n'));
});
