// Isolated acceptance only. Generate saved count fixtures, then exercise
// the same CLI an installation uses. Never fetch, scan, or log the inputs.
import { spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { mkdirSync, readFileSync, renameSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';

const checker = fileURLToPath(new URL('../../../ui/scripts/security-review-status.mjs', import.meta.url));
const digest = data => createHash('sha256').update(data).digest('hex');
const read = file => JSON.parse(readFileSync(file, 'utf8'));
const json = value => JSON.stringify(value) + '\n';
const outcomes = ['passed', 'policy_failed', 'incomplete', 'invalid_input', 'timed_out', 'cancelled', 'worker_unavailable'];
const origin = 'https://otto.example.invalid';
const validBase = base => base === origin || (typeof base === 'string' &&
  /^http:\/\/127\.0\.0\.1:\d{1,5}$/.test(base) && new URL(base).origin === base);
const identifier = value => typeof value === 'string' && /^[A-Za-z0-9_-]{1,128}$/.test(value);
const scenarios = ['pass', 'policy', 'incomplete', 'invalid', 'stale', 'retry', 'unavailable', 'timeout', 'cancel'];
const [command, build, scenario, argument] = process.argv.slice(2);
const dir = 'saved-review-' + build;
const file = name => join(dir, name);
const save = (name, value) => writeFileSync(file(name), json(value), { flag: 'wx' });

// Private consistency check for the disposable workspace. Bind the exact six
// files to the worker's exit without repeating the time-sensitive comparison.
// This detects stale or mixed outputs, not deliberate changes to the receipt.
const outputs = ['result.json', 'index.html', 'summary.json'];
const inputs = ['expected.json', 'manifest.json', 'policy.json'];
const bytes = name => readFileSync(file(name));
function receipt(code, rendered) {
  return digest(json([build, scenario, code, ...rendered.map(digest), ...inputs.map(bytes).map(digest)]));
}

function prepare() {
  // Only the browser test supplies an input, from a disposable local Otto.
  const open = scenario === 'policy' ? 2 : scenario === 'incomplete' ? 0 : 1;
  const { base, project, scan, counts } = argument ? read(argument) : {
    base: origin, project: 'sample', scan: 'saved-' + build,
    counts: { total: open, open, in_progress: 0, not_relevant: 0, false_positives: 0,
      scope_changed: false, skipped_engines: 0, truncated: scenario === 'incomplete' },
  };
  if (!identifier(project) || !identifier(scan) || !validBase(base)) return 3;
  mkdirSync(dir);
  const policy = { version: 1, max_open: 1 };
  const configuration_sha256 = digest('fixture configuration 1');
  const scope = { file: 'aggregate.json', repository: project, roots: ['app'], revision: 'revision-' + build };
  const current = { build_id: build, run_id: scan };
  const finished_ms = Date.now() - (scenario === 'stale' ? 7200000 : 0);
  const expected = { version: 1, configuration_sha256, max_age_seconds: 3600, policy, current, projects: [scope] };
  const manifest = { version: 1, configuration_sha256, ...current, started_ms: finished_ms - 100,
    finished_ms, complete: true, projects: [{ ...scope, sha256: digest(json(counts)) }] };
  if (scenario === 'invalid') manifest.projects[0].revision = 'previous-revision';
  save('aggregate.json', counts);
  save('policy.json', policy);
  save('expected.json', expected);
  save('manifest.json', manifest);
  save('origin.json', base);
  return 0;
}

function replace(name, data) {
  writeFileSync(file(name + '.tmp'), data);
  renameSync(file(name + '.tmp'), file(name));
}

function finish(code, result = null) {
  // Publish only after the versioned checker verifies identity, completeness
  // and the exact artifact digest. A failed threshold still has a valid report.
  const expected = read(file('expected.json'));
  const base = read(file('origin.json'));
  const project = expected.projects[0].repository;
  const scan = expected.current.run_id;
  const valid = code < 2 && validBase(base) && identifier(project) && identifier(scan) &&
    result?.provenance?.mode === 'saved_counts' &&
    result.provenance.current?.run_sha256 === digest(scan) && expected.current.build_id === build;
  if (code < 2 && !valid) return 3;
  const report = valid ? base + '/api/v1/ide/projects/' + encodeURIComponent(project) +
    '/security/scans/' + encodeURIComponent(scan) + '/report?format=markdown' : null;
  const summary = { version: 1, mode: 'saved_counts', status: outcomes[code], exit: result ? code : null, report };
  const link = report ? '<a rel="noreferrer" href="' + report + '">Open the saved Otto report</a>' : '';
  const title = 'Saved review · ' + outcomes[code].replaceAll('_', ' ');
  const html = '<!doctype html><html lang="en"><meta charset="utf-8"><title>' + title +
    '</title><h1>' + title + '</h1>' + link + '</html>\n';
  // Atomically replace the last outcome. A cancellation can overtake a
  // successful child process before Jenkins observes its exit.
  const rendered = [json(result), html, json(summary)];
  const proof = receipt(code, rendered);
  outputs.forEach((name, i) => replace(name, rendered[i]));
  replace('receipt.json', json(proof));
  return code;
}

function run() {
  if (!/^\d{1,16}$/.test(build) || !scenarios.includes(scenario)) return 3;
  if (command === 'prepare') return prepare();
  if (command === 'cancel') return finish(5);
  if (command === 'verify') {
    if (!/^[0-6]$/.test(argument)) return 3;
    return read(file('receipt.json')) === receipt(Number(argument), outputs.map(bytes)) ? 0 : 3;
  }
  if (command !== 'check' || !['1', '2'].includes(argument)) return 3;
  if (scenario === 'unavailable' || (scenario === 'retry' && argument === '1')) {
    return argument === '1' ? 75 : finish(6);
  }
  const wait = scenario === 'timeout';
  const args = wait ? ['-e', 'setTimeout(() => {}, 60000)'] : [
    checker, '--expect', file('expected.json'), '--manifest', file('manifest.json'),
    '--policy', file('policy.json'), file('aggregate.json'),
  ];
  const child = spawnSync(process.execPath, args, { encoding: 'utf8', timeout: wait ? 100 : 15000, maxBuffer: 65536 });
  if (child.error?.code === 'ETIMEDOUT') return finish(4);
  if (child.error || child.signal || ![0, 1, 2, 3].includes(child.status)) return argument === '1' ? 75 : finish(6);
  const result = JSON.parse(child.stdout);
  if (outcomes[child.status] !== result.status) return 3;
  return finish(child.status, result);
}

try { process.exitCode = run(); }
catch { process.exitCode = 3; } // No filenames, parser messages, report content or stacks.
