// OT-16.30 (Reject incomplete language-server edits before touching any file)
// & OT-16.04 (Show every changed region in a multi-file edit preview before Apply).
import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { test } from 'node:test';
import { componentFunctions } from './componentFunctions.ts';
import { plural } from '../src/lib/plural.ts';
import {
  answerLspApplyEdit,
  lspActionsFrom,
  setLspApplyEditSink,
  type RawAction,
} from '../src/lib/components/cm-ide-lsp-actions.ts';
import {
  LspWorkspaceEditError,
  parseLspWorkspaceEdit,
  validateTextOnlyRenameEdit,
  type ParsedLspWorkspaceEdit,
} from '../src/lib/components/cm-ide-lsp-workspace-edit.ts';
import { renameBody } from '../src/modules/ide/shell/ideRenameRequest.ts';
import { changedLines, diskWriteNote, extractChangedRegions } from '../src/modules/ide/shell/ideTextEdits.ts';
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

function makeHarness(diskFiles: Map<string, string>, opts: {
  tabs?: Array<{ path: string; content: string; savedContent?: string; loading?: boolean; readOnly?: boolean }>;
  versions?: Map<string, number | null>;
  localHistoryEnabled?: boolean;
  onBeforeGet?: (path: string) => Promise<void> | void;
  onBeforePut?: (path: string) => Promise<void> | void;
  onBeforeMutate?: (op: string, path: string, body: { op?: string; path?: string; dest_path?: string; expected_sha256?: string }) => Promise<void> | void;
} = {}) {
  const writes: Array<{ path: string; content: string; expected_sha256?: string; create_dirs?: boolean }> = [];
  const mutations: Array<{ op: string; path: string; dest_path?: string; expected_sha256?: string }> = [];
  const agentEdits: Array<{ path: string; text: string; range?: { from: number; to: number } }> = [];
  const toastLog: string[] = [];
  const prefs = {
    autoSave: false,
    localHistoryEnabled: opts.localHistoryEnabled ?? true,
    localHistoryRetentionDays: 7,
    maxOpenTabs: 20,
  };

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
      if (opts.onBeforePut) await opts.onBeforePut(body.path);
      writes.push({ ...body });
      diskFiles.set(body.path, body.content);
      return { path: body.path, sha256: sha(body.content), size: body.content.length };
    },
    post: async (url: string, body: { op?: string; path?: string; dest_path?: string; expected_sha256?: string }) => {
      if (url === '/ide/fs/mutate' && body.op && body.path) {
        if (opts.onBeforeMutate) await opts.onBeforeMutate(body.op, body.path, body);
        mutations.push({ op: body.op, path: body.path, dest_path: body.dest_path, ...(body.expected_sha256 ? { expected_sha256: body.expected_sha256 } : {}) });
        if (body.op === 'rename' && body.dest_path) {
          const prev = diskFiles.get(body.path) ?? '';
          diskFiles.delete(body.path);
          diskFiles.set(body.dest_path, prev);
        } else if (body.op === 'delete') {
          diskFiles.delete(body.path);
        }
        return { ok: true, path: body.dest_path ?? body.path };
      }
      return { ok: true };
    },
    bg: { post: async () => ({ ok: true }) },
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
    '../../../lib/toast.svelte': {
      toasts: {
        success: (t: string, d?: string) => toastLog.push(`ok:${t}${d ? `|${d}` : ''}`),
        error: (t: string, d?: string) => toastLog.push(`err:${t}${d ? `|${d}` : ''}`),
        info: (t: string, d?: string) => toastLog.push(`info:${t}${d ? `|${d}` : ''}`),
      },
    },
    '../../../lib/toastError': { toastError: (t: string, e?: unknown) => toastLog.push(`err:${t}|${String(e)}`) },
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
  const target = { kind: 'local', workspace_id: null, root: '/repo', connection_id: null, connection_name: null };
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
    targetPayload: { ...target, project_folders: ['/repo'] },
    tabs,
    activePath: tabs[0]?.path ?? null,
    splitPath: null,
    canEditCollab: true,
    collabIsGuest: false,
    problems: [] as Array<{ path: string; line: number }>,
    gutterByPath: {},
    symbolsByPath: {},
    symbolsLoading: false,
    resolvePath: (p: string) => p,
    targetQuery: (extra: Record<string, string> = {}) => new URLSearchParams({ root: '/repo', ...extra }).toString(),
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
      perf.liveBuffers.set(p, next);
      return true;
    },
    ...(opts.versions ? { lspDocumentVersion: (p: string) => (opts.versions!.has(p) ? opts.versions!.get(p)! : null) } : {}),
  };

  return { host, perf, serverEdits, preview, writes, mutations, agentEdits, toastLog, getTreeRefreshes: () => treeRefreshes };
}

// ── OT-16.30: Parsing & Rejecting Incomplete WorkspaceEdits ─────────────────

test('OT-16.30: parseLspWorkspaceEdit preserves ordered create, edit (with revision), and rename ops', () => {
  const plan = parseLspWorkspaceEdit({
    documentChanges: [
      { kind: 'create', uri: 'file:///repo/src/helper.ts', options: { overwrite: false } },
      { textDocument: { uri: 'file:///repo/src/helper.ts', version: null }, edits: [{ range: range(0, 0), newText: 'export const x = 1;\n' }] },
      { kind: 'rename', oldUri: 'file:///repo/src/old.ts', newUri: 'file:///repo/src/new.ts' },
      { textDocument: { uri: 'file:///repo/src/new.ts', version: 4 }, edits: [{ range: range(0, 0), newText: 'import { x } from "./helper";\n' }] },
    ],
  });
  assert.equal(plan.error, undefined);
  assert.deepEqual(plan.unsupported, []);
  assert.deepEqual(plan.operations.map((o) => o.kind), ['create', 'edit', 'rename', 'edit']);
  assert.equal(plan.operations[0].kind === 'create' && plan.operations[0].path, '/repo/src/helper.ts');
  assert.equal(plan.operations[2].kind === 'rename' && plan.operations[2].oldPath, '/repo/src/old.ts');
  assert.equal(plan.operations[2].kind === 'rename' && plan.operations[2].newPath, '/repo/src/new.ts');
  assert.equal(plan.operations[3].kind === 'edit' && plan.operations[3].version, 4);
});

