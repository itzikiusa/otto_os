import { test } from 'node:test';
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';
import { createHash } from 'node:crypto';
import { compareSavedReports, compareReports, InputError } from '../src/modules/ide/security/compareReports.mjs';

const cli = fileURLToPath(new URL('../scripts/compare-review-reports.mjs', import.meta.url));
const lint = (version: string) => fileURLToPath(new URL(`../../examples/security-review/lint/lint-${version}.sarif`, import.meta.url));
const content = 'bda24bc7d0c753be9f7bc9af4032a5d70a44bac9d8f2d9a338591cb9480a0294';
const provenance = { repositoryUri: 'https://example.invalid/private', revisionId: 'a'.repeat(40) };
const driver = { name: 'lint', rules: [{ id: 'style', defaultConfiguration: { level: 'warning' } }] };
function report(results: unknown[], extra: object = {}) {
  return { version: '2.1.0', runs: [{ tool: { driver }, results, versionControlProvenance: [provenance], ...extra }] };
}
function row(column?: number, uri = 'labels.ts', base?: string) {
  return {
    ruleId: 'style', message: { text: 'private-message' },
    locations: [{ physicalLocation: { artifactLocation: { uri, uriBaseId: base }, region: { startLine: 6, startColumn: column } } }],
  };
}

test('paired lint exports keep line 6 columns 16 and 47 distinct and show only opt-in references', () => {
  const args = [cli, lint('8.69.0'), lint('8.75.0'), '--left-repo', 'lint-fixture', '--right-repo', 'lint-fixture',
    '--left-revision', content, '--right-revision', content];
  const plain = spawnSync(process.execPath, args, { encoding: 'utf8' });
  assert.equal(plain.status, 0);
  assert.doesNotMatch(plain.stdout, /labels\.ts|typescript-eslint|lint-fixture/);
  const run = spawnSync(process.execPath, [...args, '--details'], { encoding: 'utf8' });
  assert.equal(run.status, 0);
  const result = JSON.parse(run.stdout);
  assert.equal(result.left.occurrences, 7);
  assert.equal(result.right.occurrences, 5);
  assert.deepEqual(result.counts, { preciseCommon: 5, ambiguousLines: 0, leftOnly: 2, rightOnly: 0,
    priorityDifferences: 0, suppressionDifferences: 0, multiplicityDifferences: 0 });
  assert.deepEqual(result.details.common.map(({ left }: { left: { line: number; column: number } }) =>
    [left.line, left.column]), [[4, 19], [5, 7], [6, 16], [6, 47], [7, 10]]);
  assert.deepEqual(result.details.leftOnly.map((r: { line: number }) => r.line), [2, 3]);
});

test('provenance must agree across reports, runs, explicit values and complete revisions', () => {
  const a = report([]);
  const missing = report([], { versionControlProvenance: [] });
  assert.throws(() => compareReports(a, missing), /full_revision/);
  const side = { repo: provenance.repositoryUri, revision: provenance.revisionId.toUpperCase() };
  assert.equal(compareReports(a, missing, { right: side }).status, 'ok');
  assert.throws(() => compareReports(a, a, { left: { ...side, repo: 'another' } }), /conflicting/);
  assert.throws(() => compareReports(a, a, { right: { ...side, revision: 'b'.repeat(40) } }), /conflicting/);
  assert.throws(() => compareReports(a, report([], { versionControlProvenance: [provenance, provenance] })), /ambiguous/);
  for (const change of [{ repositoryUri: 'different' }, { revisionId: 'b'.repeat(40) }, { mappedTo: { uri: 'file:///other' } }]) {
    const other = report([], { versionControlProvenance: [{ ...provenance, ...change }] });
    assert.throws(() => compareReports(a, other), /different/);
    assert.throws(() => compareReports(a, { ...a, runs: [...a.runs, ...other.runs] }), /inconsistent/);
  }
  for (const revision of ['aa', 'v1', 'a'.repeat(41), 'x'.repeat(64)]) {
    assert.throws(() => compareReports(a, missing, { right: { ...side, revision } }), /full_revision/);
  }
});

