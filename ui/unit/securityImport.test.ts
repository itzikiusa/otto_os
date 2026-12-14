import assert from 'node:assert/strict';
import { test } from 'node:test';
import { importSummary, readSarif } from '../src/modules/ide/security/securityReportActions.ts';

test('the import summary distinguishes duplicates and incomplete reports and supports older daemons', () => {
  const counts = { received: 2, saved: 1, duplicates: 1, non_findings: 0, unsupported_locations: 0, incomplete_runs: 0 };
  assert.equal(importSummary({ scan_id: 'old' }), null);
  assert.deepEqual(importSummary({ scan_id: 'new', counts }), {
    title: 'Imported 1 of 2 results', body: '1 duplicate location merged', partial: false,
  });
  const partial = importSummary({ scan_id: 'new', counts: {
    ...counts, received: 4, unsupported_locations: 2, incomplete_runs: 1,
  } });
  assert.equal(partial?.partial, true);
  assert.match(partial!.body, /2 unsupported locations · 1 incomplete run/);
});

test('file input is reusable and invalid JSON never includes submitted text in the error', async () => {
  const input = (raw: string, size = raw.length) => ({
    value: 'fixture', files: [{ size, text: async () => raw }],
  } as unknown as HTMLInputElement);
  const valid = input('{"version":"2.1.0"}');
  assert.deepEqual(await readSarif(valid), { version: '2.1.0' });
  assert.equal(valid.value, '');
  assert.equal(readSarif({ value: '' } as HTMLInputElement), null);
  await assert.rejects(readSarif(input('example-private-text'))!, { message: 'Choose a SARIF 2.1.0 file containing valid JSON.' });
  await assert.rejects(readSarif(input('', 17 * 1024 * 1024))!, /16 MiB/);
});
