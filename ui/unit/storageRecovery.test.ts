import { test } from 'node:test';
import assert from 'node:assert/strict';
import { growth, cleanupSpace, compactionBudget, sanitizedAudit, isSearchIndex } from '../src/modules/settings/storageView.ts';
import type { StorageReport } from '../src/lib/api/types';

test('compare only complete, distinct measurements and split SQLite estimates from disk', () => {
  const report = (bytes: number, ts:string, note:string|null): StorageReport => ({
    computed_at: ts, data_dir_bytes: bytes, db_file_bytes:0,db_free_bytes:0,usage_store_bytes:bytes,usage_store_note:note,
    categories: [{id:'usage', label:'Usage',group:'usage',hint:'',bytes,parts:[],cleanable:true,retention_days:30}],
  });
  const after=report(500,'later',null), row=after.categories[0];
  assert.equal(growth(after,report(200,'before',null),row),300);
  assert.equal(growth(after,report(700,'before',null),row),-200);
  assert.equal(growth(after,report(0,'before','asleep'),row),null);
  assert.equal(growth(after,after,row),null);
  assert.deepEqual(cleanupSpace([{kind:'rows',what:'table',count:3,bytes:120},{kind:'folder',what:'old',count:2,bytes:70}]),{ disk:70,pages:120 });
  assert.deepEqual(compactionBudget(1000,200),{ restart:960,now:2000 });
});

test('cleanup audit is an allowlist of dates, classifications and numeric counts only',()=>{
  const event={ action:'storage.clean', target:'flows',ts:'2026-10-24T10:00:00Z',user_id:'private-id', ip:'private-ip',
    detail:{ items:4,count:12,total_bytes:200,older_than_days:30,automatic:true,what:'/Users/private',path:'private/path' } };
  const result = sanitizedAudit([event,{...event,target:'private-path'},{...event,action:'irrelevant'}],['flows']);
  assert.deepEqual(result,[{date:'2026-10-24T10:00:00.000Z',category:'flows',automatic:true,retention_days:30,groups:4,count:12,bytes:200}]);
  assert.equal(sanitizedAudit([{...event,detail:{count:'private'}}],['flows'])[0].count,null);
});

test('the storage breakdown includes current and legacy search indexes only', () => {
  for (const name of ['vault_fts', 'vault_fts_data', 'vault_fts2', 'vault_fts2_data', 'vault_fts2_idx',
    'vault_fts2_docs', 'code_symbols', 'code_edges', 'code_nodes']) assert.equal(isSearchIndex(name), true, name);
  for (const name of ['vault_notes', 'vault_fts20', 'code_symbolsBackup']) assert.equal(isSearchIndex(name), false, name);
});
