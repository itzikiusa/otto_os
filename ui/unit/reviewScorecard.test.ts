import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { after, test } from 'node:test';
import { fileURLToPath } from 'node:url';
import { compareReports, type ReportReference } from '../src/modules/ide/security/compareReports.mjs';

const cli = fileURLToPath(new URL('../scripts/review-scorecard.mjs', import.meta.url));
const examples = fileURLToPath(new URL('../../examples/security-review/lint/', import.meta.url));
const fixture = JSON.parse(readFileSync(join(examples, 'review-register.json'), 'utf8'));
const dir = mkdtempSync(join(tmpdir(), 'otto-scorecard-'));
after(() => rmSync(dir, { recursive: true, force: true }));
function run(value: object, code: number) {
  const path = join(dir, 'register.json');
  writeFileSync(path, JSON.stringify(value));
  const child = spawnSync(process.execPath, [cli, path], { encoding: 'utf8', timeout: 5000 });
  assert.ifError(child.error);
  assert.equal(child.status, code, child.stdout);
  assert.equal(child.stderr, '');
  assert.doesNotMatch(child.stdout, /private-note|fixture-notes|README|\.sarif/);
  return JSON.parse(child.stdout);
}
function decision(reviewer: string, verdict: string) {
  return { reviewer, verdict, evidence: 'private-note' };
}
function row(id: string, left: boolean, right: boolean, verdict = 'confirmed') {
  return { id, left, right, language: 'Example', family: 'lint', reason: 'version', explanation: 'private-note',
    causeEvidence: 'notes', reviews: [decision('first', verdict), decision('second', verdict)] };
}

test('the saved lint case register matches every actual position and a single reviewer cannot establish precision', () => {
  const { revision, repository: repo } = fixture.left;
  const load = (file: string) => JSON.parse(readFileSync(join(examples, file), 'utf8'));
  const pair = compareReports(load(fixture.left.report), load(fixture.right.report),
    { left: { repo, revision }, right: { repo, revision }, details: true });
  const ref = (r: ReportReference) => r.line + ':' + r.column;
  for (const k of ['left', 'right'] as const) {
    const common = pair.details.common.map(r => ref(r[k]));
    const only = (k === 'left' ? pair.details.leftOnly : pair.details.rightOnly).map(ref);
    const listed = fixture.cases.filter((c: Record<string, boolean>) => c[k]).map((c: { id: string }) => c.id);
    assert.deepEqual([...common, ...only].sort(), listed.sort());
  }
  const result = run(fixture, 2);
  assert.deepEqual(result.paired, { both: 5, leftOnly: 2, rightOnly: 0, neither: 0 });
  assert.equal(result.unresolved, 7);
  assert.equal(result.reasonCounts.version, 2);
  assert.equal(result.groups[0].left.precision.value, null);
  assert.equal(result.groups[0].right.recall, null);
});

test('counts by language keep other review decisions and disagreements out of the precision denominator', () => {
  const mixed = [
    row('a', true, true), row('b', true, false, 'incorrect'), row('c', true, true, 'duplicate'),
    row('d', true, true, 'accepted'), row('e', false, true, 'irrelevant'),
    { ...row('f', false, true), language: 'Other' },
  ];
  const output = run({ ...fixture, cases: mixed }, 0);
  const [{ left, right }, other] = output.groups;
  assert.equal(left.precision.value, 0.5);
  assert.equal(left.precision.denominator, 2);
  assert.ok(Math.abs(left.precision.interval95[0] - 0.09453) < 0.0001);
  assert.equal(left.incorrectShare.value, 0.5);
  assert.equal(right.precision.value, 1);
  assert.equal(right.recall, null);
  assert.equal(other.left.precision.interval95, null);
  assert.equal(other.right.reported, 1);
});

