// I11/I12 offline accounting and identity for the four stored lint
// configurations (examples/security-review/lint). Saved documents only: no
// scanner, no network, no rule authoring.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { compareReports, InputError } from '../src/modules/ide/security/compareReports.mjs';
import { importSummary } from '../src/modules/ide/security/securityReportActions.ts';

const dir = new URL('../../examples/security-review/lint/', import.meta.url);
type Sarif = { version: string; runs: Record<string, any>[] };
const load = (name: string): Sarif => JSON.parse(readFileSync(new URL(name + '.sarif', dir), 'utf8'));
const CASES = { 'lint-8.69.0': 7, 'lint-8.75.0': 5, 'eslint-9.39.2': 3, 'biome-2.6.11': 1 } as const;
const REV = 'bda24bc7d0c753be9f7bc9af4032a5d70a44bac9d8f2d9a338591cb9480a0294';
const side = { repo: 'lint-fixture', revision: REV };
const ids = { left: side, right: side };
const clone = <T>(v: T): T => structuredClone(v);
/** received = excluded + unsupported roots + unplaced + saved occurrences. */
const reconciles = (s: { results: number; excludedKinds: number; unsupportedRoots: number; unplaced: number; occurrences: number }) => s.results === s.excludedKinds + s.unsupportedRoots + s.unplaced + s.occurrences;

/** The shape Otto's daemon exports: driver Otto, original producer kept in ottoSource, ROOT_0 paths. */
function asOttoExport(doc: Sarif): Sarif {
  const run = doc.runs[0];
  const { name, version } = run.tool.driver;
  return { version: '2.1.0', runs: [{
    tool: { driver: { name: 'Otto' } },
    originalUriBaseIds: {},
    results: run.results.map((r: any) => ({
      ...clone(r),
      properties: { ottoSource: { name, version } },
      locations: r.locations.map((l: any) => ({ physicalLocation: { ...clone(l.physicalLocation),
        artifactLocation: { ...l.physicalLocation.artifactLocation, uriBaseId: 'ROOT_0' } } })),
    })),
  }] };
}

test('each stored configuration accounts for every row: 7, 5, 3 and 1 positions, self and Otto-export round trip', () => {
  for (const [name, count] of Object.entries(CASES)) {
    const doc = load(name);
    const self = compareReports(doc, clone(doc), ids);
    assert.equal(self.status, 'ok', name);
    assert.equal(self.left.results, count, name);
    assert.equal(self.left.occurrences, count, name);
    assert.equal(self.left.distinctReferences, count, name + ': same-line columns stay distinct');
    assert.ok(reconciles(self.left), name);
    assert.deepEqual(self.counts, { preciseCommon: count, ambiguousLines: 0, leftOnly: 0, rightOnly: 0, priorityDifferences: 0, suppressionDifferences: 0, multiplicityDifferences: 0 });
    const trip = compareReports(doc, asOttoExport(doc), ids);
    assert.equal(trip.status, 'ok', name + ' via Otto export');
    assert.equal(trip.counts.preciseCommon, count, name + ' via Otto export');
    assert.equal(trip.right.unsupportedRoots, 0);
  }
  const total = Object.values(CASES).reduce((a, b) => a + b, 0);
  assert.equal(total, 16, 'all 16 positions');
});

test('excluded, unsupported, unplaced and saved rows reconcile with what was received', () => {
  const doc = load('lint-8.69.0');
  const run = doc.runs[0];
  const base = run.results[0];
  run.originalUriBaseIds = { ROOT_1: { uri: 'file:///second/' } };
  run.results.push(
    { ...clone(base), kind: 'pass' },
    { ...clone(base), baselineState: 'absent' },
    { ...clone(base), locations: [{ physicalLocation: { artifactLocation: { uri: 'labels.ts', uriBaseId: 'ROOT_1' }, region: { startLine: 2 } } }] },
    { ...clone(base), locations: [{ physicalLocation: { artifactLocation: { uri: '../outside.ts' }, region: { startLine: 1 } } }] },
  );
  const out = compareReports(doc, load('lint-8.69.0'), ids);
  assert.deepEqual(
    { results: out.left.results, excluded: out.left.excludedKinds, roots: out.left.unsupportedRoots, unplaced: out.left.unplaced, saved: out.left.occurrences },
    { results: 11, excluded: 2, roots: 1, unplaced: 1, saved: 7 });
  assert.ok(reconciles(out.left));
  assert.equal(out.status, 'incomplete', 'unsupported roots and unplaced rows keep the comparison incomplete');
  assert.equal(out.counts.preciseCommon, 7);
});

