import { test } from 'node:test';
import assert from 'node:assert/strict';
import { componentFunctions } from './componentFunctions.ts';

for (const mode of ['graph','docs-agents']) {
  test(`leaving ${mode} returns to the active file, even with a previously read note`, () => {
    const vault = {
      centerMode: mode, openIntentSeq: 0, note: {raw:'previous'}, filePath: 'file.txt',
      tabs: [{kind:'file',path:'file.txt'}], activeTab:0, persistView() {},
    };
    const page = componentFunctions(new URL('../src/modules/vault/VaultPage.svelte', import.meta.url),
      ['toggleGraph','toggleDocsAgents','returnToTab'], {vault});
    if (mode === 'graph') page.toggleGraph();
    else page.toggleDocsAgents();
    assert.equal(vault.centerMode,'file');
    assert.equal(vault.openIntentSeq,1);
  });
}