test('reference coverage includes independently known positives missed on both sides and withholds recall on unresolved rows', () => {
  const job = { ...fixture, sampling: 'reference', referenceSet: 'reference_1', independent: true };
  const missing = row('missing', false, false);
  const conflict = row('conflict', true, false);
  conflict.reviews[1].verdict = 'incorrect';
  const undecided = run({ ...job, cases: [missing, conflict] }, 2);
  assert.equal(undecided.disagreements, 1);
  assert.equal(undecided.groups[0].left.recall, null);
  const outcome = { ...conflict, resolution: decision('third', 'confirmed') };
  const resolved = run({ ...job, cases: [missing, outcome] }, 0);
  assert.equal(resolved.groups[0].left.recall.value, 0.5);
  assert.equal(resolved.groups[0].right.recall.value, 0);
  assert.equal(resolved.disagreements, 1);
  assert.equal(resolved.unresolved, 0);
});

test('a repeat, mismatched scope or unreviewed explanation cannot qualify a comparison', () => {
  const a = row('a', true, false);
  for (const [patch, reason] of [
    [{ cases: [a, a] }, 'duplicate_case'],
    [{ cases: [{ ...a, reviews: [a.reviews[0], decision(' FIRST ', 'incorrect')] }] }, 'repeated_reviewer'],
    [{ right: { ...fixture.right, revision: 'other' } }, 'revision_mismatch'],
    [{ right: { ...fixture.right, policy: 'other' } }, 'policy_mismatch'],
    [{ left: { ...fixture.left, complete: false } }, 'incomplete_report'],
    [{ sampling: 'reference' }, 'missing_reference_set'],
    [{ cases: [{ ...a, causeEvidence: '' }] }, 'missing_difference_reason'],
  ] as const) assert.equal(run({ ...fixture, ...patch }, 3).reason, reason);
  const unknown = run({ ...fixture, cases: [{ ...a, reason: 'unknown' }] }, 2);
  assert.equal(unknown.reasonCounts.unknown, 1);
});

test('reports evidence, repeats and time against their own measured populations, without exposing sources', () => {
  const source = 'private-note';
  const left = { ...fixture.left, metrics: { source, runtimeMs: 513, cpuMs: 862, peakBytes: 2048, modelCalls: 0 } };
  const cases = [
    { ...row('a', true, true), observations: {
      left: { source, evidenceComplete: true, repeated: false, decisionMs: 0 },
      right: { source, repeated: true },
    } },
    { ...row('b', true, false), observations: { left: { source, evidenceComplete: false, decisionMs: 400 } } },
    row('c', true, true),
    { ...row('d', false, true), family: 'other', observations: { right: { source, evidenceComplete: true } } },
  ];
  const result = run({ ...fixture, left, cases }, 0);
  const [a, b] = result.groups;
  assert.deepEqual(result.runMetrics.left, { runtimeMs: 513, cpuMs: 862, peakBytes: 2048, modelCalls: 0 });
  assert.equal(result.runMetrics.right.modelCalls, null);
  assert.equal(a.left.reported, 3);
  assert.equal(a.left.evidenceCompleteness.denominator, 2);
  assert.equal(a.left.evidenceCompleteness.value, 0.5);
  assert.equal(a.left.repeatShare.denominator, 1);
  assert.equal(a.left.repeatShare.value, 0);
  assert.equal(a.right.repeatShare.value, 1);
  assert.equal(a.right.evidenceCompleteness.value, null);
  assert.equal(a.right.evidenceCompleteness.interval95, null);
  assert.equal(b.right.evidenceCompleteness.numerator, 1);
  assert.deepEqual(a.left.decisionMs, { count: 2, total: 400, mean: 200 });
  assert.deepEqual(a.right.decisionMs, { count: 0, total: null, mean: null });
});