test('OT-16.30: parseLspWorkspaceEdit rejects delete, unknown ops, snippet edits, and malformed entries', () => {
  const withDelete = parseLspWorkspaceEdit({
    documentChanges: [
      { textDocument: { uri: 'file:///repo/a.ts', version: 1 }, edits: [{ range: range(0, 0, 0, 1), newText: 'b' }] },
      { kind: 'delete', uri: 'file:///repo/obsolete.ts' },
    ],
  });
  assert.ok(withDelete.error && /delete/i.test(withDelete.error));
  assert.equal(withDelete.unsupported.length, 1);
  assert.equal(withDelete.unsupported[0].kind, 'delete');

  const withSnippet = parseLspWorkspaceEdit({
    documentChanges: [
      { textDocument: { uri: 'file:///repo/a.ts', version: 1 }, edits: [{ range: range(0, 0), snippet: { kind: 'snippet', value: '$1' } }] },
    ],
  });
  assert.ok(withSnippet.error && /snippet/i.test(withSnippet.error));

  const withUnknown = parseLspWorkspaceEdit({
    documentChanges: [{ kind: 'chmod', uri: 'file:///repo/a.ts' }],
  });
  assert.ok(withUnknown.error && /chmod/i.test(withUnknown.error));
});

test('OT-16.30: answerLspApplyEdit blocks unsupported delete before calling the IDE sink and forwards ordered resource ops', async () => {
  const received: Array<{ title: string; ops: string[] }> = [];
  setLspApplyEditSink(async (title, _edits, plan) => {
    received.push({ title, ops: (plan?.operations ?? []).map((o) => o.kind) });
    return true;
  });
  try {
    const rejected = await answerLspApplyEdit({
      label: 'Unsafe refactor',
      edit: {
        documentChanges: [
          { textDocument: { uri: 'file:///repo/a.ts', version: null }, edits: [{ range: range(0, 0), newText: 'x' }] },
          { kind: 'delete', uri: 'file:///repo/b.ts' },
        ],
      },
    });
    assert.equal(rejected.applied, false);
    assert.match(String(rejected.failureReason), /delete/i);
    assert.equal(received.length, 0, 'sink must not be invoked for unsupported workspace edit');

    const pureResource = await answerLspApplyEdit({
      label: 'Create and rename',
      edit: {
        documentChanges: [
          { kind: 'create', uri: 'file:///repo/new.ts' },
          { kind: 'rename', oldUri: 'file:///repo/old.ts', newUri: 'file:///repo/moved.ts' },
        ],
      },
    });
    assert.deepEqual(pureResource, { applied: true });
    assert.deepEqual(received, [{ title: 'Create and rename', ops: ['create', 'rename'] }]);
  } finally {
    setLspApplyEditSink(null);
  }
});

test('OT-16.30: validateTextOnlyRenameEdit and renameBody reject unsupported ops, resource ops, and stale revisions', async () => {
  assert.throws(
    () => validateTextOnlyRenameEdit({
      documentChanges: [
        { textDocument: { uri: 'file:///repo/a.ts', version: 2 }, edits: [{ range: range(0, 0, 0, 1), newText: 'y' }] },
        { kind: 'delete', uri: 'file:///repo/b.ts' },
      ],
    }, 'file:///repo/a.ts', 2, () => 2),
    (err: unknown) => err instanceof LspWorkspaceEditError && err.code === 'unsupported',
  );

  assert.throws(
    () => validateTextOnlyRenameEdit({
      documentChanges: [
        { textDocument: { uri: 'file:///repo/Old.java', version: 1 }, edits: [{ range: range(0, 6, 0, 9), newText: 'New' }] },
        { kind: 'rename', oldUri: 'file:///repo/Old.java', newUri: 'file:///repo/New.java' },
      ],
    }, 'file:///repo/Old.java', 1, () => 1),
    (err: unknown) => err instanceof LspWorkspaceEditError && err.code === 'incomplete',
  );

  assert.throws(
    () => validateTextOnlyRenameEdit({
      documentChanges: [
        { textDocument: { uri: 'file:///repo/a.ts', version: 2 }, edits: [{ range: range(0, 0, 0, 1), newText: 'y' }] },
      ],
    }, 'file:///repo/a.ts', 3, () => 3),
    (err: unknown) => err instanceof LspWorkspaceEditError && err.code === 'stale_revision',
  );

  // renameBody must NOT swallow LspWorkspaceEditError into a text-match fallback.
  await assert.rejects(
    () => renameBody({
      renameState: { path: '/repo/a.ts', line: 1, column: 1, symbol: 'foo' },
      targetPayload: { project_folders: ['/repo'] },
      lspRenameEdits: async () => { throw new LspWorkspaceEditError('Stale document revision', 'stale_revision'); },
    }, 'bar', 'foo()\n', false),
    (err: unknown) => err instanceof LspWorkspaceEditError && err.code === 'stale_revision',
  );
});

// ── OT-16.30: Ordered Preview, Apply, Validation & Cancellation ─────────────

