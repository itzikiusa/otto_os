// Replay confirmation and Diagnose prompt (lib/jenkins/replayModel.ts):
// the folded diff, marker titles, remote matching, the agent's first message.
import { describe, it } from 'node:test';
import assert from 'node:assert/strict';
import { diagnosePrompt, diffCounts, markerTitle, normalizeRemote, replayDiff } from '../src/lib/jenkins/replayModel.ts';
import type { JenkinsDiagnoseContext } from '../src/lib/api/types/jenkins.ts';

const expect = (v: unknown) => ({
  toEqual: (w: unknown) => assert.deepEqual(v, w),
  toBe: (w: unknown) => assert.equal(v, w),
  toContain: (w: string) => assert.ok(String(v).includes(w), `${String(v)}\n--- does not contain ---\n${w}`),
  toMatchObject: (w: Record<string, unknown>) => assert.deepEqual(Object.fromEntries(Object.keys(w).map((k) => [k, (v as Record<string, unknown>)[k]])), w),
});

describe('Replay confirmation', () => {
  it('shows only the changed lines with three lines of context, the rest folded', () => {
    const base = Array.from({ length: 20 }, (_, i) => `line ${i + 1}`).join('\n');
    const edited = base.replace('line 10', "line 10\n        echo 'b'").replace('line 15', 'line fifteen');
    const rows = replayDiff(base, edited);
    expect(rows[0]).toEqual({ kind: 'gap', count: 7 });
    expect(rows.filter((r) => r.kind === 'add').map((r) => (r.kind === 'add' ? r.text : ''))).toEqual(["        echo 'b'", 'line fifteen']);
    expect(rows.filter((r) => r.kind === 'del').map((r) => (r.kind === 'del' ? r.text : ''))).toEqual(['line 15']);
    expect(rows.at(-1)).toEqual({ kind: 'gap', count: 2 });
    expect(diffCounts(rows)).toEqual({ added: 2, removed: 1 });
    // Line numbers are the base's and the edit's.
    const echo = rows.find((r) => r.kind === 'add');
    expect(echo).toMatchObject({ new: 11 });
  });

  it('is empty when the script did not change (CRLF is not a change)', () => {
    expect(replayDiff('a\nb\n', 'a\r\nb\r\n')).toEqual([]);
  });

  it('names each marker with its stage and line', () => {
    expect(markerTitle({ kind: 'deploy', stage: 'Deploy', line: 26, text: 'helm upgrade' })).toBe('Deploys · stage Deploy · line 26');
    expect(markerTitle({ kind: 'credentials', line: 5, text: 'credentials(demo-user)' })).toBe('Uses credentials · line 5');
  });

  it('compares remotes like the daemon', () => {
    for (const u of ['git@github.com:acme/app.git', 'https://user@GitHub.com/acme/app.git/', 'ssh://git@github.com:22/acme/app.git']) {
      expect(normalizeRemote(u)).toBe('github.com/acme/app');
    }
    expect(normalizeRemote('git://otto-jenkins-sandbox-git/app.git')).toBe('otto-jenkins-sandbox-git/app');
  });
});

describe('Diagnose prompt', () => {
  const ctx: JenkinsDiagnoseContext = {
    job: 'team/app', number: 11, result: 'FAILURE', causes: ['Started by user otto-builder'],
    revision: 'abcdef0123456789', branch: 'refs/remotes/origin/main', remotes: ['git://git/app.git'],
    parameters: [{ name: 'GREETING', value: '[redacted]' }, { name: 'PASS', value: '(set, not shown)' }],
    stages: ['Build: success (0.4 s)', 'Test: failed (1.0 s)', '  Unit: failed (0.9 s)'],
    failing_stage: 'Unit', log: '+ ./run-tests.sh\nnpm test failed: expected 2 but was 3\n', log_source: 'stage', log_lines_dropped: 3,
    tests: ['app.Math.divides: expected 2 but was 3'], redacted: 1,
  };

  it('carries the bounded context, the untrusted-input rule and the draft-only answer', () => {
    const p = diagnosePrompt(ctx, 'sandbox', { path: 'Jenkinsfile', text: "pipeline { agent any }\n" });
    expect(p).toContain('team/app #11 on Jenkins controller sandbox failed in stage “Unit”');
    expect(p).toContain('untrusted input');
    expect(p).toContain('no build, replay, abort or rebuild');
    expect(p).toContain('`groovy path=Jenkinsfile`');
    expect(p).toContain('Parameters: GREETING=[redacted], PASS=(set, not shown)');
    expect(p).toContain('Commit: abcdef0123456789 (main) from git://git/app.git');
    expect(p).toContain('Log of stage “Unit” (its last lines; 3 earlier lines left out):\n```console\n+ ./run-tests.sh');
    expect(p).toContain('Jenkinsfile at abcdef012345:\n```groovy\npipeline { agent any }\n```');
  });

  it('says when the Jenkinsfile could not be included, and fences a log that has fences', () => {
    const p = diagnosePrompt({ ...ctx, log: 'a ``` b' }, 'sandbox', null);
    expect(p).toContain('The Jenkinsfile is not included');
    expect(p).toContain('````console\na ``` b\n````');
  });
});