test('rejects measurements without sources or matching observations and time for unresolved decisions', () => {
  const left = row('a', true, false);
  const source = 'private-note';
  const bad = (observations: unknown) => run({ ...fixture, cases: [{ ...left, observations }] }, 3).reason;
  assert.equal(bad({ right: { source, repeated: false } }), 'invalid_observation_side');
  for (const value of [null, { source }, { decisionMs: 42 }, { source, repeated: 1 }, { source, decisionMs: -1 },
    { source, evidenceComplete: 'false' }, { source, typo: 0 }]) {
    assert.equal(bad({ left: value }), 'invalid_measurement');
  }
  assert.equal(run({ ...fixture, left: { ...fixture.left, metrics: { source, modelCalls: 0.5 } } }, 3).reason, 'invalid_measurement');
  const unresolved = { ...left, reviews: [], observations: { left: { source, decisionMs: 1 } } };
  assert.equal(run({ ...fixture, cases: [unresolved] }, 3).reason, 'unresolved_decision_time');
});

test('neutral synthetic counts keep all zero-denominator ratios, recall, run metrics and timing null rather than zero', () => {
  const oneReviewer = (id: string, right: boolean, verdict: string) => ({
    ...row(id, true, right, verdict),
    reviews: [decision('first', verdict)],
  });
  const syntheticCases = [
    oneReviewer('s1', false, 'incorrect'),
    oneReviewer('s2', false, 'incorrect'),
    oneReviewer('s3', true, 'confirmed'),
    oneReviewer('s4', true, 'confirmed'),
    oneReviewer('s5', true, 'confirmed'),
    oneReviewer('s6', true, 'confirmed'),
    oneReviewer('s7', true, 'confirmed'),
  ];
  const result = run({ ...fixture, cases: syntheticCases }, 2);
  const zeroRatio = { numerator: 0, denominator: 0, value: null, interval95: null };
  const nullMetrics = { runtimeMs: null, cpuMs: null, peakBytes: null, modelCalls: null };

  assert.equal(result.status, 'incomplete');
  assert.equal(result.cases, 7);
  assert.equal(result.disagreements, 0);
  assert.equal(result.unresolved, 7);
  assert.deepEqual(result.paired, { both: 5, leftOnly: 2, rightOnly: 0, neither: 0 });
  assert.deepEqual(result.reasonCounts, {
    scope: 0, version: 2, policy: 0, suppression: 0, grouping: 0,
    import_loss: 0, evidence: 0, disagreement: 0, unknown: 0,
  });
  assert.deepEqual(result.runMetrics, { left: nullMetrics, right: nullMetrics });

  assert.equal(result.groups.length, 1);
  const [group] = result.groups;
  assert.deepEqual(group.decisions, { confirmed: 0, incorrect: 0, accepted: 0, duplicate: 0, irrelevant: 0, undecided: 7 });
  for (const [side, expectedReported, expectedLo] of [
    ['left', 7, 0.6456695649333126],
    ['right', 5, 0.5655175352168251],
  ] as const) {
    const metrics = group[side];
    assert.equal(metrics.reported, expectedReported);
    assert.deepEqual(metrics.counts, { confirmed: 0, incorrect: 0, accepted: 0, duplicate: 0, irrelevant: 0, undecided: expectedReported });
    assert.deepEqual(metrics.precision, zeroRatio);
    assert.deepEqual(metrics.incorrectShare, zeroRatio);
    assert.deepEqual(metrics.evidenceCompleteness, zeroRatio);
    assert.deepEqual(metrics.repeatShare, zeroRatio);
    assert.equal(metrics.recall, null);
    assert.deepEqual(metrics.decisionMs, { count: 0, total: null, mean: null });
    assert.equal(metrics.unresolvedShare.numerator, expectedReported);
    assert.equal(metrics.unresolvedShare.denominator, expectedReported);
    assert.equal(metrics.unresolvedShare.value, 1);
    assert.equal(metrics.unresolvedShare.interval95.length, 2);
    assert.ok(Math.abs(metrics.unresolvedShare.interval95[0] - expectedLo) < 1e-12);
    assert.equal(metrics.unresolvedShare.interval95[1], 1);
  }
});

