import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { after, test } from 'node:test';
import { fileURLToPath } from 'node:url';

const cli = fileURLToPath(new URL('../scripts/review-coverage.mjs', import.meta.url));
const lint = JSON.parse(readFileSync(new URL('../../examples/security-review/lint/review-register.json', import.meta.url), 'utf8'));
const dir = mkdtempSync(join(tmpdir(), 'otto-coverage-'));
after(() => rmSync(dir, { recursive: true, force: true }));

function run(registers: object[], code: number, args: string[] = []) {
  const files = registers.map((item, index) => {
    const path = join(dir, String(index));
    writeFileSync(path, JSON.stringify(item));
    return path;
  });
  const result = spawnSync(process.execPath, [cli, ...args, ...files], { encoding: 'utf8', timeout: 10000 });
  assert.ifError(result.error);
  assert.equal(result.status, code, result.stdout.slice(0, 80));
  assert.equal(result.stderr, '');
  assert.doesNotMatch(result.stdout, /private-note|private-reviewer|fixture-notes|README|\.sarif/);
  return JSON.parse(result.stdout);
}
function mock(id: string, origin = 'production') {
  return { id, language: 'Go', family: 'example', left: true, right: true, origin, project: 'single',
    labels: ['transitive', 'transitive', 'deep_conditional'], incidentFamily: 'one',
    reviews: ['a', 'b'].map(r => ({ reviewer: 'private-reviewer-' + r, verdict: 'accepted', evidence: 'private-note' })) };
}
function register(repository: string, split: string, cases: object[]) {
  return { ...lint, category: 'saved_review', split, left: { ...lint.left, repository },
    right: { ...lint.right, repository }, cases };
}

test('saved lint observations leave the entire project and reference matrix empty', () => {
  const output = run([lint], 2);
  assert.equal(output.summary.lint.unique, 7);
  assert.equal(output.summary.project.unique, 0);
  assert.equal(output.summary.reference.unique, 0);
  assert.equal(output.missingCells, 80);
  assert.equal(output.unresolved, 7);
});

test('two hundred copies of one observation do not increase evidence or independent decisions', () => {
  const input = register('example', 'development', [mock('one')]);
  const output = run(Array(200).fill(input), 2);
  assert.equal(output.copies, 199);
  assert.equal(output.unique, 1);
  assert.equal(output.summary.project.accepted, 1);
  assert.equal(output.summary.project.incorrect, 0);
  assert.equal(output.summary.project.evidence.transitive, 1);
  assert.equal(output.missingCells, 79);
});

test('repository overlap, shared incident families, contradictory labels and invalid origins fail closed', () => {
  const base = register('first', 'development', [mock('one')]);
  const other = { ...mock('two'), incidentFamily: 'two' };
  run([base, register('first', 'held_out', [other])], 3);
  run([base, register('second', 'held_out', [mock('two')])], 3);
  run([base, register('first', 'development', [mock('one', 'test')])], 3);
  run([register('first', 'development', [mock('one', 'other')])], 3);
  assert.equal(run([base, register('second', 'held_out', [other])], 2).unique, 2);
});

test('reviewer packets reproduce each stratum independently of input order and hide producer and prior decisions', () => {
  const rows = [mock('original'), mock('another'), mock('test-file', 'test')];
  const forward = register('private-project', 'held_out', rows);
  const reverse = register('private-project', 'held_out', [...rows].reverse());
  const options = ['--sample', 'reproduce', '1'];
  const sample = run([forward], 0, options);
  assert.equal(sample.groups, 2);
  assert.equal(sample.assignments.length, 2);
  assert.doesNotMatch(JSON.stringify(sample), /private-project|test-file|typescript-eslint|accepted|example/);
  assert.deepEqual(run([reverse], 0, options), sample);
  const key = run([forward], 0, ['--key', 'reproduce', '1']);
  assert.equal(key.sampleId, sample.sampleId);
  assert.ok(key.key.some((x: { caseId: string }) => x.caseId === 'test-file'));
  assert.notEqual(run([forward], 0, ['--sample', 'other', '1']).sampleId, sample.sampleId);
  run([forward], 3, ['--sample', 'reproduce', '0']);
});

