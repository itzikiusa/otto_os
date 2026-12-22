// Workflows keeps itself current: the All tab follows runs (a start, an end, a
// wait — not every step), and the open editor follows a save made elsewhere
// without touching unsaved edits.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { componentFunctions } from './componentFunctions.ts';
import { deferred, loadSource } from './sourceHarness.ts';
import { RunCues } from '../src/modules/workflows/list/runCues.ts';

const page = new URL('../src/modules/workflows/WorkflowsPage.svelte', import.meta.url);
const editor = new URL('../src/modules/workflows/editor/EditorPage.svelte', import.meta.url);

test('a run changes its row when it starts, waits and ends, not on every step', () => {
  const cues = new RunCues();
  const ev = (extra: object) => ({ type: 'workflow_run_updated', run_id: 'r1', status: 'running', ...extra });
  assert.equal(cues.changed(ev({ status: 'pending' })), true, 'a run nobody saw yet');
  assert.equal(cues.changed(ev({ overview: { state: 'working' } })), true, 'started');
  assert.equal(cues.changed(ev({ nodes_done: 1, overview: { state: 'working' } })), false, 'a step');
  assert.equal(cues.changed(ev({ nodes_done: 2, overview: { state: 'working' } })), false, 'a step');
  assert.equal(cues.changed(ev({ waiting_approval: true, overview: { state: 'needs_you', attention: [{}] } })), true, 'waits on a person');
  assert.equal(cues.changed(ev({ nodes_done: 3, overview: { state: 'working', attention: [] } })), true, 'answered');
  assert.equal(cues.changed(ev({ status: 'success', overview: { state: 'done' } })), true, 'ended');
  assert.equal(cues.changed(ev({ run_id: 'r2' })), true, 'another run');
});

function list(answer: () => Promise<unknown>) {
  return componentFunctions(page, ['load'], {
    ws: { currentId: 'W' }, workflows: [{ id: 'a', running_count: 0 }], loadSeq: 0, loadedAt: 1, loading: false,
    WORKFLOWS_SWR_MS: 15_000, loadedWs: 'W', loadAc: null, AbortController, error: null, loadErrorText: String,
    api: { get: answer },
  });
}

test('a background refresh of the list shows no loading state and keeps the rows when it fails', async () => {
  const slow = deferred<unknown[]>();
  const ok = list(() => slow.promise);
  const pending = ok.load(true, true);
  assert.equal(ok.loading, false, 'quiet');
  slow.resolve([{ id: 'a', running_count: 1 }]);
  assert.notEqual(await pending, false);
  assert.equal(ok.workflows[0].running_count, 1);

  const bad = list(() => Promise.reject(new Error('offline')));
  assert.equal(await bad.load(true, true), false, 'the poller backs off');
  assert.equal(bad.error, null);
  assert.equal(bad.workflows.length, 1);
});

test('a background refresh that overtakes the first load settles it', async () => {
  const first = deferred<unknown[]>();
  let n = 0;
  const l = list(() => (++n === 1 ? first.promise : Promise.resolve([{ id: 'b' }])));
  l.loadedWs = '';
  const a = l.load(true);
  assert.equal(l.loading, true);
  await l.load(true, true);
  assert.equal(l.loading, false);
  first.resolve([]);
  await a;
  assert.equal(l.workflows[0].id, 'b');
});

// ---- the editor ------------------------------------------------------------