test('OT-16.30: previews and executes ordered create, edit, and rename steps in exact order', async () => {
  const disk = new Map<string, string>([
    ['/repo/old.ts', 'export const oldVal = 1;\n'],
  ]);
  const h = makeHarness(disk);
  const plan = parseLspWorkspaceEdit({
    documentChanges: [
      { kind: 'create', uri: 'file:///repo/helper.ts' },
      { textDocument: { uri: 'file:///repo/helper.ts', version: null }, edits: [{ range: range(0, 0), newText: 'export const helper = 42;\n' }] },
      { kind: 'rename', oldUri: 'file:///repo/old.ts', newUri: 'file:///repo/renamed.ts' },
      { textDocument: { uri: 'file:///repo/renamed.ts', version: null }, edits: [{ range: range(0, 0), newText: 'import { helper } from "./helper";\n' }] },
    ],
  });

  const pending = h.serverEdits.runApplyWorkspaceEdit(h.host, h.perf, plan, 'Extract module');
  await nextTick();

  assert.ok(h.preview.current, 'preview dialog opens before any write');
  assert.deepEqual(
    Array.from(h.preview.current.operations, (o: { step: number; kind: string }) => [o.step, o.kind]),
    [[1, 'create'], [2, 'edit'], [3, 'rename'], [4, 'edit']],
  );
  assert.match(String(h.preview.current.note), /Created: helper\.ts/);
  assert.match(String(h.preview.current.note), /Renamed: old\.ts → renamed\.ts/);
  assert.equal(h.writes.length, 0, 'nothing written while preview is open');
  assert.equal(h.mutations.length, 0, 'nothing renamed while preview is open');

  h.preview.current.decide(true);
  assert.equal(await pending, true);

  assert.deepEqual(h.writes.map((w) => [w.path, w.content]), [
    ['/repo/helper.ts', ''],
    ['/repo/helper.ts', 'export const helper = 42;\n'],
    ['/repo/renamed.ts', 'import { helper } from "./helper";\nexport const oldVal = 1;\n'],
  ]);
  assert.deepEqual(h.mutations, [{ op: 'rename', path: '/repo/old.ts', dest_path: '/repo/renamed.ts' }]);
  assert.equal(disk.has('/repo/old.ts'), false);
  assert.equal(disk.get('/repo/helper.ts'), 'export const helper = 42;\n');
  assert.equal(disk.get('/repo/renamed.ts'), 'import { helper } from "./helper";\nexport const oldVal = 1;\n');
  assert.equal(h.getTreeRefreshes(), 1, 'tree refreshes after create/rename');
});

test('OT-16.30: cancelling preview writes zero bytes and performs zero creates or renames', async () => {
  const initialOld = 'export const keep = true;\n';
  const disk = new Map<string, string>([['/repo/old.ts', initialOld]]);
  const h = makeHarness(disk, { tabs: [{ path: '/repo/open.ts', content: 'const a = 1;\n' }] });
  const plan = parseLspWorkspaceEdit({
    documentChanges: [
      { textDocument: { uri: 'file:///repo/open.ts', version: null }, edits: [{ range: range(0, 6, 0, 7), newText: 'b' }] },
      { kind: 'create', uri: 'file:///repo/new.ts' },
      { kind: 'rename', oldUri: 'file:///repo/old.ts', newUri: 'file:///repo/moved.ts' },
    ],
  });

  const pending = h.serverEdits.runApplyWorkspaceEdit(h.host, h.perf, plan, 'Refactor');
  await nextTick();
  assert.ok(h.preview.current);
  h.preview.current.decide(false);

  assert.equal(await pending, false);
  assert.equal(h.writes.length, 0);
  assert.equal(h.mutations.length, 0);
  assert.equal(h.agentEdits.length, 0);
  assert.equal(disk.get('/repo/old.ts'), initialOld);
  assert.equal(disk.has('/repo/new.ts'), false);
  assert.equal(disk.has('/repo/moved.ts'), false);
  assert.equal(h.host.tabs[0].content, 'const a = 1;\n');
});

test('OT-16.30: unsupported operation blocks entire apply before touching any file', async () => {
  const disk = new Map<string, string>([['/repo/a.ts', 'const a = 1;\n'], ['/repo/b.ts', 'const b = 2;\n']]);
  const h = makeHarness(disk);
  const plan = parseLspWorkspaceEdit({
    documentChanges: [
      { textDocument: { uri: 'file:///repo/a.ts', version: null }, edits: [{ range: range(0, 6, 0, 7), newText: 'x' }] },
      { kind: 'delete', uri: 'file:///repo/b.ts' },
    ],
  });

  const ok = await h.serverEdits.runApplyWorkspaceEdit(h.host, h.perf, plan, 'Remove unused file');
  assert.equal(ok, false);
  assert.equal(h.preview.current, null);
  assert.equal(h.writes.length, 0);
  assert.equal(h.mutations.length, 0);
  assert.equal(disk.get('/repo/a.ts'), 'const a = 1;\n');
  assert.ok(h.toastLog.some((t) => t.startsWith('err:') && /delete/i.test(t)));
});

test('OT-16.30: existing create or rename destination without overwrite blocks entire apply', async () => {
  // 1) Create onto existing file without overwrite -> blocked before touching open tab or disk.
  const disk1 = new Map<string, string>([['/repo/existing.ts', 'important();\n']]);
  const h1 = makeHarness(disk1, { tabs: [{ path: '/repo/a.ts', content: 'const a = 1;\n' }] });
  const createPlan = parseLspWorkspaceEdit({
    documentChanges: [
      { textDocument: { uri: 'file:///repo/a.ts', version: null }, edits: [{ range: range(0, 6, 0, 7), newText: 'z' }] },
      { kind: 'create', uri: 'file:///repo/existing.ts' },
    ],
  });
  assert.equal(await h1.serverEdits.runApplyWorkspaceEdit(h1.host, h1.perf, createPlan, 'Create conflict'), false);
  assert.equal(h1.preview.current, null);
  assert.equal(h1.writes.length, 0);
  assert.equal(h1.agentEdits.length, 0);
  assert.equal(disk1.get('/repo/existing.ts'), 'important();\n');
  assert.ok(h1.toastLog.some((t) => t.includes('destination already exists')));

  // 2) Create with overwrite: true -> allowed after preview confirmation.
  const createOverwritePlan = parseLspWorkspaceEdit({
    documentChanges: [
      { kind: 'create', uri: 'file:///repo/existing.ts', options: { overwrite: true } },
      { textDocument: { uri: 'file:///repo/existing.ts', version: null }, edits: [{ range: range(0, 0), newText: 'fresh();\n' }] },
    ],
  });
  const pendingOverwrite = h1.serverEdits.runApplyWorkspaceEdit(h1.host, h1.perf, createOverwritePlan, 'Overwrite');
  await nextTick();
  assert.ok(h1.preview.current);
  assert.equal(h1.preview.current.operations[0].overwrite, true);
  h1.preview.current.decide(true);
  assert.equal(await pendingOverwrite, true);
  assert.equal(disk1.get('/repo/existing.ts'), 'fresh();\n');

  // 3) Rename onto existing destination without overwrite -> blocked before touching any file.
  const disk2 = new Map<string, string>([
    ['/repo/src.ts', 'export const s = 1;\n'],
    ['/repo/dest.ts', 'export const keep = 2;\n'],
  ]);
  const h2 = makeHarness(disk2);
  const renameConflict = parseLspWorkspaceEdit({
    documentChanges: [
      { textDocument: { uri: 'file:///repo/src.ts', version: null }, edits: [{ range: range(0, 13, 0, 14), newText: 't' }] },
      { kind: 'rename', oldUri: 'file:///repo/src.ts', newUri: 'file:///repo/dest.ts' },
    ],
  });
  assert.equal(await h2.serverEdits.runApplyWorkspaceEdit(h2.host, h2.perf, renameConflict, 'Rename conflict'), false);
  assert.equal(h2.preview.current, null);
  assert.equal(h2.writes.length, 0);
  assert.equal(h2.mutations.length, 0);
  assert.equal(disk2.get('/repo/src.ts'), 'export const s = 1;\n');
  assert.equal(disk2.get('/repo/dest.ts'), 'export const keep = 2;\n');

  // 4) Destination appears on disk while preview is open -> blocked before touching file #1.
  const disk3 = new Map<string, string>([['/repo/a.ts', 'const a = 1;\n']]);
  const h3 = makeHarness(disk3);
  const racePlan = parseLspWorkspaceEdit({
    documentChanges: [
      { textDocument: { uri: 'file:///repo/a.ts', version: null }, edits: [{ range: range(0, 6, 0, 7), newText: 'b' }] },
      { kind: 'create', uri: 'file:///repo/new.ts' },
    ],
  });
  const pendingRace = h3.serverEdits.runApplyWorkspaceEdit(h3.host, h3.perf, racePlan, 'Race create');
  await nextTick();
  assert.ok(h3.preview.current);
  disk3.set('/repo/new.ts', 'created concurrently\n');
  h3.preview.current.decide(true);
  assert.equal(await pendingRace, false);
  assert.equal(h3.writes.length, 0, 'earlier edit to a.ts must not run when create destination appeared');
  assert.equal(disk3.get('/repo/a.ts'), 'const a = 1;\n');
});

