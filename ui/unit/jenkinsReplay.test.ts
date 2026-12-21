// Replay confirmation and Diagnose prompt (lib/jenkins/replayModel.ts):
// the folded diff, marker titles, remote matching, the agent's first message.
import { describe, it } from 'node:test';
import assert from 'node:assert/strict';
import {
  buildReplaySubmissionBody,
  captureAcceptedReplayPreview,
  changedLibraryScripts,
  changedLibraryScriptsForTarget,
  createReplayLibraryState,
  diagnosePrompt,
  diffCounts,
  markerTitle,
  normalizeRemote,
  replayDiff,
  replayTargetKey,
  resolveAcceptedReplaySubmission,
  seedLibraryBuffersForTarget,
  updateLibraryBufferForTarget,
} from '../src/lib/jenkins/replayModel.ts';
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

  it('wires changed shared-library scripts and deploy stage acknowledgements into replay submission', () => {
    const baseSources: [string, string][] = [
      ['deployService', "def call() {\n  sh 'echo dry-run'\n}\n"],
      ['notifySlack', "def call() {\n  echo 'done'\n}\n"],
    ];
    const editedMap = {
      deployService: "def call() {\n  sh 'helm upgrade --install shop ./chart -n prod'\n}\n",
      notifySlack: "def call() {\r\n  echo 'done'\r\n}\r\n",
    };
    const changed = changedLibraryScripts(baseSources, editedMap);
    expect(changed.length).toBe(1);
    expect(changed[0][0]).toBe('deployService');
    expect(changed[0][1]).toContain('helm upgrade');

    const body = buildReplaySubmissionBody({
      job: 'team/app',
      number: 42,
      script: 'pipeline { agent any }',
      confirmName: 'team/app',
      editedScripts: changed,
      acknowledgeDeployStages: ['Deploy', 'library:deployService'],
    });
    expect(body.edited_scripts).toEqual(changed);
    expect(body.acknowledge_deploy_stages).toEqual(['Deploy', 'library:deployService']);
    expect(body.confirm_name).toBe('team/app');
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

  it('OT-25.28: keys library buffers by controller/job/build and never leaks deployService across jobs', () => {
    const keyA = replayTargetKey('ctl-1', 'team/service-a', 10);
    const keyB = replayTargetKey('ctl-1', 'team/service-b', 20);
    const sourcesA: [string, string][] = [['deployService', 'def call() { sh "deploy-a" }']];
    const sourcesB: [string, string][] = [['deployService', 'def call() { sh "deploy-b" }']];

    // 1. Preview job A: seeds deployService with job A's body.
    let libState = createReplayLibraryState(keyA);
    libState = seedLibraryBuffersForTarget(libState, keyA, sourcesA);
    assert.equal(libState.buffers.deployService, 'def call() { sh "deploy-a" }');
    assert.deepEqual(changedLibraryScriptsForTarget(keyA, libState, sourcesA), []);

    // 2. Go Back and switch to job B (same library name `deployService`, different body):
    //    checking changedLibraryScriptsForTarget before seeding B returns [] (never leaks A's body!).
    assert.deepEqual(changedLibraryScriptsForTarget(keyB, libState, sourcesB), []);

    // 3. Preview B returns B's loaded_script_sources; seeding resets A's buffer cleanly.
    const reqBEdited = changedLibraryScriptsForTarget(keyB, libState, []);
    assert.deepEqual(reqBEdited, []);
    libState = seedLibraryBuffersForTarget(libState, keyB, sourcesB);
    assert.equal(libState.targetKey, keyB);
    assert.equal(libState.buffers.deployService, 'def call() { sh "deploy-b" }');
    assert.deepEqual(changedLibraryScriptsForTarget(keyB, libState, sourcesB), []);

    // 4. Capture accepted preview for B and verify submission sends NO unreviewed library script.
    const acceptedB = captureAcceptedReplayPreview({
      targetKey: keyB,
      script: 'pipeline { agent any }',
      editedScripts: reqBEdited,
    });
    const verifiedB = resolveAcceptedReplaySubmission(
      acceptedB,
      keyB,
      'pipeline { agent any }',
      changedLibraryScriptsForTarget(keyB, libState, sourcesB),
    );
    assert.ok(verifiedB);
    assert.deepEqual(verifiedB.editedScripts, []);
    const bodyB = buildReplaySubmissionBody({
      job: 'team/service-b',
      number: 20,
      script: verifiedB.script,
      confirmName: 'team/service-b',
      editedScripts: verifiedB.editedScripts,
      acknowledgeDeployStages: [],
    });
    assert.equal('edited_scripts' in bodyB, false);

    // 5. Editing deployService on B AFTER preview without re-previewing is blocked.
    libState = updateLibraryBufferForTarget(libState, keyB, 'deployService', 'def call() { sh "deploy-b-v2" }');
    assert.equal(
      resolveAcceptedReplaySubmission(
        acceptedB,
        keyB,
        'pipeline { agent any }',
        changedLibraryScriptsForTarget(keyB, libState, sourcesB),
      ),
      null,
    );

    // 6. Re-previewing B with the edit accepts and submits ONLY that reviewed B script.
    const editedB = changedLibraryScriptsForTarget(keyB, libState, sourcesB);
    assert.deepEqual(editedB, [['deployService', 'def call() { sh "deploy-b-v2" }']]);
    const reAcceptedB = captureAcceptedReplayPreview({
      targetKey: keyB,
      script: 'pipeline { agent any }',
      editedScripts: editedB,
    });
    const verifiedEditB = resolveAcceptedReplaySubmission(
      reAcceptedB,
      keyB,
      'pipeline { agent any }',
      editedB,
    );
    assert.ok(verifiedEditB);
    assert.deepEqual(verifiedEditB.editedScripts, [['deployService', 'def call() { sh "deploy-b-v2" }']]);
  });
});
