import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';
import {
  addOutput, computerWord, folderText, groupedFingerprint, loadLine, parseLastCommands, plainOutput,
  rememberCommand, resultNames, runComputers, runEnded, runSeconds, runWord, SANDBOX_GUIDE, sandboxMayBeWhy, sentLine,
} from '../src/lib/remoteWork/model.ts';
import { looseProblems, settledMac, withoutProblem, type MacProblem } from '../src/lib/remoteWork/problems.ts';
import { configCommand } from '../src/lib/remoteWork/runCommand.ts';

const run = { state: 'running', exit_code: null, cancelling: false, reconnecting_since: null } as const;

test('a run that ended with another code than 0 is never called a success', () => {
  assert.deepEqual(runWord({ ...run, state: 'done', exit_code: 0 }), { label: 'Succeeded', tone: 'ok', live: false });
  for (const exit_code of [1, 137, null]) {
    const word = runWord({ ...run, state: 'done', exit_code });
    assert.equal(word.tone, 'bad');
    assert.match(word.label, /Failed/);
  }
  // Otto can't tell how it ended: neither good nor failed.
  assert.equal(runWord({ ...run, state: 'lost' }).tone, 'warn');
  assert.equal(runWord({ ...run, state: 'failed' }).tone, 'bad');
});

test('an open run says when it reconnects or is being cancelled; an ended one does not', () => {
  assert.equal(runWord({ ...run, reconnecting_since: '2026-12-26T10:00:00Z' }).label, 'Reconnecting');
  assert.equal(runWord({ ...run, cancelling: true, reconnecting_since: '2026-12-26T10:00:00Z' }).label, 'Canceling');
  assert.equal(runWord({ ...run, state: 'cancelled', cancelling: true }).label, 'Canceled');
  assert.equal(runEnded('collecting'), false);
  assert.equal(runEnded('lost'), true);
});

test('only a failed command that was refused something points at the sandbox', () => {
  const said = 'sandbox-exec: sandbox_apply: Operation not permitted\n';
  assert.equal(sandboxMayBeWhy({ state: 'done', exit_code: 1 }, said), true);
  assert.equal(sandboxMayBeWhy({ state: 'done', exit_code: 0 }, said), false);
  assert.equal(sandboxMayBeWhy({ state: 'running', exit_code: null }, said), false);
  assert.equal(sandboxMayBeWhy({ state: 'done', exit_code: 1 }, 'test totals ... FAILED'), false);
  // The link names words that are in that guide.
  const [, , guide, words] = SANDBOX_GUIDE.split('/');
  const text = readFileSync(new URL(`../src/modules/help/sections/${guide}.md`, import.meta.url), 'utf8');
  assert.ok(text.includes(decodeURIComponent(words)), words);
});

test('the harmless xcrun_db line gives no sandbox hint, on purpose, and hides no real refusal', () => {
  // Xcode's tools can print it whatever the command failed of, and go on.
  const cache = "git: error: couldn't create cache file '/var/folders/T/xcrun_db-4OSV' (errno=Operation not permitted)\n";
  assert.equal(sandboxMayBeWhy({ state: 'done', exit_code: 1 }, cache + 'fatal: no such ref\n'), false);
  assert.equal(sandboxMayBeWhy({ state: 'done', exit_code: 1 }, cache + 'touch: /etc/x: Operation not permitted\n'), true);
});

test('a folder on the disk says whose it is and what deleting it costs', () => {
  const f = { client_name: 'Laptop', repo_name: 'shop' };
  assert.match(folderText({ ...f, kind: 'repository' }).warning, /shop from Laptop and its build caches/);
  // The person's own project must never sound at risk, nor lost outputs safe.
  assert.match(folderText({ ...f, client_name: '', kind: 'snapshot' }).warning, /Your project is not touched/);
  assert.match(folderText({ ...f, repo_name: '', kind: 'runs' }).warning, /the rest is lost/);
  assert.equal(folderText({ client_name: '', repo_name: '', kind: 'runs' }).name, 'Outputs of a computer no longer in the list');
});

test('time runs until the end, and starts when the command does', () => {
  const t = Date.parse('2026-12-26T10:01:30Z');
  assert.equal(runSeconds({ started_at: null, finished_at: null }, t), null);
  assert.equal(runSeconds({ started_at: '2026-12-26T10:00:00Z', finished_at: null }, t), 90);
  assert.equal(runSeconds({ started_at: '2026-12-26T10:00:00Z', finished_at: '2026-12-26T10:00:20Z' }, t), 20);
});

