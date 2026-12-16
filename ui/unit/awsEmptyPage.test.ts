import { test } from 'node:test';
import assert from 'node:assert/strict';
import { loadSource } from './sourceHarness.ts';

test('EC2 and EKS empty lists page with a regional cursor and retry failed continuations', () => {
  const { regionalEmptyPage, awsRegional } = loadSource(
    new URL('../src/modules/aws/regionalState.svelte.ts', import.meta.url), {},
  );
  for (const service of ['ec2', 'eks']) {
    const page = (error = '') => regionalEmptyPage(awsRegional.getNextToken(service, 'a', 'west'), false, error);
    assert.equal(page(), 'empty');
    awsRegional.setNextToken(service, 'a', 'west', 'next');
    assert.equal(page(), 'more');
    assert.equal(page('offline'), 'retry');
    awsRegional.setNextToken(service, 'a', 'west', null);
    assert.equal(page(), 'empty');
  }
  assert.equal(regionalEmptyPage('next', true, ''), 'empty');
});
