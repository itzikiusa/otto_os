import { test } from 'node:test';
import { spawnSync } from 'node:child_process';
import { tmpdir } from 'node:os';
import { createHash } from 'node:crypto';
import { fileURLToPath } from 'node:url';
import { mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import assert from 'node:assert/strict';

const script = fileURLToPath(new URL('../scripts/review-pairs.mjs', import.meta.url));
const plan = { version: 1, claim: 'review-repeat', owner: 'review-team', language: 'Example',
  family: 'formatting', left: 'one', right: 'two', registeredAt: '2020-01-01T00:00:00Z',
  population: { repository: 'private-repo', revision: 'a'.repeat(40),
    roots: 'private-folder', scope: 'all', policy: 'all', reviewWindow: 'month-1' },
  minimumPairs: 20, minimumChange: 0.05, maxIntervalWidth: 0.2 };
const hash = (data: string) => createHash('sha256').update(data).digest('hex');

function fixture() {
  const side = (producer: string) => ({ producer, report: 'private-' + producer, version: '1.0',
    configuration: 'private-profile', ruleSnapshot: 'rules', ...plan.population, complete: true,
    sha256: hash(producer), capturedAt: '2020-01-02T00:00:00Z' });
  return { version: 1, category: 'saved_review', split: 'held_out', sampling: 'sample', samplingNote: 'fixture',
    planHash: hash(JSON.stringify(plan)), independentExports: true, originalExports: true,
    left: side(plan.left), right: side(plan.right),
    cases: Array.from({ length: 40 }, (_, i) => ({
      id: 'private-item-' + i, incidentFamily: 'private-case-' + i, language: plan.language, family: plan.family,
      left: true, right: true,
      reviews: ['first', 'second'].map(reviewer => ({ reviewer, evidence: 'private-reference', verdict: 'confirmed' })),
      observations: { left: { repeated: false, decisionMs: 50, source: 'private-source' },
        right: { repeated: true, decisionMs: 5, source: 'private-source' } },
    })),
  };
}
function run(input: object | undefined, code: number, criteria = plan, originals: string[] = []) {
  const dir = mkdtempSync(join(tmpdir(), 'otto-review-pairs-'));
  try {
    const files = ['plan', 'observations'].map(name => join(dir, name));
    writeFileSync(files[0], JSON.stringify(criteria));
    if (input) writeFileSync(files[1], JSON.stringify(input));
    const paths = originals.map((contents, i) => {
      const path = join(dir, 'private-original-' + i);
      writeFileSync(path, contents);
      return path;
    });
    const result = spawnSync(process.execPath, [script, ...files.slice(0, input ? 2 : 1), ...paths], { encoding: 'utf8' });
    assert.ifError(result.error);
    assert.equal(result.status, code, result.stdout);
    assert.equal(result.stderr, '');
    assert.doesNotMatch(result.stdout, /private-|first|second/);
    return JSON.parse(result.stdout);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
}

test('paired repeat outcomes and review times remain distinct in both directions', () => {
  const source = fixture();
  const out = run(source, 0);
  assert.equal(out.status, 'fewer_left_repeats');
  assert.equal(out.left.decisionMs.mean, 50);
  assert.equal(out.right.repeats.value, 1);
  assert.equal(out.discordant.denominator, 40);
  assert.equal(out.examples.rightOnly.length, 64);
  for (const c of source.cases) {
    c.observations.left.repeated = true;
    c.observations.right.repeated = false;
  }
  assert.equal(run(source, 1).status, 'more_left_repeats');
});

test('missing, copied, stale or post-hoc evidence cannot show any comparison', () => {
  const source = fixture();
  const left = source.left;
  for (const input of [undefined, { ...source, split: 'development' }, { ...source, category: 'lint' },
    { ...source, independentExports: false }, { ...source, originalExports: false },
    { ...source, left: { ...left, sha256: source.right.sha256 } },
    { ...source, left: { ...left, roots: 'other' } }, { ...source, left: { ...left, ruleSnapshot: '' } },
    { ...source, left: { ...left, capturedAt: plan.registeredAt } }]) {
    const out = run(input, 2);
    assert.equal(out.status, 'unsupported');
    assert.equal(out.left, undefined);
  }
  assert.equal(run(source, 2, { ...plan, minimumPairs: 1 }).reason, 'plan_or_scope_changed');
  assert.equal(run({ ...source, left: { ...left, revision: 'different' } }, 3).status, 'invalid');
});

test('the same unplanned change on both exports cannot substitute a different population', () => {
  for (const key of Object.keys(plan.population)) {
    const pair = fixture();
    for (const side of [pair.left, pair.right]) Reflect.set(side, key, 'b'.repeat(40));
    const out = run(pair, 2);
    assert.equal(out.reason, 'plan_or_scope_changed', key);
    assert.equal(out.n, undefined);
  }
  const legacy = { ...plan };
  Reflect.deleteProperty(legacy, 'population');
  assert.equal(run(fixture(), 2, legacy).reason, 'population_not_registered');
});

test('calendar rollover is not a valid capture date', () => {
  const pair = fixture();
  pair.left.capturedAt = '2020-02-31T00:00:00Z';
  assert.equal(run(pair, 2).reason, 'missing_provenance');
});

test('overlap, missing time, unresolved labels, tiny samples and ties cannot win', () => {
  const a = fixture();
  a.cases[0].incidentFamily = a.cases[1].incidentFamily;
  assert.equal(run(a, 2).reason, 'independent_incidents_required');
  const b = fixture();
  Reflect.deleteProperty(b.cases[0].observations.left, 'decisionMs');
  assert.equal(run(b, 2).reason, 'missing_review_measurement');
  const c = fixture();
  c.cases[0].reviews.pop();
  // A time to decision on an undecided row is a malformed measurement.
  assert.equal(run(c, 3).status, 'invalid');
  Reflect.deleteProperty(c.cases[0].observations.left, 'decisionMs');
  Reflect.deleteProperty(c.cases[0].observations.right, 'decisionMs');
  assert.equal(run(c, 2).reason, 'review_incomplete');
  const d = fixture();
  assert.equal(run({ ...d, cases: d.cases.slice(0, 3) }, 2).reason, 'too_few_pairs');
  for (const item of d.cases) item.observations.right.repeated = false;
  const tie = run(d, 2);
  assert.equal(tie.discordant.value, null);
  assert.equal(tie.status, 'inconclusive');
  d.cases[0].observations.right.repeated = true;
  assert.equal(run(d, 2).reason, 'uncertainty_too_wide');
});

test('originals bind to the recorded bytes in order without publishing contents or paths', () => {
  const source = fixture();
  assert.equal(run(source, 0).exportIntegrity, 'declared_only');
  assert.equal(run(source, 0, plan, ['one', 'two']).exportIntegrity, 'bytes_matched');
  for (const [left, right, reason] of [
    ['two', 'one', 'left_export_mismatch'],
    ['one', 'two\n', 'right_export_mismatch'],
    ['one', 'private-edited', 'right_export_mismatch'],
  ]) {
    const result = run(source, 2, plan, [left, right]);
    assert.equal(result.reason, reason);
    assert.equal(result.left, undefined);
    assert.equal(result.examples, undefined);
  }
  assert.equal(run(source, 3, plan, ['one']).status, 'invalid');
  source.left.sha256 = hash('');
  assert.equal(run(source, 2, plan, ['', 'two']).reason, 'left_export_mismatch');
});