test('Otto imported source and escaped ROOT_0 match bare primary paths, without mixing other roots or engines', () => {
  const result = { ...row(16, 'labels%2Ets', 'ROOT_0'), properties: { ottoSource: { name: 'lint', version: '1' }, engine: 'sarif' } };
  const otto = { tool: { driver: { name: 'Otto' } } };
  const match = compareReports(report([row(16)]), report([result, row(16, 'labels.ts', 'ROOT_1')], otto));
  assert.equal(match.status, 'incomplete');
  assert.equal(match.counts.preciseCommon, 1);
  assert.equal(match.right.unsupportedRoots, 1);
  const other = compareReports(report([row(16)]), report([result], { ...otto, originalUriBaseIds: { ROOT_0: { uri: 'subdir/' } } }));
  assert.equal(other.counts.preciseCommon, 0);
  assert.equal(other.right.unsupportedRoots, 1);
  const native = (engine: string) => report([{ ...row(16), properties: { engine } }], otto);
  assert.equal(compareReports(native('one'), native('two')).counts.preciseCommon, 0);
});

test('missing columns, different ranges, rules, tools and coordinate units do not force same-line pairings', () => {
  for (const candidate of [
    report([row()]), report([row(47)]), report([{ ...row(16), ruleId: 'another' }]),
    report([row(16)], { tool: { driver: { name: 'other' } } }),
    report([row(16)], { columnKind: 'unicodeCodePoints' }),
    report([{ ...row(16), locations: [{ physicalLocation: {
      artifactLocation: { uri: 'labels.ts' }, region: { startLine: 6, startColumn: 16, endColumn: 40 },
    } }] }]),
  ]) {
    const comparison = compareReports(report([row(16), row(48)]), candidate);
    assert.equal(comparison.counts.preciseCommon, 0);
    assert.equal(comparison.counts.ambiguousLines, 1);
    assert.equal(comparison.counts.leftOnly, 0);
    assert.equal(comparison.left.ambiguousOccurrences, 2);
  }
  assert.equal(compareReports(report([row()]), report([row()])).counts.preciseCommon, 0);
  const partial = compareReports(report([row(16), row(47)]), report([row(16), row()]));
  assert.equal(partial.counts.preciseCommon, 1);
  assert.equal(partial.counts.ambiguousLines, 1);
});

test('duplicate rows and changed priority and suppression remain distinct measures', () => {
  const changed = { ...row(16), level: 'error', suppressions: [{ status: 'accepted', justification: 'private-justification' }] };
  const result = compareReports(report([row(16), row(16)]), report([changed, row(11, 'other.ts')]), { details: true });
  assert.equal(result.left.distinctReferences, 1);
  assert.equal(result.left.commonOccurrences, 2);
  assert.equal(result.right.commonOccurrences, 1);
  assert.equal(result.right.onlyOccurrences, 1);
  assert.equal(result.counts.priorityDifferences, 1);
  assert.equal(result.counts.suppressionDifferences, 1);
  assert.equal(result.counts.multiplicityDifferences, 1);
  assert.deepEqual(result.details.common[0].left.priorities, ['warning']);
  assert.deepEqual(result.details.common[0].right.suppressions, ['accepted']);
  assert.doesNotMatch(JSON.stringify(result), /private|https:/);
});

test('unsupported locations and failed runs remain visible in coverage, never copied to details', () => {
  const unsafe = ['/private/path', 'C:\\private', '../private', '%2e%2e/private', 'a%2Fprivate', 'https://private',
    'file:///private', 'x?q=private', 'x#private', 'x%00private', 'bad%private'];
  const a = report([...unsafe.map(path => row(16, path)), { ...row(16), ruleId: 'https://private' },
    { ...row(16), kind: 'pass' }, { ...row(16), baselineState: 'absent' }], { invocations: [{ executionSuccessful: false }] });
  const result = compareReports(a, report([], { results: undefined }), { details: true });
  assert.equal(result.status, 'incomplete');
  assert.equal(result.left.unplaced, unsafe.length + 1);
  assert.equal(result.left.excludedKinds, 2);
  assert.equal(result.left.failedRuns, 1);
  assert.equal(result.right.missingResultSets, 1);
  assert.equal(result.left.occurrences, 0);
  assert.doesNotMatch(JSON.stringify(result), /private|https:/);
});

