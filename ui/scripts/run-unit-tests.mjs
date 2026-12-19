// Batched Node unit-test runner for ui/unit/**/*.test.ts.
//
// Plain `node --test 'unit/**/*.test.ts'` spawns one Node.js process per file
// (~750 processes, parsing 8.7 MB typescript.js hundreds of times). Running the
// pure files in a small pool of `--test-isolation=none` workers shares the V8
// module/transpilation cache across each batch while keeping global-mutating
// files in isolated processes.
//
// Passing explicit arguments forwards directly to `node --test <args>` so
// `npm run test:unit -- unit/foo.test.ts` continues to work unchanged.

import { spawn } from 'node:child_process';
import { readdirSync, readFileSync } from 'node:fs';
import { availableParallelism } from 'node:os';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';

const UI_ROOT = fileURLToPath(new URL('..', import.meta.url));
const EXTRA_ARGS = process.argv.slice(2);

/** Files that mutate shared globals / module singletons and need per-file
 *  process isolation. Any file referencing `globalThis`, reassigning
 *  `Date.now`, or touching `process.env` is also isolated automatically below. */
const ISOLATED_FILES = new Set([
  'unit/relClock.test.ts',
  'unit/ideRustClippySetting.test.ts',
  'unit/k8sWorkspaceKeys.test.ts',
  'unit/mdSingleParse.test.ts',
  'unit/cm-langs-go-fold.test.ts',
]);

/** Wall-clock performance / budget tests: run sequentially AFTER the parallel
 *  batches finish so CPU contention on 4-core CI runners never causes false
 *  budget misses (adds <1 s total). */
const PERF_FILES = new Set([
  'unit/cm-lang-perf.test.ts',
  'unit/shellPerf.test.ts',
  'unit/k8sResourcesPerf.test.ts',
  'unit/gitRefBudget.test.ts',
  'unit/dbResultBudget.test.ts',
  'unit/ciLogRowsPerf.test.ts',
  'unit/perfIter1Bench.test.ts',
  'unit/perfIter2Bench.test.ts',
  'unit/perfIter3Bench.test.ts',
  'unit/perfIter4Bench.test.ts',
]);

const AUTO_ISOLATE_RE = /\bglobalThis\b|\bDate\.now\s*=|\bprocess\.env\b/;

/** Timer/fixture-heavy files run in their own concurrent slots so they overlap
 *  with the batched workers instead of extending a single worker's tail. */
const DEDICATED_FILES = new Set([
  'unit/uiCommandsIde.test.ts',
  'unit/apiClientOwnership.test.ts',
]);

function needsIsolation(relFile) {
  if (ISOLATED_FILES.has(relFile)) return true;
  const src = readFileSync(join(UI_ROOT, relFile), 'utf8');
  return AUTO_ISOLATE_RE.test(src);
}

function discoverTests(relDir) {
  const absDir = join(UI_ROOT, relDir);
  const out = [];
  for (const entry of readdirSync(absDir, { withFileTypes: true })) {
    const rel = `${relDir}/${entry.name}`;
    if (entry.isDirectory()) {
      out.push(...discoverTests(rel));
    } else if (entry.name.endsWith('.test.ts')) {
      out.push(rel);
    }
  }
  return out;
}

function parseSummary(stdout) {
  const counts = { tests: 0, suites: 0, pass: 0, fail: 0, cancelled: 0, skipped: 0, todo: 0 };
  let foundTests = false;
  for (const line of stdout.split('\n')) {
    const m = /^ℹ (tests|suites|pass|fail|cancelled|skipped|todo) (\d+)\r?$/.exec(line);
    if (!m) continue;
    counts[m[1]] = Number(m[2]);
    if (m[1] === 'tests') foundTests = true;
  }
  return { ...counts, parsed: foundTests };
}

function extractFailureOutput(stdout) {
  const lines = stdout.split('\n');
  const failSection = lines.findIndex((l) => l.startsWith('✖ failing tests:'));
  if (failSection !== -1) return lines.slice(failSection).join('\n').trim();
  const matching = lines.filter((l) => l.includes('✖') || l.includes('Error') || l.includes('AssertionError'));
  return (matching.length > 0 ? matching : lines.slice(-60)).join('\n').trim();
}

function runWorker(label, args) {
  return new Promise((resolve) => {
    const started = performance.now();
    const child = spawn(process.execPath, ['--test', '--test-reporter=spec', ...args], {
      cwd: UI_ROOT,
      stdio: ['ignore', 'pipe', 'pipe'],
    });
    const stdoutChunks = [];
    const stderrChunks = [];
    child.stdout.on('data', (chunk) => stdoutChunks.push(chunk));
    child.stderr.on('data', (chunk) => stderrChunks.push(chunk));
    child.on('error', (err) => {
      resolve({
        label,
        code: 1,
        signal: null,
        stdout: '',
        stderr: String(err),
        summary: { tests: 0, suites: 0, pass: 0, fail: 1, cancelled: 0, skipped: 0, todo: 0, parsed: false },
        durationMs: performance.now() - started,
      });
    });
    child.on('close', (code, signal) => {
      const stdout = Buffer.concat(stdoutChunks).toString('utf8');
      const stderr = Buffer.concat(stderrChunks).toString('utf8');
      resolve({
        label,
        code: code ?? 1,
        signal,
        stdout,
        stderr,
        summary: parseSummary(stdout),
        durationMs: performance.now() - started,
      });
    });
  });
}