test('OT-16.30: stale document revision blocks entire apply both before preview and after preview confirmation', async () => {
  // 1) Stale revision detected up front (expected v2, current v3): blocks before preview & writes nothing.
  const disk = new Map<string, string>([['/repo/other.ts', 'export const o = 1;\n']]);
  const versions = new Map<string, number | null>([['/repo/open.ts', 3]]);
  const h1 = makeHarness(disk, { tabs: [{ path: '/repo/open.ts', content: 'const v = 1;\n' }], versions });
  const stalePlan = parseLspWorkspaceEdit({
    documentChanges: [
      { textDocument: { uri: 'file:///repo/other.ts', version: null }, edits: [{ range: range(0, 13, 0, 14), newText: 'p' }] },
      { textDocument: { uri: 'file:///repo/open.ts', version: 2 }, edits: [{ range: range(0, 6, 0, 7), newText: 'w' }] },
    ],
  });
  assert.equal(await h1.serverEdits.runApplyWorkspaceEdit(h1.host, h1.perf, stalePlan, 'Stale edit'), false);
  assert.equal(h1.preview.current, null);
  assert.equal(h1.writes.length, 0);
  assert.equal(h1.agentEdits.length, 0);
  assert.ok(h1.toastLog.some((t) => /expected revision 2/i.test(t)));

  // 2) Revision matches at preview time (v3), then advances to v4 before Apply -> blocks entire apply!
  const versions2 = new Map<string, number | null>([['/repo/open.ts', 3]]);
  const h2 = makeHarness(new Map(disk), { tabs: [{ path: '/repo/open.ts', content: 'const v = 1;\n' }], versions: versions2 });
  const freshPlan = parseLspWorkspaceEdit({
    documentChanges: [
      { textDocument: { uri: 'file:///repo/other.ts', version: null }, edits: [{ range: range(0, 13, 0, 14), newText: 'p' }] },
      { textDocument: { uri: 'file:///repo/open.ts', version: 3 }, edits: [{ range: range(0, 6, 0, 7), newText: 'w' }] },
    ],
  });
  const pending = h2.serverEdits.runApplyWorkspaceEdit(h2.host, h2.perf, freshPlan, 'Revision drift');
  await nextTick();
  assert.ok(h2.preview.current);
  versions2.set('/repo/open.ts', 4);
  h2.preview.current.decide(true);
  assert.equal(await pending, false);
  assert.equal(h2.writes.length, 0, 'other.ts must not be written once open.ts revision drifted');
  assert.equal(h2.agentEdits.length, 0);
});

test('OT-16.30: runLspAction rejects code actions whose WorkspaceEdit contains unsupported delete', async () => {
  const disk = new Map<string, string>([['/repo/a.ts', 'const a = 1;\n']]);
  const h = makeHarness(disk);
  const raw: RawAction[] = [
    {
      title: 'Delete and rewrite',
      kind: 'refactor.rewrite',
      edit: {
        documentChanges: [
          { textDocument: { uri: 'file:///repo/a.ts', version: null }, edits: [{ range: range(0, 6, 0, 7), newText: 'b' }] },
          { kind: 'delete', uri: 'file:///repo/old.ts' },
        ],
      },
    },
  ];
  const [action] = lspActionsFrom(raw, { request: async () => null }, { canResolve: false, commands: false });
  assert.equal(await h.serverEdits.runLspAction(h.host, h.perf, action), false);
  assert.equal(h.writes.length, 0);
  assert.equal(h.preview.current, null);
  assert.ok(h.toastLog.some((t) => /delete/i.test(t)));
});

// ── OT-16.04: Multi-Region Multi-File Edit Previews ─────────────────────────

