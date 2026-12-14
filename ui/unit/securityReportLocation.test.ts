import assert from 'node:assert/strict';
import { test } from 'node:test';
import { historyCommit, testContext } from '../src/modules/ide/security/reportLocation.ts';

test('test context recognizes file conventions and complete test directory names', () => {
  for (const path of [
    'db/connect_test.go', 'app/__tests__/orders.ts', 'utils/tests/orders.go', 'src/test/java/orders/Orders.java',
    'src/FetchTest.kt', 'e2e/checkout.ts', 'test_orders.py', 'orders_test.py', 'orders_spec.rb',
    'web/orders.test.tsx', 'web/orders.spec.mjs', 'src\\integration-tests\\orders.cs',
  ]) assert.equal(testContext(path), 'Test file', path);
});

test('test helpers and fixtures retain their more specific labels', () => {
  for (const path of [
    'testsutil/mysql_init_ms.go', 'internal/testutil/db.go', 'test_helpers/session.go',
    'test-utils/setup.ts', 'tests/helpers/build.py', 'spec/support/mail.rb', 'test_helper.rb',
  ]) assert.equal(testContext(path), 'Test helper', path);
  for (const path of [
    'testdata/hello.txt', 'tests/fixtures/order.json', 'web/__fixtures__/users.ts',
    'testsutil/test_data/sample.go', 'src\\testFixtures\\sample.java',
  ]) assert.equal(testContext(path), 'Test fixture', path);
  assert.equal(testContext('testsutil/mysql_init_ms_test.go'), 'Test file');
});

test('test context does not match fragments or filename backups', () => {
  for (const path of [
    '', 'tests/', 'latest.go', 'db/connect_test.go.bak', 'lib/testimonial.go', 'contest/main.go',
    'testosterone/lib.py', 'test_utils_extra/file.go', 'go.mod', 'app.spec.ts.map', 'src/utils/build.py',
  ]) assert.equal(testContext(path), null, path);
});

const history = (hash: string) => ({
  engine: 'gitleaks', check: 'secret' as const,
  description: `Gitleaks detected a potential secret in git history (commit ${hash}).`,
});

test('history label extracts only a validated short or full commit from the history sentence', () => {
  for (const hash of ['be68f83b', 'A123bCD', '0123456789abcdef'.repeat(2) + 'ABCDEF01']) {
    assert.equal(historyCommit(history(hash)), hash);
  }
  for (const hash of ['', 'a'.repeat(6), 'b'.repeat(41), 'abcdefg', 'abc1234 rest', 'abc1234/path']) {
    assert.equal(historyCommit(history(hash)), null);
  }
});

test('a hash alone, different description, check or engine never supplies a history label', () => {
  const row = history('be68f83b');
  assert.equal(historyCommit({ ...row, description: 'be68f83b' }), null);
  assert.equal(historyCommit({ ...row, description: 'Updated file (commit be68f83b).' }), null);
  assert.equal(historyCommit({ ...row, description: row.description.slice(0, -2) }), null);
  assert.equal(historyCommit({ ...row, engine: 'other' }), null);
  assert.equal(historyCommit({ ...row, check: 'sast' }), null);
});
