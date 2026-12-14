import { test } from 'node:test';
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
// @ts-expect-error — plain .mjs script, no declaration file
import { compareInventories } from '../scripts/dependency-inventory.mjs';

const root = { name: 'example', version: '1.0.0' };
const leaf = { version: '1.0.0' };

test('npm listing counts each path, deduplicates versions and preserves the longest chain', () => {
  const prod = { ...root, dependencies: { a: leaf, b: { ...leaf, dependencies: { a: leaf } } } };
  const all = { ...root, dependencies: {
    ...prod.dependencies,
    '@test/tools': { ...leaf, dependencies: { b: { ...leaf, dependencies: { a: { version: '2.0.0-beta.1' } } } } },
    optional: {},
  } };
  const report = compareInventories(all, prod);
  assert.equal(report.status, 'ok');
  assert.equal(report.all.versionedOccurrences, 6);
  assert.equal(report.all.emptyPlaceholders, 1);
  assert.equal(report.all.uniqueNames, 3);
  assert.equal(report.all.uniqueVersions, 4);
  assert.equal(report.all.directVersions, 3);
  assert.equal(report.all.transitiveOnlyVersions, 1);
  assert.equal(report.all.directAlsoNested, 2);
  assert.equal(report.all.maxDepth, 3);
  assert.deepEqual(report.all.longestChain, ['@test/tools@1.0.0', 'b@1.0.0', 'a@2.0.0-beta.1']);
  assert.deepEqual(report.uniqueVersions, { allOnly: 2, shared: 2, productionOnly: 0 });
});

test('valid empty production is distinct from a missing production export and an inconsistent pair', () => {
  const tree = { ...root, dependencies: { a: leaf } };
  assert.equal(compareInventories(tree).production, undefined);
  const empty = compareInventories(tree, root);
  assert.equal(empty.status, 'ok');
  assert.equal(empty.production.maxDepth, 0);
  assert.deepEqual(empty.production.longestChain, []);
  assert.equal(compareInventories(root, tree).status, 'incomplete');
  assert.throws(() => compareInventories(tree, { ...root, version: '2.0.0' }), /different roots/);
});

test('npm errors and per-package problems survive without exposing paths or counting missing versions', () => {
  const path = '/Users/sample/private';
  const report = compareInventories({
    ...root,
    problems: [`invalid: helper@1.0.0 ${path}`],
    error: { code: 'ELSPROBLEMS', detail: path },
    dependencies: {
      helper: { ...leaf, invalid: path, resolved: path },
      other: { ...leaf, extraneous: true },
      absent: { missing: true, required: path },
    },
  }, root);
  assert.equal(report.status, 'incomplete');
  assert.equal(report.production.status, 'ok');
  assert.equal(report.all.firstProblemPackage, 'helper');
  assert.equal(report.all.invalid, 1);
  assert.equal(report.all.extraneous, 1);
  assert.equal(report.all.missing, 1);
  assert.equal(report.all.versionedOccurrences, 2);
  assert.ok(!JSON.stringify(report).includes(path));
  assert.equal(compareInventories({ ...root, error: {} }).status, 'incomplete');
  assert.equal(compareInventories({ ...root, dependencies: { x: { missing: true } } }).status, 'incomplete');
});

test('invalid npm tree shapes and paths in identifiers cannot produce a clean summary', () => {
  for (const tree of [
    null, {}, { ...root, name: '/tmp/root' }, { ...root, dependencies: [] },
    { ...root, dependencies: { a: null } }, { ...root, dependencies: { '/tmp/folder': leaf } },
    { ...root, dependencies: { a: { version: 'file:/tmp/local' } } },
  ]) assert.throws(() => compareInventories(tree));
});

test('one repeated package issue across different paths stays one distinct version', () => {
  const parent = { ...leaf, dependencies: {
    repeated: { ...leaf, invalid: 'version mismatch' }, absent: { missing: true },
    unexpected: { ...leaf, extraneous: true },
  } };
  const { all } = compareInventories({ ...root, dependencies: { a: parent, b: parent, c: parent } });
  assert.equal(all.status, 'incomplete');
  assert.equal(all.invalid, 3);
  assert.equal(all.missing, 3);
  assert.equal(all.extraneous, 3);
  assert.equal(all.uniqueInvalidVersions, 1);
  assert.equal(all.uniqueMissingNames, 1);
  assert.equal(all.uniqueExtraneousVersions, 1);
  assert.equal(all.directVersions + all.transitiveOnlyVersions, all.uniqueVersions);
});

test('depth is measured iteratively for long chains', () => {
  let node: object = leaf;
  for (let i = 0; i < 12_000; i++) node = { ...leaf, dependencies: { next: node } };
  const report = compareInventories({ ...root, dependencies: { top: node } });
  assert.equal(report.all.maxDepth, 12_001);
  assert.equal(report.all.longestChain.length, 12_001);
});

test('CLI emits one JSON document on success, incomplete data, malformed JSON and read failure', (t) => {
  const dir = mkdtempSync(join(tmpdir(), 'otto-inventory-'));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  const file = join(dir, 'tree.json');
  const script = fileURLToPath(new URL('../scripts/dependency-inventory.mjs', import.meta.url));
  function check(code: number, status: string) {
    const result = spawnSync(process.execPath, [script, file], { encoding: 'utf8' });
    assert.equal(result.status, code);
    assert.equal(result.stderr, '');
    assert.ok(!result.stdout.includes(dir));
    assert.equal(JSON.parse(result.stdout).status, status);
  }
  check(2, 'invalid');
  writeFileSync(file, '{');
  check(2, 'invalid');
  writeFileSync(file, JSON.stringify({ ...root, problems: [dir] }));
  check(1, 'incomplete');
  writeFileSync(file, JSON.stringify(root));
  check(0, 'ok');
});