test('OT-16.04: two distant changed regions both appear first without unchanged context marked as removals/insertions', () => {
  const lines = Array.from({ length: 100 }, (_, i) => `const line${i + 1} = ${i + 1};`);
  const before = `${lines.join('\n')}\n`;
  const next = lines.slice();
  next[2] = 'const line3 = 300; // top change';
  next[94] = 'const line95 = 9500; // bottom change';
  const after = `${next.join('\n')}\n`;

  const diff = extractChangedRegions(before, after);
  assert.equal(diff.regions.length, 2, 'two distinct regions extracted');
  assert.equal(diff.previewRegions.length, 2, 'both changed regions shown first');
  assert.equal(diff.hiddenRegionCount, 0);
  assert.equal(diff.truncated, false);
  assert.equal(diff.regions[0].startLine, 3);
  assert.equal(diff.regions[1].startLine, 95);

  const allDiffLines = diff.regions.flatMap((r) => r.lines);
  assert.deepEqual(allDiffLines, [
    { kind: 'remove', oldLine: 3, text: 'const line3 = 3;' },
    { kind: 'add', newLine: 3, text: 'const line3 = 300; // top change' },
    { kind: 'remove', oldLine: 95, text: 'const line95 = 95;' },
    { kind: 'add', newLine: 95, text: 'const line95 = 9500; // bottom change' },
  ]);
  assert.equal(allDiffLines.some((l) => l.text === 'const line50 = 50;'), false, 'unchanged middle lines never shown as removals/insertions');

  // Even when contextLines > 0, unchanged lines are tagged `context`, never `remove` or `add`.
  const withCtx = extractChangedRegions(before, after, { contextLines: 1 });
  assert.equal(withCtx.regions.length, 2);
  for (const r of withCtx.regions) {
    for (const ln of r.lines) {
      if (ln.text === 'const line2 = 2;' || ln.text === 'const line4 = 4;' || ln.text === 'const line94 = 94;' || ln.text === 'const line96 = 96;') {
        assert.equal(ln.kind, 'context');
      }
    }
  }
});

test('OT-16.04: when region 1 is large and region 2 is distant, both regions still appear first with hidden count and full diff', () => {
  const lines = Array.from({ length: 120 }, (_, i) => `row_${i + 1}();`);
  const before = `${lines.join('\n')}\n`;
  const next = lines.slice();
  for (let i = 1; i <= 15; i++) next[i] = `updated_row_${i + 1}();`;
  next[109] = 'updated_tail_110();';
  const after = `${next.join('\n')}\n`;

  const diff = extractChangedRegions(before, after, { maxPreviewLines: 12, maxPreviewRegions: 4 });
  assert.equal(diff.regions.length, 2);
  assert.equal(diff.previewRegions.length, 2, 'both changed regions are visible in compact preview');
  assert.equal(diff.previewRegions[1].startLine, 110, 'second distant region is not pushed out by large first region');
  assert.equal(diff.truncated, true);
  assert.ok(diff.hiddenLineCount > 0, 'states how many lines are hidden');
  assert.equal(diff.regions[0].lines.length, 30, 'full diff retains every removed and added line in region 1');
});

test('OT-16.04: file with many changed regions states exact hidden count and preserves full diff', () => {
  const lines = Array.from({ length: 90 }, (_, i) => `item(${i + 1});`);
  const before = `${lines.join('\n')}\n`;
  const next = lines.slice();
  const editedIndices = [2, 12, 22, 32, 42, 52, 62, 72];
  for (const idx of editedIndices) next[idx] = `renamedItem(${idx + 1});`;
  const after = `${next.join('\n')}\n`;

  const diff = extractChangedRegions(before, after, { maxPreviewRegions: 3, maxPreviewLines: 20 });
  assert.equal(diff.regions.length, 8);
  assert.equal(diff.previewRegions.length, 3);
  assert.equal(diff.hiddenRegionCount, 5);
  assert.equal(diff.hiddenLineCount, 10);
  assert.equal(diff.truncated, true);
  assert.deepEqual(diff.regions.map((r) => r.startLine), editedIndices.map((i) => i + 1));
});

test('OT-16.04: pure deletions and pure insertions emit only remove or add lines without phantom pairs', () => {
  const delDiff = extractChangedRegions('a\nb\nc\n', 'a\nc\n');
  assert.deepEqual(delDiff.regions[0].lines, [{ kind: 'remove', oldLine: 2, text: 'b' }]);

  const addDiff = extractChangedRegions('a\nc\n', 'a\nb1\nb2\nc\n');
  assert.deepEqual(addDiff.regions[0].lines, [
    { kind: 'add', newLine: 2, text: 'b1' },
    { kind: 'add', newLine: 3, text: 'b2' },
  ]);
});

test('OT-16.04: multi-file edit preview exposes per-region diff and hidden counts before Apply', async () => {
  const file1Lines = Array.from({ length: 80 }, (_, i) => `const a${i + 1} = ${i + 1};`);
  const file2Lines = Array.from({ length: 90 }, (_, i) => `const b${i + 1} = ${i + 1};`);
  const disk = new Map<string, string>([
    ['/repo/f1.ts', `${file1Lines.join('\n')}\n`],
    ['/repo/f2.ts', `${file2Lines.join('\n')}\n`],
  ]);
  const h = makeHarness(disk);

  const plan: ParsedLspWorkspaceEdit = parseLspWorkspaceEdit({
    changes: {
      'file:///repo/f1.ts': [
        { range: range(1, 0, 1, file1Lines[1].length), newText: 'const a2 = 222;' },
        { range: range(69, 0, 69, file1Lines[69].length), newText: 'const a70 = 7000;' },
      ],
      'file:///repo/f2.ts': [5, 15, 25, 35, 45, 55, 65].map((l) => ({
        range: range(l, 0, l, file2Lines[l].length),
        newText: `const b${l + 1} = ${(l + 1) * 10};`,
      })),
    },
  });

  const pending = h.serverEdits.runApplyWorkspaceEdit(h.host, h.perf, plan, 'Multi-file refactor');
  await nextTick();

  const p = h.preview.current;
  assert.ok(p);
  assert.equal(p.operations.length, 2);
  const op1 = p.operations[0];
  const op2 = p.operations[1];
  assert.equal(op1.kind, 'edit');
  assert.equal(op1.diff.regions.length, 2);
  assert.equal(op1.diff.previewRegions.length, 2, 'file 1 shows both distant changed regions');
  assert.equal(op1.diff.truncated, false);
  assert.equal(op1.diff.regions.flatMap((r: { lines: Array<{ text: string }> }) => r.lines).some((l: { text: string }) => l.text.includes('a35')), false);

  assert.equal(op2.kind, 'edit');
  assert.equal(op2.diff.regions.length, 7);
  assert.equal(op2.diff.truncated, true, 'file 2 flags truncation when > maxPreviewRegions');
  assert.equal(op2.diff.hiddenRegionCount, 7 - op2.diff.previewRegions.length);
  assert.ok(op2.diff.hiddenRegionCount > 0);

  p.decide(false);
  assert.equal(await pending, false);
  assert.equal(h.writes.length, 0);
});

