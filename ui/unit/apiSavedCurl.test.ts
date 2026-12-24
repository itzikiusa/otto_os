import { test } from 'node:test';
import assert from 'node:assert/strict';
import { loadSource } from './sourceHarness.ts';
import * as apiSecretShapes from '../src/lib/api/apiSecretShapes.ts';
import * as messageShape from '../src/lib/api/messageShape.ts';

test('copying a saved GraphQL request from the tree includes its variables and settings', async () => {
  const model = loadSource(new URL('../src/lib/stores/apiClient/model.ts', import.meta.url), {
    '../../api/types': {isSecretRef:()=>false}, '../../confirm.svelte': {}, '../../id': {newId:()=> 'id'},
    '../../api/messageShape': messageShape,
  });
  const {toCurl} = loadSource(new URL('../src/lib/stores/apiClient/curl.ts', import.meta.url), {
    './model':model, '../../api/types':{isSecretRef:()=>false}, '../../api/client':{}, '../../api/apiSecretShapes':apiSecretShapes, '../../toast.svelte':{},
    '../../loadError':{}, '../../id':{},
  });
  const full = {id:'r',name:'Graph query',method:'POST',url:'https://api.test',body_mode:'graphql',
    body:'query($id:ID!){item(id:$id)}',headers:[],query:[],auth:{type:'none'},
    extras:{graphql_variables:'{"id":"abc"}',settings:{timeout_ms:2500}}};
  let copied = '';
  const {copySavedRequestCurl} = loadSource(new URL('../src/modules/api/requestActions.ts',import.meta.url), {
    '../../lib/stores/apiClient.svelte': {extrasToDraft:model.extrasToDraft,apiClient:{toCurl,ensureRequest:async()=>full}},
    '../../lib/api/apiVars':{}, '../../lib/api/apiSecretShapes':{}, '../../lib/stores/apiClient/savedAccess.svelte': { savedAccess: { whole: async () => null } }, '../../lib/toastError': {},
    '../../lib/confirm.svelte':{}, '../../lib/toast.svelte':{toasts:{success(){},error:assert.fail}},
    '../../lib/clipboard': {copyTextOrThrow:async (text:string)=>{ copied = text; }},
  });
  await copySavedRequestCurl(full);
  assert.match(copied,/"variables":\{"id":"abc"\}/);
  assert.match(copied,/--max-time 2.5/);
});