test('indexed rules, multiple producers and failed or partial runs keep their accounting', () => {
  // ruleIndex instead of ruleId resolves to the same rule.
  const indexed = load('lint-8.75.0');
  indexed.runs[0].tool.driver.rules = [{ id: '@typescript-eslint/no-unnecessary-condition' }];
  for (const r of indexed.runs[0].results) { delete r.ruleId; r.ruleIndex = 0; }
  assert.equal(compareReports(indexed, load('lint-8.75.0'), ids).counts.preciseCommon, 5);

  // Two producers in one document never merge, even at the same position (5:7).
  const both = load('lint-8.69.0');
  both.runs.push(load('biome-2.6.11').runs[0]);
  const mixed = compareReports(both, clone(both), ids);
  assert.equal(mixed.left.distinctReferences, 8);
  assert.equal(mixed.counts.preciseCommon, 8);
  const vsOne = compareReports(both, load('lint-8.69.0'), ids);
  assert.equal(vsOne.counts.leftOnly, 1, 'the Biome reference stays one-sided rather than pairing with ESLint');

  // A failed run still counts its rows but is never complete; an empty partial export is incomplete.
  const failed = load('eslint-9.39.2');
  failed.runs[0].invocations = [{ executionSuccessful: false }];
  const f = compareReports(failed, load('eslint-9.39.2'), ids);
  assert.equal(f.status, 'incomplete');
  assert.equal(f.left.failedRuns, 1);
  assert.equal(f.counts.preciseCommon, 3);
  const empty = load('biome-2.6.11');
  empty.runs[0].results = [];
  empty.runs[0].properties = { ottoIncomplete: true };
  const e = compareReports(empty, clone(empty), ids);
  assert.equal(e.status, 'incomplete');
  assert.equal(e.left.partialExports, 1);
  assert.equal(e.left.results, 0);
  const omitted = load('biome-2.6.11');
  delete omitted.runs[0].results;
  assert.equal(compareReports(omitted, load('biome-2.6.11'), ids).left.missingResultSets, 1);
});

test('I12: missing identity stays visible, reported and supplied identity must agree, conflicts are refused', () => {
  const a = load('lint-8.69.0'), b = load('lint-8.75.0');
  // Missing: strict mode refuses; unverified mode counts the runs and is never "ok".
  assert.throws(() => compareReports(a, b), (e: Error) => e instanceof InputError && e.message === 'repository_and_full_revision_required');
  const unverified = compareReports(a, b, { allowUnverified: true });
  assert.equal(unverified.status, 'incomplete');
  assert.equal(unverified.reason, 'missing_provenance');
  assert.deepEqual([unverified.left.unverifiedRuns, unverified.right.unverifiedRuns], [1, 1]);
  // Supplied identity makes the same pair reproducible: 5 common, 2 saved-only (lines 2 and 3).
  const verified = compareReports(a, b, { ...ids, details: true });
  assert.equal(verified.status, 'ok');
  assert.deepEqual([verified.counts.preciseCommon, verified.counts.leftOnly, verified.counts.rightOnly], [5, 2, 0]);
  assert.deepEqual(verified.details.leftOnly.map((r: any) => r.line + ':' + r.column).sort(), ['2:29', '3:30']);
  // Reported (embedded) identity.
  const withProv = (doc: Sarif, revisionId: string) => { const d = clone(doc); d.runs[0].versionControlProvenance = [{ repositoryUri: 'lint-fixture', revisionId }]; return d; };
  assert.equal(compareReports(withProv(a, REV), withProv(b, REV.toUpperCase())).status, 'ok', 'revisions compare case-insensitively');
  // Conflicting revisions between documents, between runs, and against a supplied value are refused.
  assert.throws(() => compareReports(withProv(a, REV), withProv(b, 'c'.repeat(64))), /different_repository_revision_or_root/);
  const twoRuns = withProv(a, REV);
  twoRuns.runs.push({ ...withProv(b, 'd'.repeat(40)).runs[0] });
  assert.throws(() => compareReports(twoRuns, withProv(a, REV)), /inconsistent_runs/);
  assert.throws(() => compareReports(withProv(a, REV), withProv(a, REV), { left: { revision: 'e'.repeat(64) } }), /conflicting_provenance/);
  assert.throws(() => compareReports(withProv(a, REV.slice(0, 12)), withProv(a, REV)), /repository_and_full_revision_required/, 'abbreviated revisions are refused');
});