test('the numbers of a computer and of a run', () => {
  const status = {
    name: 'Studio', os: 'macos', arch: 'aarch64', running: 1, queued: 2, max_jobs: 2, cpu_limit: 0,
    load: { cores: 12, load1: 3.14, memory_pressure: 'warn', ram_bytes: null, disk_free_bytes: 100 * 1024 ** 3 },
  };
  assert.equal(loadLine(status), '12 cores, load 3.1 · 1 of 2 running · 2 waiting · memory pressure warn · 100 GB free');
  assert.equal(
    loadLine({ ...status, running: 0, queued: 0, load: { ...status.load, load1: null, memory_pressure: 'normal', disk_free_bytes: null } }),
    '12 cores · nothing running');
  assert.equal(sentLine({ sent_files: 1204, transfer_bytes: 2048 }), '1,204 files · 2 KB sent');
  assert.equal(sentLine({ sent_files: 0, transfer_bytes: 0 }), '');
  assert.equal(computerWord({ state: 'identity_changed' }).tone, 'bad');
});

test('a Mac that may only be controlled is offered for no command, one that does not answer still is', () => {
  const mac = (id: string, max_jobs: number | null) => ({ id, status: max_jobs === null ? null : { max_jobs } });
  assert.deepEqual(runComputers([mac('control', 0), mac('works', 2), mac('asleep', null)]).map((c) => c.id), ['works', 'asleep']);
  assert.deepEqual(runComputers([mac('control', 0)]), []);
  const load = { cores: 12, load1: null, memory_pressure: null, ram_bytes: null, disk_free_bytes: null };
  assert.match(loadLine({ name: 'Studio', os: 'macos', arch: 'aarch64', running: 0, queued: 0, max_jobs: 0, cpu_limit: 0, load }), /^Runs no commands for this Mac\. Allow it there/);
});

test('result files by line or comma, once each', () => {
  assert.deepEqual(resultNames(' dist/app.zip, target/release/otto\n\ndist/app.zip '), ['dist/app.zip', 'target/release/otto']);
});

test('long output loses its start at a line, and progress bars their old text', () => {
  assert.equal(addOutput('one\ntwo\n', 'three\n', 10), 'three\n');
  assert.equal(addOutput('a'.repeat(5000), 'b'.repeat(5000), 6000).length, 6000);
  assert.equal(plainOutput('10%\r50%\r100%\n\x1b[31mdone\x1b[0m\r\n'), '100%\ndone\n');
});

test('only a plain command is taken over from a run configuration, quoted for the shell', () => {
  assert.equal(configCommand({ command: 'npm', args: ['run', 'build', '--', "it's here"] }), `npm run build -- 'it'\\''s here'`);
  assert.equal(configCommand({ command: null, args: ['x'] }), '');
  assert.equal(configCommand(null), '');
});

test('the last command is kept once per folder, and a broken store is an empty one', () => {
  const a = { folder: '/a', command: 'make', results: '' };
  const list = rememberCommand(rememberCommand([a], { folder: '/b', command: 'npm t', results: '' }), { ...a, command: 'make all' });
  assert.deepEqual(list.map((l) => l.command), ['make all', 'npm t']);
  assert.deepEqual(parseLastCommands('{'), []);
  assert.deepEqual(parseLastCommands('[{"folder":1}]'), []);
  assert.equal(groupedFingerprint('ab:12:cd:34:ef'), 'AB12 CD34 EF');
});

test('advice about a Mac stays until it is of no use, also when its row is gone', () => {
  const about = (name: string, asking: boolean): MacProblem => ({ name, title: `Couldn’t allow ${name}`, text: 'why', asking });
  const all = { q1: about('Laptop', true), k1: about('Laptop', false), k2: about('Mini', false) };
  const loose = (rows: string[], macs: string[]): string[] => looseProblems(all, rows, macs).map(([id]) => id);
  assert.deepEqual(loose(['q1', 'k1', 'k2'], ['k1', 'k2']), [], 'each is said in its row');
  assert.deepEqual(loose([], ['k1', 'k2']), ['q1', 'k1', 'k2'], 'the list is hidden, the request ended');
  assert.deepEqual(loose([], ['k2']), ['q1', 'k2'], 'k1 was removed, or has the right now');
  assert.deepEqual(Object.keys(withoutProblem(all, 'k1')), ['q1', 'k2']);
  assert.deepEqual(Object.keys(settledMac(all, 'Laptop')), ['k2'], 'an approved Mac may have asked under another id');
  assert.equal(Object.keys(all).length, 3);
});