const regression = fileURLToPath(new URL('../scripts/review-regression.mjs', import.meta.url));
function frozen(id: string) {
  return {
    ...mock(id), owner: 'private-reviewer-1', additionReason: 'private-note',
    observations: { left: { source: 'private-note', evidenceComplete: true, repeated: false } },
  };
}
function compare(before: object[], after: object[], status: number) {
  const paths = [before, after].map((data, i) => {
    const p = join(dir, 'frozen-' + i + '.json');
    writeFileSync(p, JSON.stringify(data));
    return p;
  });
  const result = spawnSync(process.execPath, [regression, ...paths], { encoding: 'utf8', timeout: 5000 });
  assert.ifError(result.error);
  assert.equal(result.status, status, result.stdout);
  assert.equal(result.stderr, '');
  assert.doesNotMatch(result.stdout, /private-|\.sarif|fixture-notes/);
  return JSON.parse(result.stdout);
}

test('frozen reporting cases reject lost columns and label changes even when resource costs improve', () => {
  const base = frozen('a');
  const pack = (row: object) => [register('private-example', 'held_out', [row])];
  const before = pack(base);
  const quicker = { ...before[0], left: { ...before[0].left, metrics: { source: 'private-note', runtimeMs: 1 } } };
  assert.equal(compare(before, [quicker], 0).status, 'unchanged');
  const missing = compare(before, pack({ ...base, observations: undefined }), 1);
  assert.equal(missing.groups[0].changed, 1);
  assert.equal(missing.before, missing.after);
  const relabel = compare(before, pack({ ...base, reviews: base.reviews.map(r => ({ ...r, verdict: 'incorrect' })) }), 1);
  assert.notEqual(relabel.before, relabel.after);
  assert.equal(relabel.groups[0].relabelled, 1);
  assert.equal(relabel.groups[0].before.incorrect, 0);
  assert.equal(relabel.groups[0].after.incorrect, 1);
  compare(before, pack({ ...base, left: undefined }), 3);
  compare(before, [...before, ...before], 3);
});

test('a review addition needs an owner and reason and cannot silently replace a frozen case', () => {
  const first = frozen('a'), second = frozen('b');
  const pack = (...cases: object[]) => [register('private-review', 'development', cases)];
  const before = pack(first);
  const both = pack(first, second);
  assert.equal(compare(before, both, 2).status, 'review_additions');
  assert.equal(compare(both, before, 1).groups[0].lost, 1);
  assert.equal(compare(both, pack(second, first), 0).status, 'unchanged');
  compare(before, pack(first, { ...second, owner: ' ' }), 3);
  compare(before, pack(first, { ...second, additionReason: '' }), 3);
  compare(before, pack({ ...first, reviews: [] }), 3);
});

test('product identity, decision coverage and side-specific labels survive a frozen comparison', () => {
  const base = frozen('a');
  const pack = (row: object) => register('private-review', 'held_out', [row]);
  const measured = (decisionMs: number) => pack({ ...base, observations: {
    left: { ...base.observations.left, decisionMs },
  } });
  const original = measured(100);
  const faster = measured(0);
  assert.equal(compare([original], [faster], 0).status, 'unchanged');
  assert.equal(compare([original], [pack(base)], 1).groups[0].changed, 1);
  const changedProducer = { ...faster, right: { ...faster.right, producer: 'private-replacement' } };
  assert.equal(compare([original], [changedProducer], 1).groups[0].relabelled, 1);
  const changedConfig = { ...faster, left: { ...faster.left, configuration: 'private-different' } };
  assert.equal(compare([original], [changedConfig], 1).groups[0].relabelled, 1);
  const confirmed = { ...base, reviews: base.reviews.map(r => ({ ...r, verdict: 'confirmed' })),
    observations: undefined, reason: 'policy', explanation: 'private-note', causeEvidence: 'private-note' };
  const swapped = compare([pack({ ...confirmed, left: false })], [pack({ ...confirmed, right: false })], 1);
  const { before, after } = swapped.groups[0];
  assert.deepEqual([before.leftConfirmed, before.rightConfirmed], [0, 1]);
  assert.deepEqual([after.leftConfirmed, after.rightConfirmed], [1, 0]);
});