test('I12: multi-root reorder never pairs rows across roots, and results are independent of input order', () => {
  const roots = (doc: Sarif, order: [string, string]) => {
    const d = clone(doc);
    const run = d.runs[0];
    run.originalUriBaseIds = { ROOT_1: { uri: 'file:///' + order[0] + '/' }, ROOT_2: { uri: 'file:///' + order[1] + '/' } };
    run.results.forEach((r: any, i: number) => { r.locations[0].physicalLocation.artifactLocation.uriBaseId = i % 2 ? 'ROOT_2' : 'ROOT_1'; });
    return d;
  };
  const x = compareReports(roots(load('lint-8.69.0'), ['a', 'b']), roots(load('lint-8.69.0'), ['b', 'a']), ids);
  assert.equal(x.status, 'incomplete');
  assert.equal(x.counts.preciseCommon, 0, 'reordered roots are not trusted to mean the same files');
  assert.equal(x.left.unsupportedRoots, 7);
  // Deterministic and reproducible: shuffled result order gives identical counts and details.
  const doc = load('lint-8.69.0');
  const shuffled = clone(doc);
  shuffled.runs[0].results.reverse();
  const one = compareReports(doc, load('lint-8.75.0'), { ...ids, details: true });
  const two = compareReports(shuffled, load('lint-8.75.0'), { ...ids, details: true });
  assert.deepEqual(two.counts, one.counts);
  const keyed = (o: any) => JSON.stringify([...o.details.common].map((c: any) => c.left.line + ':' + c.left.column).sort());
  assert.equal(keyed(two), keyed(one));
});

test('the import summary names every bucket, an unaccounted gap, and why a partial import stays incomplete', () => {
  const c = { received: 7, saved: 7, duplicates: 0, non_findings: 0, unsupported_locations: 0, incomplete_runs: 0 };
  assert.deepEqual(importSummary({ scan_id: 's', counts: c }), { title: 'Imported 7 of 7 results', body: '', partial: false });
  // The partial empty import from the scale spec: 1 received, 0 saved, 1 unsupported.
  const empty = importSummary({ scan_id: 's', counts: { ...c, received: 1, saved: 0, unsupported_locations: 1 } })!;
  assert.equal(empty.partial, true);
  assert.equal(empty.title, 'Imported 0 of 1 result');
  assert.match(empty.body, /^1 unsupported location · Saved as incomplete — CI status checks report it as incomplete/);
  // An incomplete run with all rows saved is still partial.
  assert.equal(importSummary({ scan_id: 's', counts: { ...c, incomplete_runs: 1 } })!.partial, true);
  // Rows that no bucket explains are named and keep the import partial.
  const gap = importSummary({ scan_id: 's', counts: { ...c, received: 9 } })!;
  assert.equal(gap.partial, true);
  assert.match(gap.body, /2 results not accounted for/);
  // Passes and merged duplicates alone are complete.
  const ok = importSummary({ scan_id: 's', counts: { ...c, received: 10_003, saved: 10_000, non_findings: 2, duplicates: 1 } })!;
  assert.equal(ok.partial, false);
  assert.equal(ok.body, '2 non-findings excluded · 1 duplicate location merged');
});