test('invalid input and absent identity exit 2 without revealing filenames or parser output', () => {
  assert.throws(() => compareReports({ version: '2.0.0', runs: [] }, report([])), /expected_sarif/);
  for (const first of [lint('8.69.0'), lint('missing')]) {
    const result = spawnSync(process.execPath, [cli, first, lint('8.75.0')], { encoding: 'utf8' });
    assert.equal(result.status, 2);
    assert.equal(result.stderr, '');
    assert.equal(JSON.parse(result.stdout).status, 'invalid');
    assert.doesNotMatch(result.stdout, /\.sarif|missing|examples/);
  }
});

test('an empty partial export is never treated as complete', () => {
  const compared = compareReports(report([], { properties: { ottoIncomplete: true } }), report([]));
  assert.equal(compared.status, 'incomplete');
  assert.equal(compared.left.partialExports, 1);
  assert.equal(compared.right.partialExports, 0);
});

test('the browser can explicitly reconcile unverified exports but never marks them complete', () => {
  const known = report([row(16)]);
  const unknown = report([row(16)], { versionControlProvenance: undefined });
  assert.throws(() => compareReports(unknown, unknown), InputError);
  for (const [l, r] of [[unknown, known], [known, unknown], [unknown, unknown]]) {
    const result = compareReports(l, r, { allowUnverified: true, details: true });
    assert.equal(result.status, 'incomplete');
    assert.equal(result.reason, 'missing_provenance');
    assert.equal(result.left.unverifiedRuns, Number(l === unknown));
    assert.equal(result.right.unverifiedRuns, Number(r === unknown));
    assert.equal(result.details.common.length, 1);
  }
  const complete = compareReports(known, known, { allowUnverified: true });
  assert.equal(complete.status, 'ok');
  assert.equal(complete.reason, undefined);
  const cliResult = spawnSync(process.execPath, [cli, lint('8.69.0'), lint('8.75.0'), '--allow-unverified'], { encoding: 'utf8' });
  assert.equal(cliResult.status, 2);
  assert.equal(JSON.parse(cliResult.stdout).reason, 'invalid_arguments');
});

test('unverified mode preserves known fields across runs and rejects malformed or conflicting metadata', () => {
  const opts = { allowUnverified: true };
  const known = report([]);
  const empty = report([], { versionControlProvenance: [] });
  const mixed = { ...known, runs: [...known.runs, ...empty.runs] };
  const repo = report([], { versionControlProvenance: [{ repositoryUri: provenance.repositoryUri }] });
  assert.equal(compareReports(repo, mixed, opts).left.unverifiedRuns, 1);
  for (const metadata of [{ repositoryUri: 'elsewhere' }, { revisionId: 'b'.repeat(40) }, { mappedTo: { uri: 'subdir/' } }]) {
    const other = report([], { versionControlProvenance: [metadata] });
    assert.throws(() => compareReports(mixed, other, opts), /different/);
    assert.throws(() => compareReports({ ...mixed, runs: [...mixed.runs, ...other.runs] }, empty, opts), /inconsistent/);
  }
  assert.throws(() => compareReports(repo, empty, { ...opts, left: { repo: 'elsewhere' } }), /conflicting/);
  for (const invalid of [{ revisionId: 'abc' }, { repositoryUri: '' }, { revisionId: null }]) {
    assert.throws(() => compareReports(report([], { versionControlProvenance: [invalid] }), empty, opts), /full_revision/);
  }
});

test('same-line reasons expose only explicit differences, without producer text', () => {
  const left = report([row(16)]);
  const cases = [
    [report([row()]), ['missing_column']],
    [report([row(17)]), ['location']],
    [report([{ ...row(16), ruleId: 'other' }]), ['rule']],
    [report([row(16)], { tool: { driver: { name: 'private-producer' } } }), ['producer']],
    [report([{ ...row(), ruleId: 'other' }]), ['rule', 'missing_column']],
  ] as const;
  for (const [right, reasons] of cases) {
    const result = compareReports(left, right, { details: true });
    assert.deepEqual(result.details.ambiguous[0].reasons, reasons);
    assert.doesNotMatch(JSON.stringify(result), /private-producer/);
  }
});