test('OT-16.04: changedLines omits unchanged middle lines and diskWriteNote includes renamed files', () => {
  const before = 'a\nb\nc\nd\ne\nf\n';
  const after = 'a\nB\nc\nd\nE\nf\n';
  assert.deepEqual(changedLines(before, after), [
    { line: 2, before: 'b', after: 'B' },
    { line: 5, before: 'e', after: 'E' },
  ]);
  assert.equal(
    diskWriteNote(['/repo/a.ts'], ['/repo/new.ts'], true, ['old.ts → moved.ts']),
    'Written to disk: a.ts (Local History keeps the previous version). Created: new.ts. Renamed: old.ts → moved.ts. ⌘Z undoes only the open tabs.',
  );
});

test('OT-16.04: large diff (>800 changed lines) anchor fallback still separates regions without marking unique unchanged lines as removed/added', () => {
  const beforeLines: string[] = [];
  const afterLines: string[] = [];
  for (let i = 0; i < 450; i++) {
    beforeLines.push(`old_top_${i}();`);
    afterLines.push(`new_top_${i}();`);
  }
  beforeLines.push('const UNIQUE_ANCHOR_MIDDLE = "keep_me_untouched";');
  afterLines.push('const UNIQUE_ANCHOR_MIDDLE = "keep_me_untouched";');
  for (let i = 0; i < 450; i++) {
    beforeLines.push(`old_bottom_${i}();`);
    afterLines.push(`new_bottom_${i}();`);
  }
  const diff = extractChangedRegions(`${beforeLines.join('\n')}\n`, `${afterLines.join('\n')}\n`);
  assert.equal(diff.regions.length, 2, 'unique anchor splits massive diff into two distinct regions');
  assert.equal(diff.previewRegions.length, 2, 'both regions still appear first');
  assert.equal(diff.truncated, true);
  assert.equal(
    diff.regions.flatMap((r) => r.lines).some((l) => l.text.includes('UNIQUE_ANCHOR_MIDDLE')),
    false,
    'unique unchanged anchor line is never emitted as a removal or insertion',
  );
});

test('OT-16.04 & OT-16.30: IdeRenameModal preview helpers format hidden regions, toggle full diff, and preserve ordered ops', () => {
  const fns = componentFunctions(
    new URL('../src/modules/ide/editor/IdeRenameModal.svelte', import.meta.url),
    ['hiddenDiffSummary', 'toggleDiff', 'previewOperationsOf', 'touchedFileCount'],
    { plural, expandedDiffs: {} as Record<string, boolean> },
  );
  assert.equal(
    fns.hiddenDiffSummary({ regions: [], previewRegions: [], hiddenRegionCount: 3, hiddenLineCount: 8, truncated: true }),
    '+3 more changed regions hidden (8 lines)',
  );
  assert.equal(
    fns.hiddenDiffSummary({ regions: [], previewRegions: [], hiddenRegionCount: 0, hiddenLineCount: 12, truncated: true }),
    '+12 more changed lines hidden',
  );
  fns.toggleDiff('op-1');
  assert.equal(fns.expandedDiffs['op-1'], true);
  fns.toggleDiff('op-1');
  assert.equal(fns.expandedDiffs['op-1'], false);

  const ops = fns.previewOperationsOf({
    title: 'Move & edit',
    files: [],
    operations: [
      { id: 'op-1', step: 1, kind: 'create', path: '/repo/helper.ts' },
      { id: 'op-2', step: 2, kind: 'rename', path: '/repo/new.ts', oldPath: '/repo/old.ts', newPath: '/repo/new.ts' },
    ],
    decide() {},
  });
  assert.equal(ops.length, 2);
  assert.equal(fns.touchedFileCount(ops), 3);
});

test('OT-16.30: open-buffer edit during deferred disk preflight aborts with ZERO writes', async () => {
  const disk = new Map<string, string>([['/repo/b.ts', 'const b = 1;\n']]);
  const versions = new Map<string, number | null>([['/repo/a.ts', 1]]);
  let bReads = 0;
  const holdBPreflight = deferred<void>();
  const h = makeHarness(disk, {
    tabs: [{ path: '/repo/a.ts', content: 'abc\n' }],
    versions,
    onBeforeGet: async (path) => {
      if (path === '/repo/b.ts') {
        bReads += 1;
        // Read #1 is initial preview snapshot; Read #2 is post-confirmation verifyFreshBeforeApply!
        if (bReads === 2) await holdBPreflight.promise;
      }
    },
  });

  const plan = parseLspWorkspaceEdit({
    documentChanges: [
      { textDocument: { uri: 'file:///repo/a.ts', version: 1 }, edits: [{ range: range(0, 0, 0, 1), newText: 'Z' }] },
      { textDocument: { uri: 'file:///repo/b.ts', version: null }, edits: [{ range: range(0, 6, 0, 7), newText: 'q' }] },
    ],
  });

  const pending = h.serverEdits.runApplyWorkspaceEdit(h.host, h.perf, plan, 'Replace first char');
  await nextTick();
  assert.ok(h.preview.current, 'preview modal must open for multi-file edit');
  h.preview.current.decide(true);
  await nextTick();
  assert.equal(bReads, 2, 'preflight verification must be holding on closed B disk read');

  // While B's disk verification read is pending, user edits open A from `abc` to `Xabc` and bumps version to 2.
  h.perf.recordEdit(h.host, '/repo/a.ts', 'Xabc\n');
  versions.set('/repo/a.ts', 2);

  // Finish B's disk read with the original unchanged disk hash.
  holdBPreflight.resolve();

  assert.equal(await pending, false, 'apply must abort after revalidating open buffers post-disk-read');
  assert.equal(h.writes.length, 0, 'zero disk writes allowed when open A changed during preflight');
  assert.equal(h.mutations.length, 0, 'zero fs mutations allowed');
  assert.equal(h.agentEdits.length, 0, 'zero open-tab edits allowed');
  assert.equal(h.perf.getBuffer(h.host, '/repo/a.ts'), 'Xabc\n', 'X must never be overwritten by v1 offsets');
  assert.equal(disk.get('/repo/b.ts'), 'const b = 1;\n');
});

