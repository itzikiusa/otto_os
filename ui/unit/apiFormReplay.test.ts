import {test} from 'node:test';
import assert from 'node:assert/strict';
import { formCodec } from '../src/modules/api/formRows.ts';

const { parseForm, encodeForm } = formCodec();

for (const marker of [{missing_content:true},{size:5}]) {
  test(`editing another multipart row preserves unavailable file marker ${JSON.stringify(marker)}`, () => {
    const rows = parseForm(JSON.stringify([{key:'file',type:'file',filename:'hello.txt',value:'',...marker},{key:'text',type:'text',value:'old'}]),'multipart');
    rows[1].value = 'new';
    const encoded = JSON.parse(encodeForm(rows,'multipart'));
    assert.equal(encoded[0].missing_content,true);
    assert.equal(encoded[1].value,'new');
    rows[0] = {...rows[0],value:'aGVsbG8=',missing_content:false,size:undefined};
    assert.equal(JSON.parse(encodeForm(rows,'multipart'))[0].missing_content,undefined);
  });
}

test('selected empty files stay distinct from historical unavailable files', () => {
  const rows = parseForm('[{"key":"file","type":"file","filename":"empty.txt","value":""}]','multipart');
  assert.equal(JSON.parse(encodeForm(rows,'multipart'))[0].missing_content,undefined);
});