test('identity origins are counted per field and per run without exposing values', () => {
  const both = report([]);
  const partial = report([], { versionControlProvenance: [{ repositoryUri: provenance.repositoryUri }] });
  const missing = report([], { versionControlProvenance: [] });
  const mixed = { ...both, runs: [...both.runs, ...partial.runs, ...missing.runs] };
  const result = compareReports(mixed, mixed, {
    left: { repo: provenance.repositoryUri, revision: provenance.revisionId },
    allowUnverified: true,
  });
  assert.deepEqual(result.left.provenance, {
    repository: { reported: 2, supplied: 1, missing: 0 },
    revision: { reported: 1, supplied: 2, missing: 0 },
  });
  assert.deepEqual(result.right.provenance, {
    repository: { reported: 2, supplied: 0, missing: 1 },
    revision: { reported: 1, supplied: 0, missing: 2 },
  });
  assert.equal(result.right.unverifiedRuns, 2);
  assert.equal(result.left.unverifiedRuns, 0);
  assert.equal(result.status, 'incomplete');
  assert.equal(JSON.stringify(result).includes(provenance.repositoryUri), false);
  assert.equal(JSON.stringify(result).includes(provenance.revisionId), false);
});

test('the worker and CLI reconcile recorded digests without modifying either source document', async () => {
  const hash = (s: string) => createHash('sha256').update(s).digest('hex');
  const stored = (fields: Record<string, string>) => report([], {
    versionControlProvenance: undefined, properties: { ottoReportedSource: fields },
  });
  const sealed = stored({ repositorySha256: hash(provenance.repositoryUri), revisionSha256: hash(provenance.revisionId) });
  const raw = report([]);
  const before = JSON.stringify([raw, sealed]);
  assert.equal((await compareSavedReports(sealed, raw)).status, 'ok');
  assert.equal((await compareSavedReports(raw, sealed)).status, 'ok');
  assert.equal(JSON.stringify([raw, sealed]), before);
  assert.throws(() => compareReports(raw, sealed), /digest_required/);
  await assert.rejects(compareSavedReports(sealed, raw, { left: { revision: 'a'.repeat(12) } }), /full_revision/);
  await assert.rejects(compareSavedReports(sealed, raw, { right: { repo: 'other' } }), /conflicting/);
  await assert.rejects(compareSavedReports(stored({ revisionSha256: 'raw' }), raw), /ambiguous/);
  const partial = stored({ revisionSha256: hash(provenance.revisionId) });
  assert.equal((await compareSavedReports(partial, raw, { allowUnverified: true })).status, 'incomplete');
  assert.equal((await compareSavedReports(partial, raw, { left: { repo: provenance.repositoryUri } })).left.provenance.repository.supplied, 1);
  const changed = report([], { versionControlProvenance: [{ ...provenance, revisionId: 'b'.repeat(40) }] });
  await assert.rejects(compareSavedReports(partial, changed, { allowUnverified: true }), /different_repository/);
});

test('re-exported rows retain their original column conventions', () => {
  const saved = (unit: string) => report([
    { ...row(3), properties: { ottoSource: { name: driver.name }, ottoColumnKind: unit, ottoSourceRunIndex: 2 } },
  ], { tool: { driver: { name: 'Otto' } } });
  const codePoints = report([row(3)], { columnKind: 'unicodeCodePoints' });
  assert.equal(compareReports(saved('unicodeCodePoints'), codePoints).counts.preciseCommon, 1);
  const different = compareReports(saved('utf16CodeUnits'), codePoints);
  assert.equal(different.counts.preciseCommon, 0);
  assert.equal(different.counts.ambiguousLines, 1);
  assert.equal(compareReports(saved('unknown'), codePoints).left.unplaced, 1);
});