test('OT-16.30: intervening edit to open tab during an earlier step blocks applying later step to that tab', async () => {
  const disk = new Map<string, string>([['/repo/b.ts', 'const b = 1;\n']]);
  const versions = new Map<string, number | null>([['/repo/a.ts', 1]]);
  const holdBPut = deferred<void>();
  const h = makeHarness(disk, {
    tabs: [{ path: '/repo/a.ts', content: 'abc\n' }],
    versions,
    onBeforePut: async (path) => {
      if (path === '/repo/b.ts') await holdBPut.promise;
    },
  });

  const plan = parseLspWorkspaceEdit({
    documentChanges: [
      { textDocument: { uri: 'file:///repo/b.ts', version: null }, edits: [{ range: range(0, 6, 0, 7), newText: 'q' }] },
      { textDocument: { uri: 'file:///repo/a.ts', version: 1 }, edits: [{ range: range(0, 0, 0, 1), newText: 'Z' }] },
    ],
  });

  const pending = h.serverEdits.runApplyWorkspaceEdit(h.host, h.perf, plan, 'Two-step edit');
  await nextTick();
  assert.ok(h.preview.current);
  h.preview.current.decide(true);
  await nextTick();

  // While step 1's write to B is in flight, user types into A.
  h.perf.recordEdit(h.host, '/repo/a.ts', 'Xabc\n');
  versions.set('/repo/a.ts', 2);
  holdBPut.resolve();

  assert.equal(await pending, false, 'later step targeting A must abort when A changed mid-apply');
  assert.equal(h.agentEdits.length, 0, 'A must not receive stale v1 offset replacement');
  assert.equal(h.perf.getBuffer(h.host, '/repo/a.ts'), 'Xabc\n');
});

test('OT-16.04: Myers fallback preserves repeated identical unchanged middle lines without unique anchors', () => {
  // Exact Codex reproduction: 205 old-a lines, 5 identical unchanged lines, 205 old-b lines
  // (total edits = 820 > MAX_D = 800, and ZERO unique anchors exist!).
  const beforeLines: string[] = [];
  const afterLines: string[] = [];
  for (let i = 0; i < 205; i++) {
    beforeLines.push(`old_a_line_${i}`);
    afterLines.push(`new_a_line_${i}`);
  }
  for (let i = 0; i < 5; i++) {
    beforeLines.push('unchanged_repeated_line');
    afterLines.push('unchanged_repeated_line');
  }
  for (let i = 0; i < 205; i++) {
    beforeLines.push(`old_b_line_${i}`);
    afterLines.push(`new_b_line_${i}`);
  }

  const diff = extractChangedRegions(`${beforeLines.join('\n')}\n`, `${afterLines.join('\n')}\n`);
  assert.equal(diff.regions.length, 2, 'must preserve exactly two changed regions separated by the 5 repeated unchanged lines');
  assert.equal(diff.regions[0].oldStart, 1);
  assert.equal(diff.regions[0].oldCount, 205);
  assert.equal(diff.regions[1].oldStart, 211);
  assert.equal(diff.regions[1].oldCount, 205);
  const touchedRepeated = diff.regions.flatMap((r) => r.lines).filter((l) => l.text === 'unchanged_repeated_line');
  assert.equal(touchedRepeated.length, 0, 'zero edits must be emitted for any of the five unchanged repeated middle lines');

  // Also verify multiple separate repeated unchanged runs (3 replaced blocks separated by two 5-line identical runs).
  const before3 = [
    ...Array.from({ length: 160 }, (_, i) => `old_1_${i}`),
    ...Array.from({ length: 5 }, () => 'shared_block_line'),
    ...Array.from({ length: 160 }, (_, i) => `old_2_${i}`),
    ...Array.from({ length: 5 }, () => 'shared_block_line'),
    ...Array.from({ length: 160 }, (_, i) => `old_3_${i}`),
  ].join('\n');
  const after3 = [
    ...Array.from({ length: 160 }, (_, i) => `new_1_${i}`),
    ...Array.from({ length: 5 }, () => 'shared_block_line'),
    ...Array.from({ length: 160 }, (_, i) => `new_2_${i}`),
    ...Array.from({ length: 5 }, () => 'shared_block_line'),
    ...Array.from({ length: 160 }, (_, i) => `new_3_${i}`),
  ].join('\n');
  const diff3 = extractChangedRegions(`${before3}\n`, `${after3}\n`);
  assert.equal(diff3.regions.length, 3, 'all 3 replaced blocks separated by repeated equal runs remain distinct');
  assert.equal(diff3.regions.flatMap((r) => r.lines).filter((l) => l.text === 'shared_block_line').length, 0);
});

test('OT-16.30 R2-1: typing into open destination B during deferred overwrite-rename delete retains B live buffer and aborts before rename', async () => {
  const disk = new Map<string, string>([
    ['/repo/a.ts', 'export const fromA = 1;\n'],
    ['/repo/b.ts', 'export const oldB = 2;\n'],
  ]);
  const holdDeleteB = deferred<void>();
  let deleteStarted = false;
  const h = makeHarness(disk, {
    tabs: [{ path: '/repo/b.ts', content: 'export const oldB = 2;\n' }],
    onBeforeMutate: async (op, path) => {
      if (op === 'delete' && path === '/repo/b.ts') {
        deleteStarted = true;
        await holdDeleteB.promise;
      }
    },
  });

  const plan = parseLspWorkspaceEdit({
    documentChanges: [
      { kind: 'rename', oldUri: 'file:///repo/a.ts', newUri: 'file:///repo/b.ts', options: { overwrite: true } },
    ],
  });
  assert.equal(plan.error, undefined);

  const pending = h.serverEdits.runApplyWorkspaceEdit(h.host, h.perf, plan, 'Rename A over B');
  await nextTick();
  assert.ok(h.preview.current, 'preview opens before overwrite rename');
  h.preview.current.decide(true);

  while (!deleteStarted) await nextTick();
  // User types into open tab B while delete response is still held!
  h.perf.recordEdit(h.host, '/repo/b.ts', 'export const oldB = 2;\nexport const typedDuringDelete = 99;\n');
  holdDeleteB.resolve();

  assert.equal(await pending, false, 'overwrite rename must abort with recoverable conflict when B changed during delete');
  assert.equal(h.mutations.some((m) => m.op === 'rename'), false, 'rename of A -> B must NOT run after B drifted');
  assert.equal(disk.get('/repo/a.ts'), 'export const fromA = 1;\n', 'source A remains untouched');
  const keptB = h.host.tabs.find((t: { path: string }) => t.path === '/repo/b.ts');
  assert.ok(keptB, 'open tab B must NOT be removed when user typed into it during deferred delete');
  assert.equal(keptB.dirty, true, 'kept tab B must stay dirty so the user can save their edits');
  assert.equal(
    h.perf.getBuffer(h.host, '/repo/b.ts'),
    'export const oldB = 2;\nexport const typedDuringDelete = 99;\n',
    'newly typed keystrokes in B must be preserved verbatim',
  );
});