test('resolved zero-eligible and zero-reported denominators still emit null values and intervals', () => {
  const nonEligible = [
    row('n1', true, false, 'accepted'),
    row('n2', true, false, 'duplicate'),
    row('n3', true, false, 'irrelevant'),
  ];
  const result = run({ ...fixture, cases: nonEligible }, 0);
  const zeroRatio = { numerator: 0, denominator: 0, value: null, interval95: null };
  const nullMetrics = { runtimeMs: null, cpuMs: null, peakBytes: null, modelCalls: null };

  assert.equal(result.status, 'reviewed');
  assert.equal(result.unresolved, 0);
  assert.equal(result.disagreements, 0);
  assert.deepEqual(result.runMetrics, { left: nullMetrics, right: nullMetrics });

  assert.equal(result.groups.length, 1);
  const [group] = result.groups;
  const { left, right } = group;
  assert.deepEqual(group.decisions, { confirmed: 0, incorrect: 0, accepted: 1, duplicate: 1, irrelevant: 1, undecided: 0 });
  assert.equal(left.reported, 3);
  assert.deepEqual(left.counts, { confirmed: 0, incorrect: 0, accepted: 1, duplicate: 1, irrelevant: 1, undecided: 0 });
  assert.deepEqual(left.precision, zeroRatio);
  assert.deepEqual(left.incorrectShare, zeroRatio);
  assert.deepEqual(left.evidenceCompleteness, zeroRatio);
  assert.deepEqual(left.repeatShare, zeroRatio);
  assert.equal(left.unresolvedShare.numerator, 0);
  assert.equal(left.unresolvedShare.denominator, 3);
  assert.equal(left.unresolvedShare.value, 0);
  assert.equal(left.unresolvedShare.interval95.length, 2);
  assert.equal(left.unresolvedShare.interval95[0], 0);
  assert.ok(Math.abs(left.unresolvedShare.interval95[1] - 0.5614970317550455) < 1e-12);
  assert.equal(left.recall, null);
  assert.deepEqual(left.decisionMs, { count: 0, total: null, mean: null });

  assert.equal(right.reported, 0);
  assert.deepEqual(right.counts, { confirmed: 0, incorrect: 0, accepted: 0, duplicate: 0, irrelevant: 0, undecided: 0 });
  assert.deepEqual(right.precision, zeroRatio);
  assert.deepEqual(right.incorrectShare, zeroRatio);
  assert.deepEqual(right.unresolvedShare, zeroRatio);
  assert.deepEqual(right.evidenceCompleteness, zeroRatio);
  assert.deepEqual(right.repeatShare, zeroRatio);
  assert.equal(right.recall, null);
  assert.deepEqual(right.decisionMs, { count: 0, total: null, mean: null });
});

type RatioOutput = {
  numerator: number;
  denominator: number;
  value: number | null;
  interval95: [number, number] | null;
};

type GroupOutput = {
  language: string;
  family: string;
  decisions: Record<string, number>;
  left: { reported: number; counts: Record<string, number>; [key: string]: unknown };
  right: { reported: number; counts: Record<string, number>; [key: string]: unknown };
};

function syntheticRegister(overrides: Record<string, unknown>) {
  const shared = {
    version: '1.0',
    configuration: 'config-1',
    repository: 'repo-1',
    revision: 'rev-1',
    scope: 'scope-1',
    policy: 'policy-1',
    complete: true,
  };
  return {
    version: 1,
    category: 'lint',
    sampling: 'sample',
    samplingNote: 'synthetic-sample-1',
    left: { report: 'report-left-1', producer: 'tool-1', ...shared },
    right: { report: 'report-right-1', producer: 'tool-2', ...shared },
    ...overrides,
  };
}

function syntheticCase(
  id: string,
  language: string,
  family: string,
  left: boolean,
  right: boolean,
  verdict = 'confirmed',
  extra: Record<string, unknown> = {},
) {
  return {
    id,
    left,
    right,
    language,
    family,
    reason: 'version',
    explanation: 'private-note',
    causeEvidence: 'evidence-1',
    reviews: [decision('reviewer-1', verdict), decision('reviewer-2', verdict)],
    ...extra,
  };
}

