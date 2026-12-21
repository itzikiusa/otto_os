import { test } from 'node:test';
import { createHash } from 'node:crypto';
import { componentFunctions } from './componentFunctions.ts';
import assert from 'node:assert/strict';
import { mkdtemp, readFile, writeFile, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { saveParts, verifyParts } from '../src/modules/settings/archiveParts.ts';
import { dependencies, prepareArchive, recoveryTasks } from '../src/modules/settings/recoveryPlan.ts';
import type { StateArchive } from '../src/lib/api/types';

const fixture: StateArchive = {
  archive_format: 2, schema_version: 310, daemon_version: '0.8.4', snapshot_at: '2026-01-01T00:00:00Z',
  records: {
    workspaces: [{ id: 'one', name: 'One', root_path: '/Users/a/repo' }, {id:'two', name:'Two',root_path:'/Users/anna/repo'}],
    workflows: [{ id:'w', workspace_id:'one', title:'/Users/a/keep' }],
    workflow_versions: [{ workflow_id: 'w' }],
    scheduled_tasks: [{ id:'s', workspace_id:'two' }],
  },
  roots: [{ id:'vault-5', kind:'vault', owner_id:'5' }],
  files: ['note.md','unselected.txt'].map(path => ({ root:'vault-5', path, sha256:'', content_base64:'YQ==' })),
  excluded: [], reconnect: ['connections/"db": reconnect credentials','git_accounts/"git": reconnect credentials'],
};

test('Mac path mapping respects account boundaries and preserves historical text', () => {
  const prepared = prepareArchive(fixture,{ copies:null, from:'/Users/a',to:'/Users/b' });
  assert.equal(prepared.records.workspaces[0].root_path,'/Users/b/repo');
  assert.equal(prepared.records.workspaces[1].root_path,'/Users/anna/repo');
  assert.equal(prepared.records.workflows[0].title,'/Users/a/keep');
  assert.throws(() => prepareArchive(fixture,{ copies:null, from:'/Users/a',to:'/Users/..' }));
  assert.equal(fixture.records.workspaces[0].root_path,'/Users/a/repo');
});

test('restore selection copies only the named document, rejects traversal and preserves all original rows', () => {
  const copy = (name:string)=>prepareArchive(fixture,{copies:{0:name},from:'',to:''});
  const plan = copy('other.md');
  assert.deepEqual(plan.records,{});
  assert.deepEqual(plan.files.map(f => f.path),['Recovered/other.md']);
  assert.equal(plan.files[0].content_base64,fixture.files[0].content_base64);
  assert.throws(()=>copy('../other.md'));
  assert.throws(()=>copy('other.js'));
  assert.equal(fixture.files[1].path,'unselected.txt');
  assert.equal(fixture.records.workspaces.length,2);
});

test('workspace tree follows parents and recovery tasks require named credential checks',()=>{
  const groups=dependencies(fixture, [{child:'workflow_versions',parent:'workflows',keys:[['workflow_id','id']]}]);
  assert.ok(groups.find(g=>g.name==='One')?.counts.some(([name,n])=>name==='workflows → workflow_versions' && n===1));
  assert.ok(groups.find(g=>g.name==='Two')?.counts.some(([name])=>name==='scheduled_tasks'));
  const tasks=recoveryTasks(fixture);
  assert.deepEqual(tasks.filter(t=>t.binding).map(t=>t.binding),['connections/db','git_accounts/git']);
  assert.ok(tasks.some(t=>t.owner==='Scheduled tasks'));
});

test('temporary export verifies out of order, rejects damage and cancellation, restores a delta with its verified base',async(t)=>{
  const dir=await mkdtemp(join(tmpdir(),'otto-archive-fixture-'));
  t.after(()=>rm(dir,{recursive:true,force:true}));
  const live=join(dir,'live.txt');
  await writeFile(live,'unselected');
  const bytes = Buffer.alloc(7 * 1024 * 1024, 0x78);
  const encode = (suffix:string) => new Blob([JSON.stringify({
    ...fixture,
    records: {workspaces:[{ id:'one',name:'One',root_path:'/Users/a/repo',created_at:fixture.snapshot_at }]},
    roots: [{ id:'data-library',kind:'data',owner_id:'library' }],
    files: [{root:'data-library',path:'history.txt',sha256:createHash('sha256').update(bytes).digest('hex'),content_base64:bytes.toString('base64')}],
    reconnect: [],
    excluded: [suffix],
  })]);
  const saved: File[] = [];
  const save=async (blob:Blob,name:string)=>{
    const file=join(dir,name);
    await writeFile(file,new Uint8Array(await blob.arrayBuffer()));
    saved.push(new File([new Uint8Array(await readFile(file))],name));
    return true;
  };
  const signal=new AbortController().signal;
  const first=await saveParts(encode('first').stream(),save,signal,()=>{});
  assert.ok(first.count>=2);
  const base=await verifyParts([...saved].reverse(),signal,()=>{});
  assert.equal(await base.blob.text(),await encode('first').text());
  const stop=new AbortController();
  await assert.rejects(verifyParts(saved,stop.signal,()=>stop.abort()),/abort/i);
  await assert.rejects(verifyParts([new File(['bad'],saved[0].name),...saved.slice(1)],signal,()=>{}),/Part 1 .*damaged/);
  await assert.rejects(verifyParts(saved.slice(1),signal,()=>{}),/missing/);
  saved.length=0;
  const delta=await saveParts(encode('next').stream(),save,signal,()=>{},base);
  assert.ok(delta.reused>=1024*1024);
  await assert.rejects(verifyParts(saved,signal,()=>{}),/missing/);
  const verified=await verifyParts(saved,signal,()=>{},base);
  assert.equal(await verified.blob.text(),await encode('next').text());
  saved.length=0;
  await assert.rejects(saveParts(encode('cancel').stream(),async()=>false,signal,()=>{}),/canceled/);
  assert.equal(saved.length,0);
  await assert.rejects(saveParts(new Blob([new Uint8Array(8 * 1024 * 1024)]).stream(),save,signal,()=>{}),/Incomplete/);
  assert.ok(saved.every(file => !file.name.endsWith('.manifest.json')));
  assert.equal(await readFile(live,'utf8'),'unselected');
});

test('workspace ownership follows multi-hop composite references and ignores cycles', () => {
  const source = { ...fixture, records: {
    workspaces: fixture.records.workspaces,
    plans: [{ workspace_id:'one', project:'shared', revision:1 }, {workspace_id:'two', project:'shared', revision:2}],
    versions: [{ project:'shared', revision:2, id:'v' }],
    attachments: [{ version:'v', id:'doc' }],
    orphan: [{ id:'a', parent:'b' }, { id:'b', parent:'a' }],
  } };
  const groups = dependencies(source, [
    { child:'attachments', parent:'versions', keys:[['version','id']] },
    { child:'versions', parent:'plans', keys:[['revision','revision'],['project','project']] },
    { child:'orphan', parent:'orphan', keys:[['parent','id']] },
  ]);
  assert.ok(groups.find(g => g.name === 'Two')?.counts.some(([name,n]) => name === 'plans → versions → attachments' && n === 1));
  assert.deepEqual(groups.find(g => g.name === 'Global or unassigned')?.counts, [['orphan',2]]);
  assert.equal(groups.flatMap(g => g.counts).reduce((n, [, count]) => n + count, 0), 8);
});

test('oversized inventory can request records only, cancel the save and retry without changing selection', async () => {
  const calls: string[] = [];
  let canceled = true;
  const c = componentFunctions(new URL('../src/modules/settings/FullBackup.svelte', import.meta.url), ['measure','exportArchive'], {
    AbortController, busy:false, exporting:false, error:'', estimate:null, progress:'', exportSeq:0,
    cancel:null, downloaded:null, destroyed:false, archive:fixture, msg:String,
    api:{get: async (path:string) => {
      calls.push(path);
      return {oversized:[['data-library/history.MD',67_108_865]]};
    }},
    getToken: () => null,
    baseUrl: () => '',
    fetch: async (path:string) => {
      calls.push(path);
      return {ok:true,blob:async () => new Blob([JSON.stringify({...fixture, files:[]})])};
    },
    downloadBlob: async (_:Blob,name:string) => {
      assert.ok(name.endsWith('-records.json'));
      return !canceled;
    },
  });
  await c.measure();
  assert.equal(c.estimate.oversized[0][0], 'data-library/history.MD');
  await c.exportArchive('records');
  const lastDownload = () => c.downloaded;
  assert.equal(lastDownload(), null);
  canceled = false;
  await c.exportArchive('records');
  assert.equal(c.error,'');
  const saved = lastDownload();
  assert.ok(saved);
  assert.equal(saved.files, 0);
  assert.equal(saved.records, 5);
  assert.equal(c.archive,fixture);
  assert.deepEqual(calls, ['/state/archive?mode=estimate','/api/v1/state/archive?mode=records','/api/v1/state/archive?mode=records']);
});

test('MCP header and environment reviews remain manual alongside a direct credential check', () => {
  const review = 'mcp_servers/"server": review and reconnect saved credentials';
  const direct = 'mcp_servers/"server": reconnect credentials';
  const source = { ...fixture, records: { ...fixture.records, mcp_servers: [
    {id:'server', secret_ref:null, secret_env_keys:'["USER"]', secret_header_keys:'["X-Auth"]'},
  ] } };
  const manual = recoveryTasks({ ...source, reconnect:[review] });
  assert.ok(manual.some(t => t.owner === 'Scheduled tasks'));
  assert.ok(manual.some(t => t.text === review && !t.binding));
  assert.equal(manual.filter(t => t.binding).length,0);
  const both = recoveryTasks({ ...source, reconnect:[review,direct] });
  assert.ok(both.some(t => t.text === review && !t.binding));
  assert.deepEqual(both.filter(t => t.binding).map(t => t.binding),['mcp_servers/server']);
});