/** Critical startup, auth, routing, shell, workspace & E2E-gate unit suites
 *  run by fast PR/main CI (`--critical`). Full unit coverage stays in
 *  `npm run test:unit` (default) and `ci-full.yml`. */
const CRITICAL_UNIT_RE =
  /^unit\/(?:auth|boot|builtinPlugins|deepLink|e2e|events|nav|perfGuards|router|shell|sidebar|storage|workspace)/i;

async function runAll({ critical = false } = {}) {
  const started = performance.now();
  const discovered = discoverTests('unit').sort();
  const allFiles = critical
    ? discovered.filter((f) => CRITICAL_UNIT_RE.test(f) && !PERF_FILES.has(f))
    : discovered;
  const isolated = [];
  const dedicated = [];
  const perf = [];
  const pure = [];

  for (const file of allFiles) {
    if (PERF_FILES.has(file)) perf.push(file);
    else if (needsIsolation(file)) isolated.push(file);
    else if (DEDICATED_FILES.has(file)) dedicated.push(file);
    else pure.push(file);
  }

  const maxWorkers = Number(process.env.OTTO_UNIT_WORKERS) || availableParallelism();
  const workerCount = Math.max(1, Math.min(maxWorkers, 6, pure.length || 1));
  const batches = Array.from({ length: workerCount }, () => []);
  pure.forEach((file, idx) => batches[idx % workerCount].push(file));

  const jobs = [];
  batches.forEach((batch, idx) => {
    if (batch.length > 0) {
      jobs.push(runWorker(`batch-${idx + 1} (${batch.length} files)`, ['--test-isolation=none', ...batch]));
    }
  });
  for (const file of dedicated) {
    jobs.push(runWorker(file, ['--test-isolation=none', file]));
  }
  if (isolated.length > 0) {
    const conc = Math.max(1, Math.min(isolated.length, Math.max(1, Math.floor(workerCount / 2))));
    jobs.push(runWorker(`isolated (${isolated.length} files)`, [`--test-concurrency=${conc}`, ...isolated]));
  }

  const results = await Promise.all(jobs);
  // Run wall-clock perf tests alone after parallel batches finish so they get
  // uncontended CPU even on 4-core CI runners.
  if (perf.length > 0) {
    results.push(await runWorker(`perf (${perf.length} files)`, ['--test-concurrency=1', ...perf]));
  }
  const totals = { tests: 0, suites: 0, pass: 0, fail: 0, cancelled: 0, skipped: 0, todo: 0 };
  let ok = true;

  for (const r of results) {
    totals.tests += r.summary.tests;
    totals.suites += r.summary.suites;
    totals.pass += r.summary.pass;
    totals.fail += r.summary.fail;
    totals.cancelled += r.summary.cancelled;
    totals.skipped += r.summary.skipped;
    totals.todo += r.summary.todo;

    const workerFailed =
      r.code !== 0 ||
      r.signal !== null ||
      !r.summary.parsed ||
      r.summary.fail > 0 ||
      r.summary.cancelled > 0;
    if (workerFailed) {
      ok = false;
      console.error(`\n✖ ${r.label} failed (exit=${r.code}${r.signal ? `, signal=${r.signal}` : ''})`);
      const detail = extractFailureOutput(r.stdout);
      if (detail) console.error(detail);
      if (r.stderr.trim()) console.error(r.stderr.trim());
    }
  }

  if (totals.tests === 0) {
    ok = false;
    console.error('✖ No unit tests were executed.');
  }

  const durationMs = performance.now() - started;
  console.log(`ℹ tests ${totals.tests}`);
  console.log(`ℹ suites ${totals.suites}`);
  console.log(`ℹ pass ${totals.pass}`);
  console.log(`ℹ fail ${totals.fail}`);
  console.log(`ℹ cancelled ${totals.cancelled}`);
  console.log(`ℹ skipped ${totals.skipped}`);
  console.log(`ℹ todo ${totals.todo}`);
  console.log(
    `ℹ files ${allFiles.length} (${batches.filter((b) => b.length > 0).length} batches` +
      (dedicated.length ? ` + ${dedicated.length} dedicated` : '') +
      (isolated.length ? ` + ${isolated.length} isolated` : '') +
      ')',
  );
  console.log(`ℹ duration_ms ${durationMs.toFixed(2)}`);

  process.exit(ok ? 0 : 1);
}

if (EXTRA_ARGS.length === 1 && EXTRA_ARGS[0] === '--critical') {
  await runAll({ critical: true });
} else if (EXTRA_ARGS.length > 0) {
  const child = spawn(process.execPath, ['--test', ...EXTRA_ARGS], {
    cwd: UI_ROOT,
    stdio: 'inherit',
  });
  child.on('exit', (code, signal) => {
    process.exit(signal ? 1 : (code ?? 1));
  });
} else {
  await runAll();
}