const node = (id: string) => ({ id, kind: 'delay', name: id, params: {} });
const saved = (version: number, ids: string[], extra: object = {}) => ({
  id: 'a', workspace_id: 'W', name: 'Flow', description: '', instructions: '', version, updated_at: `t${version}`,
  graph: { nodes: ids.map(node), edges: [] }, ...extra,
});
function editing(answer: () => Promise<unknown>, state: Record<string, unknown> = {}) {
  const versionReads: number[] = [];
  const ctx = componentFunctions(editor, ['apply', 'keepSelection', 'dropGoneSelection'], {
    wf: saved(4, ['s1', 's2']), graph: saved(4, ['s1', 's2']).graph, hasUnsaved: false, busy: false,
    selectedId: 's2', selectedEdgeId: null, phone: false, phoneDraft: null, phoneDraftDirty: false, panel: null,
    instructions: '', dirty: false, editSeq: 0, rawDrafts: {}, conflictTheirs: null, issues: [], blockers: [], histVer: 0,
    history: { reset() {} }, structuredClone, ...state,
  });
  const { SavedElsewhere } = loadSource(new URL('../src/modules/workflows/editor/savedElsewhere.svelte.ts', import.meta.url), {
    svelte: { untrack: (fn: () => unknown) => fn() }, '../../../lib/api/client': { api: { bg: { get: answer } } },
    '../../../lib/resourceSync.svelte': { useResourceSync() {} },
  });
  const follower = new SavedElsewhere({
    current: () => ctx.wf, busy: () => ctx.busy, unsaved: () => ctx.hasUnsaved,
    show: (w: unknown) => { ctx.apply(w); ctx.keepSelection(w); },
    rename: (w: { name: string }) => { ctx.wf = { ...ctx.wf, name: w.name }; },
    added: () => { if (ctx.panel === 'versions') versionReads.push(1); },
  });
  ctx.followSaved = () => follower.follow();
  return { ctx, follower, versionReads };
}

test('a save made elsewhere shows in an unedited editor and keeps the selected step', async () => {
  const { ctx, follower } = editing(async () => saved(5, ['s1', 's2', 's3']));
  await ctx.followSaved();
  assert.equal(ctx.wf.version, 5);
  assert.equal(ctx.graph.nodes.length, 3);
  assert.equal(ctx.selectedId, 's2');
  assert.equal(follower.offered, null);
});

test('a selected step that is gone from the saved version is deselected', async () => {
  const { ctx } = editing(async () => saved(5, ['s1']));
  await ctx.followSaved();
  assert.equal(ctx.selectedId, null);
});

test('the same version changes nothing', async () => {
  const { ctx } = editing(async () => saved(4, ['s1', 's2']));
  const graph = ctx.graph;
  await ctx.followSaved();
  assert.equal(ctx.graph, graph);
});

test('unsaved edits stay, on their old base version, and the newer save is offered', async () => {
  const { ctx, follower } = editing(async () => saved(5, ['s1', 's9'], { name: 'Renamed' }), { hasUnsaved: true, dirty: true });
  const graph = ctx.graph;
  await ctx.followSaved();
  assert.equal(ctx.graph, graph);
  assert.equal(ctx.dirty, true);
  assert.equal(ctx.wf.version, 4, 'the next save still meets the version check');
  assert.equal(follower.offered.version, 5);
});

test('an edit typed while the newer version was being read is kept', async () => {
  const slow = deferred<unknown>();
  const { ctx, follower } = editing(() => slow.promise);
  const pending = ctx.followSaved();
  ctx.hasUnsaved = true;
  slow.resolve(saved(5, ['s1']));
  await pending;
  assert.equal(ctx.wf.version, 4);
  assert.equal(follower.offered.version, 5);
});

test('a rename elsewhere updates the title and leaves unsaved edits alone', async () => {
  const { ctx, follower } = editing(async () => ({ ...saved(4, ['s1', 's2']), name: 'Renamed', updated_at: 'later' }), { hasUnsaved: true, dirty: true });
  const graph = ctx.graph;
  await ctx.followSaved();
  assert.equal(ctx.wf.name, 'Renamed');
  assert.equal(ctx.graph, graph);
  assert.equal(follower.offered, null);
});

test('a save or an open dialog defers the read; a failed read changes nothing', async () => {
  let reads = 0;
  const { ctx, follower } = editing(async () => { reads++; throw new Error('offline'); }, { busy: true });
  await ctx.followSaved();
  assert.equal(reads, 0);
  assert.equal(follower.recheck, true);
  ctx.busy = false;
  await ctx.followSaved();
  assert.equal(reads, 1);
  assert.equal(ctx.wf.version, 4);
});

test('an open Versions list gets the new version', async () => {
  const { ctx, versionReads } = editing(async () => saved(5, ['s1', 's2']), { panel: 'versions' });
  await ctx.followSaved();
  assert.equal(versionReads.length, 1);
});

test('a phone step sheet that was only being read shows the saved step', async () => {
  const { ctx } = editing(async () => saved(5, ['s1', 's2']), { phone: true, phoneDraft: node('s2') });
  await ctx.followSaved();
  assert.equal(ctx.phoneDraft.id, 's2');
  assert.equal(ctx.selectedId, 's2');
});