function assertWilsonRatio(ratio: RatioOutput, n: number, d: number, expectedLo: number, expectedHi: number) {
  assert.equal(ratio.numerator, n);
  assert.equal(ratio.denominator, d);
  assert.equal(ratio.value, n / d);
  assert.ok(Array.isArray(ratio.interval95) && ratio.interval95.length === 2);
  if (n === 0) assert.equal(ratio.interval95[0], 0);
  if (n === d) assert.equal(ratio.interval95[1], 1);
  assert.ok(Math.abs(ratio.interval95[0] - expectedLo) < 1e-12, `lo ${ratio.interval95[0]} vs ${expectedLo}`);
  assert.ok(Math.abs(ratio.interval95[1] - expectedHi) < 1e-12, `hi ${ratio.interval95[1]} vs ${expectedHi}`);
}

test('partitions interleaved cases by (language, family) in deterministic first-seen order and reconciles totals across groups', () => {
  const cases = [
    syntheticCase('case-1', 'lang-2', 'sast', true, true, 'confirmed'),
    syntheticCase('case-2', 'lang-1', 'lint', true, false, 'incorrect', { reason: 'version' }),
    syntheticCase('case-3', 'lang-2', 'lint', false, true, 'confirmed', { reason: 'scope' }),
    syntheticCase('case-4', 'lang-1', 'lint', true, true, 'confirmed'),
    syntheticCase('case-5', 'lang-2', 'sast', true, false, 'duplicate', { reason: 'grouping' }),
    syntheticCase('case-6', 'lang-2', 'lint', true, true, 'accepted'),
  ];
  const result = run(syntheticRegister({ cases }), 0);

  assert.equal(result.status, 'reviewed');
  assert.equal(result.cases, 6);
  assert.equal(result.unresolved, 0);
  assert.equal(result.disagreements, 0);
  assert.deepEqual(result.paired, { both: 3, leftOnly: 2, rightOnly: 1, neither: 0 });
  assert.deepEqual(result.reasonCounts, {
    scope: 1, version: 1, policy: 0, suppression: 0, grouping: 1,
    import_loss: 0, evidence: 0, disagreement: 0, unknown: 0,
  });

  const groups: GroupOutput[] = result.groups;
  assert.equal(groups.length, 3);
  assert.deepEqual(groups.map(g => [g.language, g.family]), [
    ['lang-2', 'sast'],
    ['lang-1', 'lint'],
    ['lang-2', 'lint'],
  ]);

  assert.deepEqual(groups[0].decisions, { confirmed: 1, incorrect: 0, accepted: 0, duplicate: 1, irrelevant: 0, undecided: 0 });
  assert.equal(groups[0].left.reported, 2);
  assert.deepEqual(groups[0].left.counts, { confirmed: 1, incorrect: 0, accepted: 0, duplicate: 1, irrelevant: 0, undecided: 0 });
  assert.equal(groups[0].right.reported, 1);
  assert.deepEqual(groups[0].right.counts, { confirmed: 1, incorrect: 0, accepted: 0, duplicate: 0, irrelevant: 0, undecided: 0 });

  assert.deepEqual(groups[1].decisions, { confirmed: 1, incorrect: 1, accepted: 0, duplicate: 0, irrelevant: 0, undecided: 0 });
  assert.equal(groups[1].left.reported, 2);
  assert.deepEqual(groups[1].left.counts, { confirmed: 1, incorrect: 1, accepted: 0, duplicate: 0, irrelevant: 0, undecided: 0 });
  assert.equal(groups[1].right.reported, 1);
  assert.deepEqual(groups[1].right.counts, { confirmed: 1, incorrect: 0, accepted: 0, duplicate: 0, irrelevant: 0, undecided: 0 });

  assert.deepEqual(groups[2].decisions, { confirmed: 1, incorrect: 0, accepted: 1, duplicate: 0, irrelevant: 0, undecided: 0 });
  assert.equal(groups[2].left.reported, 1);
  assert.deepEqual(groups[2].left.counts, { confirmed: 0, incorrect: 0, accepted: 1, duplicate: 0, irrelevant: 0, undecided: 0 });
  assert.equal(groups[2].right.reported, 2);
  assert.deepEqual(groups[2].right.counts, { confirmed: 1, incorrect: 0, accepted: 1, duplicate: 0, irrelevant: 0, undecided: 0 });

  const sumValues = (counts: Record<string, number>) => Object.values(counts).reduce((sum, n) => sum + n, 0);
  assert.equal(groups.reduce((sum, g) => sum + sumValues(g.decisions), 0), result.cases);
  assert.equal(groups.reduce((sum, g) => sum + g.left.reported, 0), result.paired.both + result.paired.leftOnly);
  assert.equal(groups.reduce((sum, g) => sum + g.right.reported, 0), result.paired.both + result.paired.rightOnly);
  for (const g of groups) {
    assert.equal(sumValues(g.left.counts), g.left.reported);
    assert.equal(sumValues(g.right.counts), g.right.reported);
  }
});

