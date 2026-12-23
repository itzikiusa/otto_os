// An SDK install cannot be canceled (the daemon has no
// /ide/toolchains/jobs/{id}/cancel route): a running row shows a note, never
// a Cancel that would always fail; a failed row can be re-run.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { INSTALL_NOT_CANCELABLE, installJobAction } from '../src/modules/ide/installJobAction.ts';

test('a running SDK install offers no Cancel, only a note', () => {
  assert.equal(installJobAction({ status: 'running' }), 'note');
  assert.equal(INSTALL_NOT_CANCELABLE, 'Installing… this cannot be canceled');
  assert.equal(installJobAction({ status: 'error' }), 'retry');
  assert.equal(installJobAction({ status: 'done' }), null);
});
