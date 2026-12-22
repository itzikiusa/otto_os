// The E2E teardown finds the detached holders of ITS daemon by socket directory.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { spawn, spawnSync } from 'node:child_process';
import { mkdirSync, mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { killHoldersFor, ptyHolderSocketDirs } from '../e2e/holders.ts';

test('the fallback directory hashes the data dir like the daemon does (FNV-1a 32)', () => {
  // "a" → e40c292c is the published FNV-1a test vector.
  assert.ok(ptyHolderSocketDirs('a').some((d) => d.endsWith('/otto-ptyh-e40c292c')));
});

const noLsof = spawnSync('lsof', ['-v']).error ? 'needs lsof' : false;
test('only the terminal holder listening for this data dir is stopped', { skip: noLsof }, async () => {
  const base = mkdtempSync(join(tmpdir(), 'oh-'));
  const start = async (name: string) => {
    const dir = ptyHolderSocketDirs(join(base, name)).find((d) => d.includes('/otto-ptyh-'))!;
    mkdirSync(dir, { recursive: true });
    const child = spawn(process.execPath, ['-e', `require('net').createServer().listen(${JSON.stringify(join(dir, 's.sock'))}, () => console.log('up'))`, 'pty-holder'], { stdio: ['ignore', 'pipe', 'inherit'] });
    await new Promise((r) => child.stdout.once('data', r));
    return { child, dir, gone: new Promise((r) => child.once('exit', r)) };
  };
  const [mine, other] = await Promise.all([start('mine'), start('other')]);
  try {
    assert.equal(killHoldersFor(join(base, 'mine')), 1);
    await mine.gone;
    assert.equal(other.child.exitCode ?? other.child.signalCode, null, 'another run keeps its terminals');
  } finally {
    other.child.kill('SIGKILL');
    for (const d of [mine.dir, other.dir, base]) rmSync(d, { recursive: true, force: true });
  }
});
