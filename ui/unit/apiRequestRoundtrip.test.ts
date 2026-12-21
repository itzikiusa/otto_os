import { test } from 'node:test';
import assert from 'node:assert/strict';
import { composeDisplayUrl, editQueryRow, queryWarnings, syncUrlToParams } from '../src/lib/api/urlParams.ts';
import { fullRequestUrl } from '../src/lib/api/apiVars.ts';
import { stripSecretsForStorage } from '../src/lib/api/apiSecretShapes.ts';
import { requestJsonError } from '../src/modules/api/requestJson.ts';
import { loadSource } from './sourceHarness.ts';

test('paste, edit and persist query rows without altering flags, escapes or empty names', () => {
  const url = 'https://x.test/a?flag&=empty&x=&=&&q=%e2%82%ac%ZZ++%FF%25&p=1#tab';
  const { baseUrl, query } = syncUrlToParams(url, []);
  assert.equal(query[5].value, '€%ZZ  %FF%');
  assert.match(queryWarnings(query[5])[0], /10, 15/);
  assert.equal(composeDisplayUrl(baseUrl, query), url);
  query[6] = editQueryRow(query[6], { value: '2' });
  const restored = JSON.parse(JSON.stringify(query));
  assert.equal(fullRequestUrl(baseUrl, restored), url.replace('p=1','p=2'));
  assert.equal(composeDisplayUrl(baseUrl, restored), url.replace('p=1','p=2'));
  assert.equal(composeDisplayUrl(baseUrl, [editQueryRow(query[0], {value:'1'})]), 'https://x.test/a?flag=1#tab');
  assert.equal(composeDisplayUrl(baseUrl, [editQueryRow(query[1], {value:'new'})]), 'https://x.test/a?=new#tab');
  assert.deepEqual(queryWarnings(editQueryRow(query[5], {value:'ok'})), []);
});

test('Postman raw URL recovers exact bare and empty parts alongside disabled fields', () => {
  const mod = loadSource(new URL('../src/lib/api/importers.ts', import.meta.url), {
    './types': { isSecretRef: () => false },
  }, { URLSearchParams }, { relative:true });
  const url = { raw:'https://example.test/a?flag&=x#tab', query:[
    {key:'flag'}, {key:'off',value:'1',disabled:true}, {key:'',value:'x'},
  ] };
  const doc = mod.detectAndParse({info:{name:'example'},item:[{name:'demo',request:{method:'GET',url}}]},'x.json');
  const request = doc.requests[0];
  assert.equal(request.query[1].enabled,false);
  assert.equal(fullRequestUrl(request.url,request.query),url.raw);
});

test('raw spelling cannot override edits or duplicate a masked credential in tab storage', () => {
  const {query} = syncUrlToParams('https://x.test?token=%61bc%zz',[]);
  const safe = stripSecretsForStorage({ query, headers: [], auth: {type:'none'} });
  assert.equal(safe.query[0].value,'');
  assert.ok(!JSON.stringify(safe).includes('61bc'));
  query[0].value = '{{v}}';
  assert.equal(fullRequestUrl('https://x.test',query,{v:'a&b'}),'https://x.test?token=a%26b');
});

test('lint preserves the original location after variables in strings and as JSON values', () => {
  const body = '{\n "s": "x\\" {{secret}}",\n "n": {{amount}} "next": true\n}';
  assert.deepEqual(requestJsonError(body),{ offset:body.indexOf('"next"'), line:3, column:18 });
  assert.equal(requestJsonError(body.replace(' "next"',', "next"')),null);
  assert.ok(requestJsonError('{"x": {{v}},"a":}'));
  assert.ok(requestJsonError('{"x": 2{{v}}}'));
  assert.equal(requestJsonError('{"x": [{{amount}}, "{{token}}"]}'),null);
});