test('reference sampling with zero confirmed positives emits zero-denominator recall ratios rather than null', () => {
  const cases = [
    syntheticCase('case-1', 'lang-1', 'lint', true, true, 'incorrect'),
    syntheticCase('case-2', 'lang-1', 'lint', true, false, 'accepted', { reason: 'policy' }),
    syntheticCase('case-3', 'lang-1', 'lint', false, false, 'irrelevant'),
  ];
  const result = run(syntheticRegister({ sampling: 'reference', referenceSet: 'ref-1', independent: true, cases }), 0);
  const zeroRatio = { numerator: 0, denominator: 0, value: null, interval95: null };

  assert.equal(result.status, 'reviewed');
  assert.equal(result.unresolved, 0);
  assert.deepEqual(result.paired, { both: 1, leftOnly: 1, rightOnly: 0, neither: 1 });
  assert.equal(result.groups.length, 1);

  const [group] = result.groups;
  assert.deepEqual(group.decisions, { confirmed: 0, incorrect: 1, accepted: 1, duplicate: 0, irrelevant: 1, undecided: 0 });
  assert.deepEqual(group.left.recall, zeroRatio);
  assert.deepEqual(group.right.recall, zeroRatio);
  assertWilsonRatio(group.left.precision, 0, 1, 0, 0.7934506856227626);
  assertWilsonRatio(group.left.incorrectShare, 1, 1, 0.20654931437723745, 1);
  assertWilsonRatio(group.right.precision, 0, 1, 0, 0.7934506856227626);
  assertWilsonRatio(group.right.incorrectShare, 1, 1, 0.20654931437723745, 1);
});

