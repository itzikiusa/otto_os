// Offline Seatbelt integration. Only the temporary JS fixture and synthetic
// home below are used. Neither npm nor a local ccusage install is involved.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { mkdirSync, mkdtempSync, realpathSync, rmSync, symlinkSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';

test('comparison can read only supported transcript files and runtime inputs', { skip: process.platform !== 'darwin' }, (t) => {
  const root = realpathSync(mkdtempSync(join(tmpdir(), 'otto-compare-')));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  const home = join(root, 'home+.fixture');
  const pkg = join(root, 'package');
  const approved = [
    '.claude/projects/repo/session.jsonl',
    '.claude/projects/repo/session/subagents/agent.jsonl',
    '.codex/sessions/2026/12/01/rollout-a.jsonl',
  ];
  const denied = [
    '.claude/credentials.json', '.claude/projects/repo/session/tool-results/output.jsonl',
    '.claude/projects/repo/session/tool-results/.claude/projects/repo/a.jsonl',
    '.claude/projects/repo/session.json', '.codex/auth.json',
    '.codex/sessions/2026/12/01/arbitrary.jsonl', '.codex/sessions/rollout-a.jsonl', '.ssh/config',
  ];
  for (const path of [...approved, ...denied]) {
    mkdirSync(dirname(join(home, path)), { recursive: true });
    writeFileSync(join(home, path), 'fixture');
  }
  symlinkSync(join(home, '.ssh/config'), join(home, '.claude/projects/repo/link.jsonl'));
  denied.push('.claude/projects/repo/link.jsonl');
  mkdirSync(pkg);
  const fixture = join(pkg, 'fixture.cjs');
  writeFileSync(fixture, `
    const fs = require("node:fs"), assert = require("node:assert/strict");
    const path = p => process.env.HOME + "/" + p;
    assert.deepEqual(fs.readdirSync(path(".claude/projects")), ["repo"]);
    assert.deepEqual(fs.readdirSync(path(".codex/sessions/2026/12")), ["01"]);
    assert.throws(() => fs.readdirSync(path(".claude/projects/repo/session/tool-results")), { code: "EPERM" });
    for (const p of ${JSON.stringify(approved)}) {
      assert.equal(fs.readFileSync(path(p), "utf8"), "fixture");
      assert.throws(() => fs.appendFileSync(path(p), "x"), { code: "EPERM" });
    }
    for (const p of ${JSON.stringify(denied)}) assert.throws(() => fs.readFileSync(path(p)), { code: "EPERM" });
    console.log("checked");
  `);
  const node = realpathSync(process.execPath);
  const profile = fileURLToPath(new URL('../../crates/otto-usage/src/ccusage/compare.sb', import.meta.url));
  const run = spawnSync('/usr/bin/sandbox-exec', [
    '-D', 'NODE=' + node, '-D', 'PACKAGE=' + pkg, '-D', 'HOME=' + home, '-f', profile, node, fixture,
  ], { cwd: root, env: { HOME: home, OPENSSL_CONF: '/dev/null' }, encoding: 'utf8' });
  assert.equal(run.status, 0, run.stderr);
  assert.equal(run.stdout.trim(), 'checked');
});
