// Exercise the same selection, search, counts and review visibility as the UI.
// All evidence is preset. These are inert display labels, never executable paths.
import assert from 'node:assert/strict';
import { availableParallelism } from 'node:os';
import { parseArgs } from 'node:util';
import { Worker, isMainThread, parentPort, workerData } from 'node:worker_threads';
import { filterFindings, summarizeFindings } from '../src/modules/ide/security/securityViewModel.ts';
import { lookupCandidates } from '../src/modules/ide/security/securityLookup.ts';
import { reviewRows, reviewState } from '../src/modules/ide/security/securityReportActions.ts';

const metadata = { version: 2, suite: 'saved-report-mixed', synthetic: true };
const size = 10_000;
const ids = Array.from({ length: 101 }, (_, i) => 'CVE-2099-' + (10000 + i));
const aliases = ids.map(id => [id, id.toLowerCase()]);
const trace = (state, count, tail, truncated = false, cross = false) => ({
  state, truncated, steps: Array.from({ length: count }, (_, i) => ({
    symbol: i === count - 1 ? tail : 'step-' + i,
    ...(cross && i === count - 2 ? { root_index: 1 } : {}),
  })),
});
// Paired paths share all but their final label. The expected filter memberships
// below do not call the production predicates. Rotate depth and labels by report.
function fixtures(report) {
  const depth = 64 - (17 * report) % 63;
  const a = 'condition-A-' + report;
  const b = 'condition-B-' + report;
  return [
    ['vulnerability', trace('called', 2, 'direct'), ['called']],
    ['vulnerability', trace('called', depth, a, false, true), ['called', 'cross_repo']],
    ['vulnerability', trace('no_call_found', 0), ['no_call_found']],
    ['vulnerability', trace('dependency_only', 0), ['dependency_only', 'needs_review']],
    ['vulnerability', trace('dependency_only', 12, 'nested dependency'), ['dependency_only', 'needs_review']],
    ['sast', trace('flow_reported', depth, b, false, true), ['flow_reported', 'cross_repo']],
    ['sast', trace('flow_reported', depth, a, true), ['flow_reported', 'partial', 'needs_review']],
    ['sast', undefined, ['unassessed', 'needs_review']],
    ['secret', undefined, []],
    ['vulnerability', trace('called', depth, b, true), ['called', 'partial', 'needs_review']],
  ];
}

const filters = [...new Set(fixtures(0).flatMap(c => c[2]))];
const all = {
  severity: 'all', checkFilter: 'all', engineFilter: 'all', repoFilter: 'all',
  relevanceFilter: 'all', search: '', showSuppressed: false,
};
const counters = () => ({
  queued: 0, dismissed: 0, falsePositives: 0, pending: 0, textSearches: 0,
  overlappingFilters: Object.fromEntries(filters.map(name => [name, 0])),
});

function sameRows(actual, expected, label) {
  assert.equal(actual.length, expected.length, label + ' count');
  for (let i = 0; i < actual.length; i++) {
    if (actual[i] !== expected[i]) throw new Error(label + ' identity or order mismatch at ' + i);
  }
}

function checkReport(report, reports, totals) {
  const cases = fixtures(report);
  const suppressions = {}, in_progress = {}, false_positives = [];
  const expected = Object.fromEntries(filters.map(name => [name, []]));
  const findings = [];
  const expectedSearch = [];
  // Each block of 100 includes every state both reviewed and unreviewed.
  // Half of the dismissed rows are explicitly labeled false positives.
  for (let i = 0; i < size; i++) {
    const index = (i + report) % cases.length;
    const [check, reachability, membership] = cases[index];
    const fingerprint = 'row-' + (report * size + i);
    const id = (i + 7 * report) % ids.length;
    const row = {
      fingerprint, check, reachability, engine: 'fixture', severity: 'medium',
      path: 'saved-report', root: '/synthetic', rule: ids[id], cve_ids: aliases[id],
    };
    findings.push(row);
    if (i % 100 < 10) {
      suppressions[fingerprint] = 'fixture';
      if (i % 200 < 10) false_positives.push(fingerprint);
    } else if (i % 100 < 20) in_progress[fingerprint] = { repo_id: 'fixture', number: i + 1 };
    else {
      for (const name of membership) expected[name].push(row);
      if (id === report % ids.length && membership.includes('called')) expectedSearch.push(row);
    }
  }
  const detail = { scan: { engines: [] }, findings, annotations: { suppressions, in_progress, false_positives } };
  const t = performance.now();
  const review = reviewState(detail);
  const summary = summarizeFindings(detail, false, 'all', review.suppressions);
  const actual = filters.map(name => filterFindings(findings, review.suppressions, { ...all, reachFilter: name }));
  const lookup = lookupCandidates(findings, 'id:' + ids[report % ids.length], 'called');
  const hits = filterFindings(lookup.rows, review.suppressions, { ...all, reachFilter: 'called' });
  const pending = reviewRows(findings, 'in_progress', review);
  const dismissed = reviewRows(findings, 'not_relevant', review);
  const flagged = reviewRows(findings, 'false_positive', review);
  const elapsed = performance.now() - t;
  // Verify the returned occurrences and their order against fixture positions.
  // Checking only the totals would miss two findings trading places.
  sameRows(pending, findings.filter((_, i) => i % 100 >= 10 && i % 100 < 20), 'pending PRs');
  sameRows(dismissed, findings.filter((_, i) => i % 100 < 10), 'dismissed');
  sameRows(flagged, findings.filter((_, i) => i % 200 < 10), 'false positives');
  assert.equal(review.flaggedCount, flagged.length);
  assert.deepEqual(review.counts, { pending: 1000, dismissed: 1000 });
  assert.equal(review.falsePositives.size, 500);
  for (const fp of false_positives) assert.ok(review.falsePositives.has(fp) && suppressions[fp]);
  assert.equal(summary.total, 8000);
  assert.equal(summary.reachTotal, 7200);
  assert.equal(summary.crossRootCount, expected.cross_repo.length);
  assert.equal(summary.reachReviewCount, expected.needs_review.length);
  sameRows(hits, expectedSearch, 'exact ID');
  for (const [i, name] of filters.entries()) {
    if (name in summary.evidenceCounts) assert.equal(summary.evidenceCounts[name], expected[name].length);
    sameRows(actual[i], expected[name], name);
    totals.overlappingFilters[name] += actual[i].length;
  }
  // Include both the deepest example (report 0) and the last report.
  if (report % 100 === 0 || report === reports - 1) {
    const matches = filterFindings(findings, review.suppressions, { ...all, search: 'condition-a-' + report });
    sameRows(matches, findings.filter((_, i) => i % 100 >= 20 && [1, 6].includes((i + report) % 10)), 'tail label');
    totals.textSearches++;
  }
  totals.queued += summary.total;
  totals.dismissed += review.counts.dismissed;
  totals.falsePositives += review.flaggedCount;
  totals.pending += review.counts.pending;
  return elapsed;
}

