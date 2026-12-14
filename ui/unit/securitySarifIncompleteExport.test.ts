import assert from 'node:assert/strict';
import { test } from 'node:test';
import { sarifCompleteness, sarifExportOutcome } from '../src/modules/ide/security/sarifCompleteness.ts';

// SEC-FIX-FAILED-SCAN: a timed-out scan used to export a SARIF document that
// read exactly like a clean scan. The export confirmation must say it is not.

const failedRun = {
  version: '2.1.0',
  runs: [{
    tool: { driver: { name: 'Otto', version: '0.7.0', rules: [] } },
    invocations: [{
      executionSuccessful: false,
      toolExecutionNotifications: [{
        level: 'error',
        message: { text: 'The scan failed, so its results are incomplete. The scanner reached the scan time limit (180 s per scanner) before it finished.' },
      }],
    }],
    results: [],
    properties: { ottoScanStatus: 'failed', ottoIncomplete: true },
  }],
};

test('a failed scan export is a warning that names the time limit, not a clean success', () => {
  const outcome = sarifExportOutcome(failedRun);
  assert.equal(outcome.message, 'Exported SARIF for an incomplete scan');
  assert.match(outcome.warning ?? '', /not a clean result/);
  assert.match(outcome.warning ?? '', /scan time limit \(180 s per scanner\)/);
});

test('executionSuccessful false alone marks the run incomplete (third-party SARIF)', () => {
  const doc = { version: '2.1.0', runs: [{ tool: { driver: { name: 'Other' } }, invocations: [{ executionSuccessful: false }], results: [] }] };
  assert.deepEqual(sarifCompleteness(doc), { incomplete: true, reasons: [] });
  assert.match(sarifExportOutcome(doc).warning ?? '', /A scanner did not finish/);
});

test('ottoIncomplete, a missing results array or no runs are incomplete too', () => {
  assert.equal(sarifCompleteness({ runs: [{ results: [], properties: { ottoIncomplete: true } }] }).incomplete, true);
  assert.equal(sarifCompleteness({ runs: [{ tool: { driver: { name: 'Otto' } } }] }).incomplete, true);
  assert.equal(sarifCompleteness({ runs: [] }).incomplete, true);
  assert.equal(sarifCompleteness(null).incomplete, true);
});

test('a completed scan exports as a plain success, even with zero results', () => {
  const clean = { version: '2.1.0', runs: [{ tool: { driver: { name: 'Otto' } }, invocations: [{ executionSuccessful: true }], results: [] }] };
  assert.deepEqual(sarifExportOutcome(clean), { message: 'Exported SARIF report' });
  // A warning-level note (an engine refused before it started) does not by
  // itself make a successful run incomplete.
  const noted = structuredClone(clean);
  (noted.runs[0].invocations[0] as Record<string, unknown>).toolExecutionNotifications = [{ level: 'warning', message: { text: 'gosec is not installed.' } }];
  assert.equal(sarifCompleteness(noted).incomplete, false);
});

test('a long failure reason is clipped', () => {
  const doc = structuredClone(failedRun);
  doc.runs[0].invocations[0].toolExecutionNotifications[0].message.text = 'x'.repeat(2000);
  assert.ok((sarifExportOutcome(doc).warning ?? '').length < 520);
});