test('OT-16.30 R2-2: non-boolean overwrite or ignoreIfExists options block create and rename against existing destination before preview or mutation', async () => {
  // 1) Rename with string "false" overwrite must fail parsing and block apply completely.
  const badRename = parseLspWorkspaceEdit({
    documentChanges: [
      { kind: 'rename', oldUri: 'file:///repo/a.ts', newUri: 'file:///repo/b.ts', options: { overwrite: 'false' } },
    ],
  });
  assert.ok(badRename.error && /non-boolean overwrite/i.test(badRename.error));
  assert.equal(badRename.unsupported.length, 1);

  const disk1 = new Map<string, string>([
    ['/repo/a.ts', 'export const a = 1;\n'],
    ['/repo/b.ts', 'export const keepB = 2;\n'],
  ]);
  const h1 = makeHarness(disk1);
  assert.equal(await h1.serverEdits.runApplyWorkspaceEdit(h1.host, h1.perf, badRename, 'Malformed rename'), false);
  assert.equal(h1.preview.current, null, 'must block before opening preview');
  assert.equal(h1.mutations.length, 0);
  assert.equal(h1.writes.length, 0);
  assert.equal(disk1.get('/repo/b.ts'), 'export const keepB = 2;\n', 'existing B untouched');

  // 2) Create with string "false" overwrite against existing destination must block completely.
  const badCreate = parseLspWorkspaceEdit({
    documentChanges: [
      { kind: 'create', uri: 'file:///repo/b.ts', options: { overwrite: 'false' } },
      { textDocument: { uri: 'file:///repo/b.ts', version: null }, edits: [{ range: range(0, 0), newText: 'wiped\n' }] },
    ],
  });
  assert.ok(badCreate.error && /non-boolean overwrite/i.test(badCreate.error));
  assert.equal(badCreate.unsupported.length, 1);

  const disk2 = new Map<string, string>([['/repo/b.ts', 'export const precious = true;\n']]);
  const h2 = makeHarness(disk2);
  assert.equal(await h2.serverEdits.runApplyWorkspaceEdit(h2.host, h2.perf, badCreate, 'Malformed create'), false);
  assert.equal(h2.preview.current, null);
  assert.equal(h2.writes.length, 0);
  assert.equal(disk2.get('/repo/b.ts'), 'export const precious = true;\n');

  // 3) Non-boolean ignoreIfExists and non-object options must also block.
  const badIgnoreCreate = parseLspWorkspaceEdit({
    documentChanges: [{ kind: 'create', uri: 'file:///repo/b.ts', options: { ignoreIfExists: 'true' } }],
  });
  assert.ok(badIgnoreCreate.error && /non-boolean ignoreIfExists/i.test(badIgnoreCreate.error));

  const badIgnoreRename = parseLspWorkspaceEdit({
    documentChanges: [{ kind: 'rename', oldUri: 'file:///repo/a.ts', newUri: 'file:///repo/b.ts', options: { ignoreIfExists: 1 } }],
  });
  assert.ok(badIgnoreRename.error && /non-boolean ignoreIfExists/i.test(badIgnoreRename.error));

  const badOptionsObj = parseLspWorkspaceEdit({
    documentChanges: [{ kind: 'rename', oldUri: 'file:///repo/a.ts', newUri: 'file:///repo/b.ts', options: 'overwrite' }],
  });
  assert.ok(badOptionsObj.error && /invalid options/i.test(badOptionsObj.error));
});

test('OT-16.04 R2-1: 60 blocks of 20 identical old lines separated by // keep yields 60 regions, 58 hidden, and zero separator edits', () => {
  const blocksBefore: string[] = [];
  const blocksAfter: string[] = [];
  for (let b = 0; b < 60; b++) {
    if (b > 0) {
      blocksBefore.push('// keep');
      blocksAfter.push('// keep');
    }
    for (let i = 0; i < 20; i++) {
      blocksBefore.push('old');
      blocksAfter.push('new');
    }
  }
  const before = `${blocksBefore.join('\n')}\n`;
  const after = `${blocksAfter.join('\n')}\n`;

  const diff = extractChangedRegions(before, after);
  assert.equal(diff.regions.length, 60, 'must keep all 60 separate regions');
  assert.equal(diff.previewRegions.length, 2, 'compact preview shows first 2 regions');
  assert.equal(diff.hiddenRegionCount, 58, 'must report 58 hidden regions');
  assert.equal(diff.truncated, true);

  const separatorEdits = diff.regions.flatMap((r) => r.lines).filter((l) => l.text === '// keep');
  assert.equal(separatorEdits.length, 0, 'zero edits may be emitted for unchanged // keep separators');
  for (let idx = 0; idx < diff.regions.length; idx++) {
    const r = diff.regions[idx];
    assert.equal(r.oldCount, 20);
    assert.equal(r.newCount, 20);
    assert.equal(r.lines.filter((l) => l.kind === 'remove' && l.text === 'old').length, 20);
    assert.equal(r.lines.filter((l) => l.kind === 'add' && l.text === 'new').length, 20);
  }
});
