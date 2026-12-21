import { test } from 'node:test';
import assert from 'node:assert/strict';
import { deferred, loadSource } from './sourceHarness.ts';

test('a profile save during loading forces a post-save refresh shared by waiting callers', async () => {
  const old = deferred<any>();
  let reads = 0;
  const {mcpProfiles} = loadSource(new URL('../src/lib/stores/mcp-profiles.svelte.ts',import.meta.url), {
    '../api/mcp':{mcpCpApi:{cpProfiles:async()=>++reads===1 ? old.promise
      : {profiles:[{id:'saved'}],groups:[],default_id:'saved'}}},
    '../mcpProfiles':{selectionLabel:()=>''},
    '../resourceSync':{syncResource(){return {stop(){},resume(){}};}},
  });
  const initial = mcpProfiles.load(), shared = mcpProfiles.load();
  const afterSave = mcpProfiles.load(true), also = mcpProfiles.load(true);
  old.resolve({profiles:[{id:'old'}],groups:[],default_id:'old'});
  await Promise.all([initial,shared,afterSave,also]);
  assert.equal(reads,2);
  assert.equal(mcpProfiles.defaultId,'saved');
  assert.equal(mcpProfiles.profiles[0].id,'saved');
  assert.equal(mcpProfiles.loading,false);
});