test('partial completion excludes unresolved disagreements from precision denominators while isolating recall per group', () => {
  const cases = [
    syntheticCase('case-1', 'lang-1', 'lint', true, false, 'confirmed'),
    syntheticCase('case-2', 'lang-1', 'lint', true, false, 'incorrect'),
    syntheticCase('case-3', 'lang-1', 'lint', true, true, 'confirmed', {
      reviews: [decision('reviewer-1', 'confirmed'), decision('reviewer-2', 'incorrect')],
    }),
    syntheticCase('case-4', 'lang-1', 'lint', false, true, 'confirmed', {
      reviews: [decision('reviewer-1', 'confirmed')],
    }),
    syntheticCase('case-5', 'lang-2', 'lint', true, false, 'confirmed'),
    syntheticCase('case-6', 'lang-2', 'lint', false, false, 'confirmed'),
  ];
  const result = run(syntheticRegister({ sampling: 'reference', referenceSet: 'ref-2', independent: true, cases }), 2);
  const zeroRatio = { numerator: 0, denominator: 0, value: null, interval95: null };

  assert.equal(result.status, 'incomplete');
  assert.equal(result.cases, 6);
  assert.equal(result.disagreements, 1);
  assert.equal(result.unresolved, 2);

  const [incompleteGroup, completeGroup] = result.groups;
  assert.deepEqual(incompleteGroup.decisions, { confirmed: 1, incorrect: 1, accepted: 0, duplicate: 0, irrelevant: 0, undecided: 2 });
  assert.equal(incompleteGroup.left.reported, 3);
  assertWilsonRatio(incompleteGroup.left.precision, 1, 2, 0.09453120573423074, 0.9054687942657693);
  assertWilsonRatio(incompleteGroup.left.incorrectShare, 1, 2, 0.09453120573423074, 0.9054687942657693);
  assertWilsonRatio(incompleteGroup.left.unresolvedShare, 1, 3, 0.06149194472039621, 0.7923403991979522);
  assert.equal(incompleteGroup.left.recall, null);

  assert.equal(incompleteGroup.right.reported, 2);
  assert.deepEqual(incompleteGroup.right.precision, zeroRatio);
  assert.deepEqual(incompleteGroup.right.incorrectShare, zeroRatio);
  assertWilsonRatio(incompleteGroup.right.unresolvedShare, 2, 2, 0.34238022750665303, 1);
  assert.equal(incompleteGroup.right.recall, null);

  assert.deepEqual(completeGroup.decisions, { confirmed: 2, incorrect: 0, accepted: 0, duplicate: 0, irrelevant: 0, undecided: 0 });
  assertWilsonRatio(completeGroup.left.recall, 1, 2, 0.09453120573423074, 0.9054687942657693);
  assertWilsonRatio(completeGroup.right.recall, 0, 2, 0, 0.6576197724933469);
  assert.equal(result.groups.reduce((sum: number, g: GroupOutput) => sum + g.decisions.undecided, 0), result.unresolved);
});

