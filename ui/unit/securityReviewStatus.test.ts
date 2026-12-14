import { createHash } from 'node:crypto';
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { mkdtempSync, rmSync, symlinkSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { after, test } from 'node:test';
import { fileURLToPath } from 'node:url';

const cli = fileURLToPath(new URL('../scripts/security-review-status.mjs', import.meta.url));
const dir = mkdtempSync(join(tmpdir(), 'otto-review-cli-'));
after(() => rmSync(dir, { recursive: true, force: true }));
const counts = { total: 10, open: 4, in_progress: 3, not_relevant: 3, false_positives: 1 };
const report = { ...counts, truncated: false, skipped_engines: 0 };
const legacy = { ...report, false_positives: undefined };
const marker = 'private-fixture-path';
let sequence = 0;

function save(data: unknown) {
  const path = join(dir, marker + sequence++ + '.json');
  writeFileSync(path, JSON.stringify(data));
  return path;
}

function run(code: number, args: string[], input: unknown = report) {
  const result = spawnSync(process.execPath, [cli, ...args], {
    input: typeof input === 'string' ? input : JSON.stringify(input), encoding: 'utf8', timeout: 5000,
  });
  assert.ifError(result.error);
  assert.equal(result.stderr, '');
  assert.equal(result.status, code, result.stdout);
  assert.doesNotMatch(result.stdout, new RegExp(marker));
  assert.equal(result.stdout.trimEnd().split('\n').length, 1);
  return JSON.parse(result.stdout);
}

test('offline review counts are stable across stdin and files and never double-count dismissals', () => {
  const expected = { status: 'reported', counts, checks: [], delta: null };
  assert.deepEqual(run(0, []), expected);
  assert.deepEqual(run(0, ['-']), expected);
  assert.deepEqual(run(0, [save(report)], ''), expected);
  assert.deepEqual(run(0, [], legacy).counts, { ...counts, false_positives: null });
});

test('max-open uses an inclusive limit and records a zero threshold', () => {
  assert.equal(run(0, ['--max-open', '4']).status, 'passed');
  const failed = run(1, ['--max-open', '0']);
  assert.equal(failed.status, 'policy_failed');
  assert.deepEqual(failed.checks, [{ rule: 'max_open', actual: 4, limit: 0, passed: false }]);
});

test('thresholds apply in fixed order and growth compares only open counts', () => {
  const policy = save({ version: 1, max_unreviewed_growth: 0, max_in_progress: 2, max_open: 4 });
  const previous = save({ ...legacy, open: 2, total: 11, not_relevant: 6 });
  const result = run(1, [save(report), '--policy', policy, '--previous', previous]);
  assert.deepEqual(result.delta, { total: -1, open: 2, in_progress: 0, not_relevant: -3, false_positives: null });
  assert.deepEqual(result.checks, [
    { rule: 'max_open', actual: 4, limit: 4, passed: true },
    { rule: 'max_in_progress', actual: 3, limit: 2, passed: false },
    { rule: 'max_unreviewed_growth', actual: 2, limit: 0, passed: false },
  ]);
  const lower = run(0, ['--previous', save(report), '--policy', policy],
    { ...report, open: 3, in_progress: 2, not_relevant: 5, false_positives: 3 });
  assert.equal(lower.status, 'passed');
  assert.equal(lower.delta.open, -1);
  assert.equal(lower.delta.false_positives, 2);
  assert.equal(run(0, ['--previous', save(report)], legacy).delta.false_positives, null);
});

test('incomplete reports fail before backlog comparisons, including a partial baseline', () => {
  const incomplete = { ...report, truncated: true };
  assert.deepEqual(run(2, ['--max-open', '0'], incomplete),
    { status: 'incomplete', source: 'current', counts, truncated: true, skipped_engines: 0 });
  const result = run(2, ['--previous', save({ ...report, skipped_engines: 2 })]);
  assert.deepEqual(result, { status: 'incomplete', source: 'previous', counts, truncated: false, skipped_engines: 2 });
});

test('a changed project scope blocks a comparison and the flag must be boolean', () => {
  const changed = { ...report, scope_changed: true };
  assert.deepEqual(run(2, [], changed), {
    status: 'incomplete', source: 'current', counts, truncated: false, skipped_engines: 0, scope_changed: true,
  });
  assert.equal(run(2, ['--previous', save(changed)]).source, 'previous');
  assert.deepEqual(run(0, [], { ...report, scope_changed: false }), run(0, []));
  for (const scope_changed of [null, 0, 'false']) {
    assert.equal(run(3, [], { ...report, scope_changed }).status, 'invalid_input');
  }
});

test('rejects malformed and inconsistent reports without exposing input or file paths', () => {
  const text = JSON.stringify(report);
  for (const data of [
    '', marker, null, [], {}, { ...report, findings: [marker] }, { ...report, total: 11 },
    { ...report, false_positives: 4 }, { ...report, false_positives: null },
    { ...report, open: '4' }, { ...report, truncated: undefined }, { ...report, truncated: 0 },
    { ...report, skipped_engines: -1 }, { ...report, skipped_engines: 1.1 },
    { ...report, skipped_engines: Number.MAX_SAFE_INTEGER + 1 },
    text.replace('"open":4', '"open":5,"open":4'), text.replace('"open":4', '"open":4.00000000000000001'),
    ' '.repeat(65536) + text,
  ]) {
    assert.deepEqual(run(3, [], data), { status: 'invalid_input', source: 'current' });
  }
  assert.deepEqual(run(3, [join(dir, marker)]), { status: 'invalid_input', source: 'current' });
  assert.deepEqual(run(3, ['--previous', save({ error: marker })]), { status: 'invalid_input', source: 'previous' });
});

test('malformed policies, missing growth baseline, and conflicting options fail closed', () => {
  for (const policy of [
    {}, { version: 1 }, { version: 2, max_open: 0 }, { version: 1, max_open: 0, [marker]: 1 },
    { version: 1, max_open: null }, { version: 1, max_in_progress: -1 },
    { version: 1, max_open: '1' }, { version: 1, max_unreviewed_growth: 0 },
  ]) {
    assert.deepEqual(run(3, ['--policy', save(policy)]), { status: 'invalid_policy' });
  }
  assert.deepEqual(run(3, ['--policy', join(dir, marker)]), { status: 'invalid_policy' });
  for (const args of [
    ['--policy', 'a', '--max-open', '0'], ['--policy'], ['--previous', '-'], ['--max-open', '1.5'],
    ['--max-open', '-1'], ['--max-open', '1', '--max-open', '2'], ['--unknown'], ['a', 'b'],
  ]) {
    assert.deepEqual(run(3, args), { status: 'invalid_arguments' });
  }
});

function projects(entries: Record<string, unknown> = {}) {
  const folder = mkdtempSync(join(dir, marker));
  for (const [name, value] of Object.entries(entries)) {
    writeFileSync(join(folder, marker + name + '.json'), JSON.stringify(value));
  }
  return folder;
}

test('1,000 aggregate files add up without applying a per-project limit to the combined backlog', () => {
  const folder = projects(Object.fromEntries(Array.from({ length: 1000 }, (_, index) => [index, report])));
  writeFileSync(join(folder, 'notes.txt'), marker);
  assert.deepEqual(run(0, ['--projects', folder, '--max-open', '4']), {
    status: 'passed', projects: 1000, failures: [], delta: null,
    counts: { total: 10000, open: 4000, in_progress: 3000, not_relevant: 3000, false_positives: 1000 },
  });
});

test('offsetting growth fails the growing project, sorted by filename regardless of creation order', () => {
  const current = projects({ z: { ...report, open: 6, total: 12 }, a: { ...legacy, open: 2, total: 8 } });
  const previous = projects({ a: report, z: report });
  const policy = save({ version: 1, max_unreviewed_growth: 0 });
  const output = run(1, ['--projects', current, '--previous', previous, '--policy', policy]);
  assert.equal(output.status, 'policy_failed');
  assert.equal(output.projects, 2);
  assert.deepEqual(output.counts, { total: 20, open: 8, in_progress: 6, not_relevant: 6, false_positives: null });
  assert.deepEqual(output.delta, { total: 0, open: 0, in_progress: 0, not_relevant: 0, false_positives: null });
  assert.equal(output.failures.length, 1);
  assert.equal(output.failures[0].ordinal, 2);
  assert.equal(output.failures[0].delta.open, 2);
  assert.deepEqual(output.failures[0].checks, [{ rule: 'max_unreviewed_growth', limit: 0, actual: 2, passed: false }]);
});

test('a changed baseline scope, truncated current report and policy failure keep separate ordinals', () => {
  const current = projects({ c: report, a: report, b: { ...report, truncated: true } });
  const previous = projects({ b: report, a: { ...report, scope_changed: true }, c: report });
  const output = run(2, ['--projects', current, '--previous', previous, '--max-open', '0']);
  assert.deepEqual(output, {
    status: 'incomplete', projects: 3, counts: null, delta: null,
    failures: [
      { ordinal: 1, status: 'incomplete', source: 'previous', counts, truncated: false, skipped_engines: 0, scope_changed: true },
      { ordinal: 2, status: 'incomplete', source: 'current', counts, truncated: true, skipped_engines: 0 },
      { ordinal: 3, status: 'policy_failed', counts,
        delta: { total: 0, open: 0, in_progress: 0, not_relevant: 0, false_positives: 0 },
        checks: [{ rule: 'max_open', actual: 4, limit: 0, passed: false }] },
    ],
  });
});

test('invalid rows, nonregular files and a mismatched set fail without exposing names', () => {
  const current = projects({ a: report, c: { private: marker }, e: { ...report, skipped_engines: 1 } });
  symlinkSync(save(report), join(current, marker + 'd.json'));
  const previous = projects({ b: report, c: report, d: report, e: report });
  assert.deepEqual(run(3, ['--projects', current, '--previous', previous]), {
    status: 'invalid_input', projects: 5, counts: null, delta: null,
    failures: [
      { ordinal: 1, status: 'invalid_input', source: 'previous', reason: 'missing_project' },
      { ordinal: 2, status: 'invalid_input', source: 'current', reason: 'missing_project' },
      { ordinal: 3, status: 'invalid_input', source: 'current' },
      { ordinal: 4, status: 'invalid_input', source: 'current', reason: 'invalid_file' },
      { ordinal: 5, status: 'incomplete', source: 'current', counts, truncated: false, skipped_engines: 1 },
    ],
  });
});

test('an empty or missing directory, conflicting flags and unsafe totals fail closed', () => {
  const folder = projects({ a: report, b: report });
  const empty = projects();
  assert.equal(run(3, ['--projects', empty]).reason, 'empty_directory');
  assert.equal(run(3, ['--projects', folder, '--previous', empty]).source, 'previous');
  assert.equal(run(3, ['--projects', join(dir, marker)]).reason, 'invalid_directory');
  assert.equal(run(3, ['--projects', folder, '--previous', save(report)]).reason, 'invalid_directory');
  for (const args of [['--projects'], ['--projects', '-'], ['--projects', folder, '-'], ['--projects', folder, '--projects', folder]]) {
    assert.equal(run(3, args).status, 'invalid_arguments');
  }
  const total = Number.MAX_SAFE_INTEGER;
  const overflow = projects({ a: { ...report, total, open: total - 6 }, b: report });
  for (const source of ['current', 'previous']) {
    const args = source === 'current' ? ['--projects', overflow] : ['--projects', folder, '--previous', overflow];
    const output = run(3, args);
    assert.equal(output.counts, null);
    assert.deepEqual(output.failures, [{ ordinal: 2, status: 'invalid_input', source, reason: 'overflow' }]);
  }
});

const sha256 = (data: unknown) => createHash('sha256').update(JSON.stringify(data)).digest('hex');
function buildFixture() {
  const file = marker + 'a.json';
  const project = { file, repository: marker + ':sample', roots: ['src', 'lib'], revision: 'head' };
  const common = { version: 1, configuration_sha256: sha256('settings') };
  const current = { run_id: marker + 'new', build_id: '17' };
  const expected = { ...common, current, policy: { version: 1, max_open: 4 }, max_age_seconds: 600, projects: [project] };
  const now = Date.now();
  const manifest = { ...common, ...current, started_ms: now - 1000, finished_ms: now, complete: true,
    projects: [{ ...project, roots: ['lib', 'src'], sha256: sha256(report) }] };
  const args = (job: unknown = expected, input: unknown = manifest) =>
    ['--expect', save(job), '--manifest', save(input), '--policy', save(expected.policy)];
  return { expected, manifest, args };
}

test('strict saved review checks bind the actual stdin bytes to the build without echoing identifiers', () => {
  const { expected, manifest, args } = buildFixture();
  const ok = run(0, args());
  assert.equal(ok.status, 'passed');
  assert.deepEqual(ok.provenance, { version: 1, mode: 'saved_counts', projects: 1,
    current: { finished_ms: manifest.finished_ms, run_sha256: createHash('sha256').update(manifest.run_id).digest('hex') } });
  const failed = { ...report, open: 5, in_progress: 2 };
  const updated = { ...manifest, projects: [{ ...manifest.projects[0], sha256: sha256(failed) }] };
  assert.equal(run(1, args(expected, updated), failed).status, 'policy_failed');
  assert.equal(run(3, args(), failed).reason, 'artifact_mismatch');
  assert.equal(run(3, args(), JSON.stringify(report) + '\n').reason, 'artifact_mismatch');
  const incomplete = { ...report, open: 0, in_progress: 7, truncated: true };
  const partial = { ...manifest, projects: [{ ...manifest.projects[0], sha256: sha256(incomplete) }] };
  assert.equal(run(2, args(expected, partial), incomplete).status, 'incomplete');
  assert.equal(run(2, args(expected, { ...manifest, complete: false })).reason, 'unfinished_run');
  assert.equal(run(3, args({ ...expected, policy: { version: 1, max_open: 5 } })).reason, 'policy_mismatch');
});

test('strict checks reject stale, future, wrong revision, scope and build metadata before a policy decision', () => {
  const { expected, manifest, args } = buildFixture();
  const project = manifest.projects[0];
  const adjust = (patch: object) => ({ projects: [{ ...project, ...patch }] });
  for (const [patch, reason] of [
    [{ finished_ms: Date.now() + 60_000 }, 'invalid_time'],
    [{ started_ms: manifest.finished_ms + 1 }, 'invalid_time'],
    [{ configuration_sha256: sha256('other') }, 'configuration_mismatch'],
    [{ build_id: '18' }, 'build_id_mismatch'], [{ run_id: '19' }, 'run_id_mismatch'],
    [adjust({ revision: 'different' }), 'revision_mismatch'],
    [adjust({ repository: 'other' }), 'scope_mismatch'], [adjust({ roots: ['src'] }), 'scope_mismatch'],
    [adjust({ roots: ['lib', 'lib'] }), 'project_set_mismatch'], [adjust({ file: '../a.json' }), 'project_set_mismatch'],
  ] as const) {
    assert.equal(run(3, args(expected, { ...manifest, ...patch })).reason, reason);
  }
  assert.equal(run(2, args(expected, { ...manifest, started_ms: 1, finished_ms: 2 })).reason, 'expired_run');
  for (const flags of [['--expect', 'x'], ['--manifest', 'x'], ['--previous-manifest', 'x'], [...args(), '--previous', 'x']]) {
    assert.equal(run(3, flags).status, 'invalid_arguments');
  }
  const duplicate = args();
  writeFileSync(duplicate[3], JSON.stringify(manifest).replace('"complete":true', '"compl\\u0065te":false,"complete":true'));
  assert.equal(run(3, duplicate).status, 'invalid_input');
});

test('strict paired directories reject missing projects even when absent on both sides, and include private per-project digests', () => {
  const { expected, manifest, args } = buildFixture();
  const second = { ...expected.projects[0], file: marker + 'b.json', repository: 'second' };
  const previous = { build_id: '16', run_id: marker + 'old' };
  const scope = [...expected.projects, second];
  const job = { ...expected, previous, projects: scope.map(p => ({ ...p, previous_revision: 'prior' })) };
  const now = { ...manifest, projects: scope.map(p => ({ ...p, sha256: sha256(report) })) };
  const then = { ...now, ...previous, projects: now.projects.map(p => ({ ...p, revision: 'prior' })) };
  const pair = (current: string, baseline: string, prev: unknown = then) => [
    ...args(job, now), '--projects', current, '--previous', baseline, '--previous-manifest', save(prev),
  ];
  const full = projects({ a: report, b: report });
  const old = projects({ b: report, a: report });
  const pass = run(0, pair(full, old));
  assert.equal(pass.projects, 2);
  assert.equal(pass.delta.open, 0);
  assert.equal(pass.provenance.previous.finished_ms, then.finished_ms);
  assert.equal(run(3, pair(full, old, now)).reason, 'build_id_mismatch');
  assert.equal(run(3, pair(full, old, { ...then, configuration_sha256: sha256('old') })).reason, 'configuration_mismatch');
  assert.equal(run(3, pair(full, old, { ...then, projects: now.projects })).reason, 'revision_mismatch');
  assert.equal(run(3, pair(projects({ a: report }), projects({ a: report }))).reason, 'project_set_mismatch');
  const wrong = run(3, pair(full, projects({ a: report, b: legacy })));
  assert.equal(wrong.failures[0].reason, 'artifact_mismatch');
  assert.equal(wrong.failures[0].source, 'previous');
  assert.equal(wrong.delta, null);
  assert.equal(wrong.counts, null);
  assert.equal(wrong.provenance, undefined);
});

test('policy preview compares the same stdin snapshot and leaves the active exit code intact', () => {
  const relaxed = save({ version: 1, max_open: 4 });
  const strict = save({ version: 1, max_in_progress: 2, max_open: 0 });
  const args = ['--policy', relaxed, '--compare-policy', strict];
  const result = run(0, args);
  assert.deepEqual(result, run(0, args));
  assert.equal(result.status, 'passed');
  assert.deepEqual(result.preview, { version: 1, status: 'policy_failed', changed: true, checks: [
    { rule: 'max_open', actual: 4, limit: 0, passed: false },
    { rule: 'max_in_progress', actual: 3, limit: 2, passed: false },
  ] });
  assert.equal(run(1, ['--policy', strict, '--compare-policy', relaxed]).preview.status, 'passed');
  assert.equal(run(2, args, { ...report, truncated: true }).preview, undefined);
  assert.equal(run(2, args, { ...report, scope_changed: true }).preview, undefined);
  assert.equal(run(3, ['--compare-policy', save({ version: 1, max_unknown: 0 })]).source, 'proposed');
  assert.equal(run(3, [...args, '--compare-policy', strict]).status, 'invalid_arguments');
  const growth = save({ version: 1, max_unreviewed_growth: 0 });
  assert.equal(run(3, ['--compare-policy', growth]).status, 'invalid_policy');
  const previous = save({ ...report, total: 9, open: 3 });
  assert.equal(run(0, ['--compare-policy', growth, '--previous', previous]).preview.checks[0].actual, 1);
});

test('policy preview compares per-project limits privately and withholds a verdict for incomplete input', () => {
  const folder = mkdtempSync(join(dir, marker));
  for (const name of ['a', 'b']) writeFileSync(join(folder, marker + name + '.json'), JSON.stringify(report));
  const args = ['--projects', folder, '--max-open', '4', '--compare-policy', save({ version: 1, max_open: 3 })];
  const result = run(0, args);
  assert.equal(result.status, 'passed');
  assert.equal(result.preview.status, 'policy_failed');
  assert.equal(result.preview.changed, 2);
  assert.deepEqual(result.preview.comparisons.map((x: { ordinal: number }) => x.ordinal), [1, 2]);
  writeFileSync(join(folder, 'c.json'), JSON.stringify({ ...report, skipped_engines: 1 }));
  assert.equal(run(2, args).preview, undefined);
});
