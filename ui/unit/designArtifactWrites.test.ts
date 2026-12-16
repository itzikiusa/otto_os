import { test } from 'node:test';
import assert from 'node:assert/strict';
import { componentFunctions } from './componentFunctions.ts';
import { deferred } from './sourceHarness.ts';

const version = (seq: number) => ({ id: 'v' + seq, seq });
const artifact = { id: 'design', format: 'mermaid' };
const result = (seq: number) => ({artifact, created: true, version: version(seq), links: { broken: [], cycles: [] }});
const detail = (seq: number) => ({ artifact, head: version(seq), content: 'text ' + seq });
function editor(api: Record<string, unknown>) {
  return componentFunctions(new URL('../src/modules/design-hall/ArtifactView.svelte', import.meta.url),
    ['saveNamed','save','write','applySaved','restore','load','refreshMeta','discard'], {
      api: {captureSignal() {}, ...api}, artifact, detail: detail(2), head: version(2), versions: [version(2),version(1)],
      dirty: false, readonly: false, alive: true, id: 'design', baseSource: 'text 2', source: 'text 2', baseVersionId: 'v2',
      saving: null, loadSeq: 0, metaSeq: 0, loadError: null, phase: 'ready', newerHead: null, compare: null,
      confirmer: {ask: async () => true, promptText: async () => 'Checkpoint'}, vlist: {load() {}, prepend() {}},
      autosaver: {cancel() {}}, view() {}, loadLinks() {}, setBlob() {}, isTextFormat: (f: string) => f === 'mermaid',
      ApiError: Error, isMirroredError: () => false, toastError: (_:string, e:unknown) => { throw e; },
      toasts: {success() {}, warn() {}, info() {}, error() {}}, loadErrorText: String,
    });
}

test('named Save during autosave waits and writes the checkpoint against the saved base', async () => {
  const gate = deferred<unknown>();
  const commits: any[] = [];
  const s = editor({putContent: () => gate.promise, commitVersion: async (_: string, req: unknown) => {
    commits.push(req); return result(4);
  }});
  s.source = 'draft'; s.dirty = true;
  const pending = s.save();
  s.source = 'checkpoint edits';
  const named = s.saveNamed();
  await Promise.resolve();
  assert.equal(commits.length, 0);
  gate.resolve(result(3));
  await Promise.all([pending, named]);
  assert.equal(commits.length, 1);
  assert.equal(commits[0].message, 'Checkpoint');
  assert.equal(commits[0].base_version, 'v3');
  assert.equal(commits[0].content, 'checkpoint edits');
  assert.equal(s.baseVersionId, 'v4');
});

test('a live head change during confirmation cannot become the base for restore', async () => {
  const confirm = deferred<boolean>(); const bases: string[] = [];
  const s = editor({restoreVersion: async (_:string, _v:string, req:any) => {
    bases.push(req.base_version); return result(4);
  }, getArtifact: async () => detail(4)});
  s.confirmer.ask = () => confirm.promise;
  const pending = s.restore('v1', 1);
  s.head = version(3); confirm.resolve(true); await pending;
  assert.equal(bases.includes('v3'), false);
});

test('restore keeps edits typed during the request and signals the newer version', async () => {
  const gate = deferred<unknown>(), sent = deferred<void>();
  const s = editor({ restoreVersion: () => { sent.resolve(); return gate.promise; }, getArtifact: async () => detail(3) });
  const pending = s.restore('v1', 1); await sent.promise;
  s.source = 'unsaved after restore'; s.dirty = true;
  gate.resolve(result(3)); await pending;
  assert.equal(s.source, 'unsaved after restore');
  assert.equal(s.newerHead, 'v3');
  assert.equal(s.baseVersionId, 'v2');
});

test('restore with a clean copy still updates the editor on success', async () => {
  const s = editor({restoreVersion: async () => result(3), getArtifact: async () => detail(3)});
  await s.restore('v1',1);
  assert.equal(s.source,'text 3');
  assert.equal(s.baseVersionId,'v3');
});

for (const format of ['mermaid','png']) {
  test('large ' + format + ' fetch is pinned to the version the user can approve', async () => {
    const s = editor({ getArtifact: async () => ({...detail(3), artifact: {...artifact,format}, content_truncated:true}),
      fetchContent: async (_:string, {version}: {version?:string}) => ({text: version === 'v3' ? 'text 3':'text 4', blobUrl:version}),
    });
    s.setBlob = (v: string) => { s.blob = v; };
    await s.load('design');
    assert.equal(s.baseVersionId,'v3');
    assert.equal(format === 'png' ? s.blob : s.source, format === 'png' ? 'v3' : 'text 3');
  });
}

for (const method of ['load','refreshMeta']) {
  test('late design '+method+' cannot roll back a successful save', async () => {
    const gate = deferred<unknown>();
    const s = editor({getArtifact:()=>gate.promise});
    s.newerHeadAfterTypedLoad = (fetched:string, base:string) => fetched !== base ? fetched : null;
    const pending = s[method]('design');
    s.source = 'text 3'; s.applySaved(result(3));
    gate.resolve(detail(2)); await pending;
    assert.equal(s.detail.head.id,'v3');
    assert.equal(s.baseVersionId,'v3');
    assert.equal(s.newerHead,null);
  });
}

test('a failed background design reload cannot hide edits or replace them on retry',async()=>{
  const gate = deferred<unknown>();
  const s = editor({getArtifact:()=>gate.promise});
  const pending = s.load('design');
  s.source='unsaved'; s.dirty=true;
  gate.reject(Error('offline')); await pending;
  assert.equal(s.phase,'ready'); assert.equal(s.source,'unsaved');
});

test('discard waits for a pending write and restores the actual saved base',async()=>{
  const gate = deferred<unknown>();
  const s = editor({putContent:()=>gate.promise});
  s.source='already submitted'; s.dirty=true;
  const pending=s.save();
  s.source='unsent';
  const discarding=s.discard();
  await Promise.resolve();
  gate.resolve(result(3)); await Promise.all([pending,discarding]);
  assert.equal(s.source,'already submitted');
  assert.equal(s.baseSource,s.source);
});

test('a discard prompt cannot erase newer edits made after the prompt opened',async()=>{
  const gate=deferred<boolean>();
  const s=editor({}); s.confirmer.ask=()=>gate.promise;
  s.source='old'; const pending=s.discard();
  s.source='new'; gate.resolve(true); await pending;
  assert.equal(s.source,'new');
});