// Give each worker a disjoint range. Only counters and one timing per report
// survive a batch. Findings and indexes stay local to a single worker.
function run({ first, end, reports }) {
  const totals = counters();
  const times = [];
  for (let report = first; report < end; report++) {
    try {
      times.push(checkReport(report, reports, totals));
    } catch (err) {
      throw new Error('Report ' + report + ': ' + err.message);
    }
    if (times.length % 100 === 0) parentPort?.postMessage({ progress: times.length });
  }
  return { totals, times };
}

async function main() {
  const flags = ['ten-million', 'hundred-million', 'billion'];
  const { values } = parseArgs({ options: Object.fromEntries(flags.map(k => [k, { type: 'boolean' }])) });
  const chosen = flags.filter(k => values[k]);
  if (chosen.length > 1) throw Object.assign(new Error('Choose only one report size'), { code: 'ERR_PARSE_ARGS_CONFLICT' });
  const reports = [1, 1000, 10_000, 100_000][1 + flags.indexOf(chosen[0])];
  const workers = reports < 10_000 ? 1 : Math.min(6, availableParallelism());
  const start = performance.now();
  const pool = [];
  const progress = Array(workers).fill(0);
  let milestone = 0;
  function update(i, count) {
    progress[i] = count;
    const completed = progress.reduce((a, b) => a + b, 0);
    if (Math.floor(completed * 20 / reports) <= milestone) return;
    milestone = Math.floor(completed * 20 / reports);
    console.error('Checked', completed * size, 'of', reports * size, 'rows in', Math.round(performance.now() - start), 'ms');
  }
  const shard = i => {
    const first = Math.floor(i * reports / workers);
    const end = Math.floor((i + 1) * reports / workers);
    if (workers === 1) return run({ first, end, reports });
    return new Promise((resolve, reject) => {
      const w = new Worker(new URL(import.meta.url), { workerData: { first, end, reports } });
      pool.push(w);
      w.on('message', msg => {
        if (msg.progress) return update(i, msg.progress);
        update(i, msg.times.length);
        resolve(msg);
      });
      w.on('error', reject);
      w.on('exit', code => reject(new Error('Worker exited without results, code ' + code)));
    });
  };
  const totals = counters();
  const times = [];
  try {
    const results = await Promise.all(Array.from({ length: workers }, (_, i) => shard(i)));
    for (const result of results) {
      for (const t of result.times) times.push(t);
      for (const k of ['queued', 'dismissed', 'pending', 'falsePositives', 'textSearches']) totals[k] += result.totals[k];
      for (const k of filters) totals.overlappingFilters[k] += result.totals.overlappingFilters[k];
    }
  } finally {
    await Promise.all(pool.map(w => w.terminate()));
  }
  assert.equal(times.length, reports);
  assert.equal(totals.queued + totals.dismissed + totals.pending, reports * size);
  assert.equal(totals.falsePositives, reports * 500);
  const elapsedMs = Math.round(performance.now() - start);
  times.sort((a, b) => a - b);
  return {
    ...metadata, status: 'passed', ok: true, reports, size, total: reports * size, workers, ...totals, elapsedMs,
    reviewRowsVerified: totals.pending + totals.dismissed + totals.falsePositives,
    perReportP50ms: +times[Math.floor(reports * .5)].toFixed(2),
    perReportP95ms: +times[Math.floor(reports * .95)].toFixed(2),
    peakRssMiB: Math.round(process.resourceUsage().maxRSS / 1024),
  };
}

if (isMainThread) {
  try {
    console.log(JSON.stringify(await main()));
  } catch (err) {
    const invalid = err.code?.startsWith('ERR_PARSE_ARGS');
    console.log(JSON.stringify({ ...metadata, status: invalid ? 'invalid' : 'failed', ok: false, error: err.message }));
    process.exitCode = invalid ? 2 : 1;
  }
} else {
  parentPort.postMessage(run(workerData));
}