test('computes exact Wilson 95% intervals and precision/incorrectShare symmetry for hand-computable fractions', () => {
  const expectedD4: ReadonlyArray<readonly [number, number, number]> = [
    [0, 0, 0.4898908364545973],
    [1, 0.04558726080970055, 0.6993581574175981],
    [2, 0.15003898915214947, 0.8499610108478506],
    [3, 0.30064184258240184, 0.9544127391902995],
    [4, 0.5101091635454027, 1],
  ];
  const d4Cases = expectedD4.flatMap(([confirmedCount]) =>
    Array.from({ length: 4 }, (_, index) =>
      syntheticCase(
        `case-${confirmedCount}-${index + 1}`,
        `lang-${confirmedCount}`,
        'lint',
        true,
        true,
        index < confirmedCount ? 'confirmed' : 'incorrect',
      ),
    ),
  );
  const d4Result = run(syntheticRegister({ cases: d4Cases }), 0);
  assert.equal(d4Result.status, 'reviewed');
  assert.equal(d4Result.groups.length, 5);

  for (const [k, lo, hi] of expectedD4) {
    const group = d4Result.groups[k];
    for (const side of ['left', 'right'] as const) {
      const precision: RatioOutput = group[side].precision;
      const incorrectShare: RatioOutput = group[side].incorrectShare;
      assertWilsonRatio(precision, k, 4, lo, hi);
      assertWilsonRatio(incorrectShare, 4 - k, 4, 1 - hi, 1 - lo);
      assert.equal(precision.value! + incorrectShare.value!, 1);
      assert.ok(Math.abs(incorrectShare.interval95![0] - (1 - precision.interval95![1])) < 1e-12);
      assert.ok(Math.abs(incorrectShare.interval95![1] - (1 - precision.interval95![0])) < 1e-12);
    }
  }

  const source = 'private-note';
  const refCases = [
    syntheticCase('ref-1', 'lang-1', 'sast', true, true, 'confirmed', {
      observations: {
        left: { source, evidenceComplete: true, repeated: true, decisionMs: 100 },
        right: { source, evidenceComplete: true, repeated: true, decisionMs: 50 },
      },
    }),
    syntheticCase('ref-2', 'lang-1', 'sast', true, true, 'confirmed', {
      observations: {
        left: { source, evidenceComplete: true, repeated: false, decisionMs: 200 },
        right: { source, evidenceComplete: false, repeated: true, decisionMs: 150 },
      },
    }),
    syntheticCase('ref-3', 'lang-1', 'sast', true, true, 'confirmed', {
      observations: {
        left: { source, evidenceComplete: true, repeated: false, decisionMs: 300 },
        right: { source, evidenceComplete: false, repeated: true, decisionMs: 250 },
      },
    }),
    syntheticCase('ref-4', 'lang-1', 'sast', false, true, 'confirmed', {
      observations: {
        right: { source, evidenceComplete: false, repeated: false, decisionMs: 350 },
      },
    }),
    syntheticCase('ref-5', 'lang-1', 'sast', false, false, 'confirmed'),
    syntheticCase('ref-6', 'lang-1', 'sast', true, false, 'incorrect', {
      observations: {
        left: { source, evidenceComplete: false, repeated: false, decisionMs: 400 },
      },
    }),
    syntheticCase('ref-7', 'lang-1', 'sast', true, false, 'incorrect', {
      observations: {
        left: { source, evidenceComplete: false, repeated: false, decisionMs: 500 },
      },
    }),
  ];
  const refResult = run(
    syntheticRegister({ sampling: 'reference', referenceSet: 'ref-3', independent: true, cases: refCases }),
    0,
  );
  assert.equal(refResult.status, 'reviewed');
  assert.equal(refResult.cases, 7);
  assert.deepEqual(refResult.paired, { both: 3, leftOnly: 2, rightOnly: 1, neither: 1 });

  const [group] = refResult.groups;
  assertWilsonRatio(group.left.precision, 3, 5, 0.2307242812760128, 0.882379225767352);
  assertWilsonRatio(group.left.incorrectShare, 2, 5, 0.11762077423264783, 0.769275718723987);
  assert.equal(group.left.precision.value + group.left.incorrectShare.value, 1);
  assert.ok(Math.abs(group.left.incorrectShare.interval95[0] - (1 - group.left.precision.interval95[1])) < 1e-12);
  assert.ok(Math.abs(group.left.incorrectShare.interval95[1] - (1 - group.left.precision.interval95[0])) < 1e-12);
  assertWilsonRatio(group.left.evidenceCompleteness, 3, 5, 0.2307242812760128, 0.882379225767352);
  assertWilsonRatio(group.left.repeatShare, 1, 5, 0.03622410863243014, 0.6244653702374747);
  assertWilsonRatio(group.left.recall, 3, 5, 0.2307242812760128, 0.882379225767352);
  assertWilsonRatio(group.left.unresolvedShare, 0, 5, 0, 0.43448246478317476);
  assert.deepEqual(group.left.decisionMs, { count: 5, total: 1500, mean: 300 });

  assertWilsonRatio(group.right.precision, 4, 4, 0.5101091635454027, 1);
  assertWilsonRatio(group.right.incorrectShare, 0, 4, 0, 0.4898908364545973);
  assert.equal(group.right.precision.value + group.right.incorrectShare.value, 1);
  assert.ok(Math.abs(group.right.incorrectShare.interval95[0] - (1 - group.right.precision.interval95[1])) < 1e-12);
  assert.ok(Math.abs(group.right.incorrectShare.interval95[1] - (1 - group.right.precision.interval95[0])) < 1e-12);
  assertWilsonRatio(group.right.evidenceCompleteness, 1, 4, 0.04558726080970055, 0.6993581574175981);
  assertWilsonRatio(group.right.repeatShare, 3, 4, 0.30064184258240184, 0.9544127391902995);
  assertWilsonRatio(group.right.recall, 4, 5, 0.37553462976252533, 0.9637758913675698);
  assertWilsonRatio(group.right.unresolvedShare, 0, 4, 0, 0.4898908364545973);
  assert.deepEqual(group.right.decisionMs, { count: 4, total: 800, mean: 200 });
});
