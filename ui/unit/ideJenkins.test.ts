// Jenkins in the IDE (design jenkins-devops.md layer 1): which files are pipelines and get the
// Jenkinsfile language server, which controller validates them, the linter's errors as
// Problems, and the status strip's "Jenkins: <controller> ▾" text.
import assert from 'node:assert/strict';
import { test } from 'node:test';
import { lspLanguageIdFor } from '../src/lib/components/cm-ide-keymap.ts';
import { normalizeIdeLspLanguage, shouldAttachIdeLsp } from '../src/lib/components/cm-ide-lsp-completion.ts';
import { langKeyFor } from '../src/lib/components/langForPath.ts';
import { ideLanguageLabel, ideLspLangFor, ideLspServerName } from '../src/modules/ide/editor/ideStatusModel.ts';
import {
  boundController, isDeclarativeText, isJenkinsfilePath, isJenkinsProjectFile, jenkinsChip, JENKINS_CONTROLLER_ENV,
  lintDiagnostics, withControllerChoice,
} from '../src/modules/ide/jenkins/ideJenkinsModel.ts';
import type { JenkinsController } from '../src/lib/api/types.ts';

const ctl = (id: string, name: string): JenkinsController =>
  ({ id, name, url: 'http://127.0.0.1:18080/', username: 'u', has_token: true, environment: 'dev', allow_private: true, created_at: '', updated_at: '' }) as JenkinsController;

test('Jenkinsfiles and Groovy files get Groovy colouring and the Jenkinsfile server; Gradle does not', () => {
  for (const p of ['/r/Jenkinsfile', '/r/ci/deploy.jenkinsfile', '/lib/vars/deployApp.groovy', '/lib/src/com/acme/Utils.groovy']) {
    assert.equal(langKeyFor(p), 'groovy', p);
    const id = lspLanguageIdFor(p, true);
    assert.equal(id, 'jenkinsfile', p);
    assert.equal(normalizeIdeLspLanguage(id), 'jenkinsfile');
    assert.ok(shouldAttachIdeLsp(p, id, '/r'), p);
  }
  assert.equal(lspLanguageIdFor('/r/build.gradle', true, 'groovy'), 'groovy');
  assert.equal(normalizeIdeLspLanguage('groovy'), null, 'a Gradle script keeps no server');
  assert.equal(ideLspLangFor('/r/Jenkinsfile', 'jenkinsfile'), 'jenkinsfile');
  assert.equal(ideLspLangFor('/lib/vars/x.groovy', 'groovy'), 'jenkinsfile');
  assert.equal(ideLspLangFor('/r/build.gradle', 'groovy'), null);
  assert.equal(ideLspServerName('jenkinsfile'), 'Jenkinsfile server');
  assert.equal(ideLanguageLabel('/r/Jenkinsfile', 'jenkinsfile'), 'Jenkinsfile');
});

test('pipelines, library files and Declarative text', () => {
  assert.ok(isJenkinsfilePath('/r/Jenkinsfile') && isJenkinsfilePath('/r/a.Jenkinsfile'));
  assert.ok(!isJenkinsfilePath('/r/vars/x.groovy') && !isJenkinsfilePath('/r/Jenkinsfile.md'));
  assert.ok(isJenkinsProjectFile('/r/vars/x.groovy') && isJenkinsProjectFile('/r/src/a/b/C.groovy'));
  assert.ok(!isJenkinsProjectFile('/r/test/Spec.groovy') && !isJenkinsProjectFile('/r/build.gradle'));
  assert.ok(isDeclarativeText("@Library('x') _\n\npipeline {\n  agent any\n}\n"));
  assert.ok(isDeclarativeText('pipeline{\n}'));
  assert.ok(!isDeclarativeText("node {\n  stage('a') { sh 'x' }\n}\n"));
  assert.ok(!isDeclarativeText('// pipeline {\nnode {}\n'));
});

test('the project controller: its saved choice while it exists, else the only one', () => {
  const a = ctl('a', 'sandbox'), b = ctl('b', 'prod-ci');
  const saved = [{ key: JENKINS_CONTROLLER_ENV, value: 'b', secret: false }];
  assert.equal(boundController(saved, [a, b])?.id, 'b');
  assert.equal(boundController([], [a, b]), null, 'several and no choice: none');
  assert.equal(boundController([], [a])?.id, 'a');
  assert.equal(boundController([{ key: JENKINS_CONTROLLER_ENV, value: 'gone', secret: false }], [a])?.id, 'a');
  assert.equal(boundController(saved, []), null);
  const vars = withControllerChoice([{ key: 'FOO', value: '1', secret: false }, ...saved], 'a');
  assert.deepEqual(vars, [{ key: 'FOO', value: '1', secret: false }, { key: JENKINS_CONTROLLER_ENV, value: 'a', secret: false }]);
});

test("the linter's errors become Problems on their lines", () => {
  assert.deepEqual(lintDiagnostics('/r/Jenkinsfile', { ok: true, errors: [] }), []);
  const got = lintDiagnostics('/r/Jenkinsfile', { ok: false, errors: [
    { message: 'Unknown stage section "step". Starting with version 0.5, steps in a stage must be in a ‘steps’ block. @ line 4, column 9.', line: 4, column: 9 },
    { message: "Jenkinsfile content 'node {}' did not contain the 'pipeline' step" },
  ] });
  assert.deepEqual(got.map((d) => [d.line, d.column, d.severity, d.source]), [[4, 9, 'error', 'Jenkins'], [1, 1, 'error', 'Jenkins']]);
  assert.ok(got[0].message.endsWith('block.'), got[0].message);
  assert.equal(lintDiagnostics('/r/J', { ok: false, errors: [] }).length, 1, 'a failure without errors still shows');
});

test('the status item says which controller validates and what it found', () => {
  const c = ctl('a', 'sandbox');
  const base = { path: '/r/Jenkinsfile', controllers: [c], listError: null, controller: c, lint: undefined };
  assert.equal(jenkinsChip(base).label, 'Jenkins: sandbox');
  assert.equal(jenkinsChip({ ...base, lint: { kind: 'ok' } }).tone, 'ok');
  const bad = jenkinsChip({ ...base, lint: { kind: 'errors', count: 2 } });
  assert.deepEqual([bad.label, bad.tone], ['Jenkins: sandbox · 2 errors', 'bad']);
  const scripted = jenkinsChip({ ...base, lint: { kind: 'scripted' } });
  assert.equal(scripted.label, 'Jenkins: sandbox · local checks only');
  assert.match(scripted.title, /Scripted Pipeline.*Declarative pipelines only/);
  const failed = jenkinsChip({ ...base, lint: { kind: 'failed', message: 'otto-reader is missing the Overall/Read permission' } });
  assert.deepEqual([failed.label, failed.title], ['Jenkins: sandbox · can’t validate', 'otto-reader is missing the Overall/Read permission']);
  assert.equal(jenkinsChip({ ...base, controllers: [], controller: null }).label, 'Jenkins: no controller');
  assert.equal(jenkinsChip({ ...base, controllers: [c, ctl('b', 'x')], controller: null }).label, 'Jenkins: choose controller');
  assert.equal(jenkinsChip({ ...base, controllers: [], controller: null, listError: 'forbidden' }).label, 'Jenkins: no access');
  assert.equal(jenkinsChip({ ...base, path: '/r/vars/x.groovy', lint: { kind: 'errors', count: 3 } }).label, 'Jenkins: sandbox', 'a library file is not linted');
  // Only root gets the Jenkinsfile server: a teammate is told why there are no rules or completion.
  assert.match(jenkinsChip({ ...base, root: false }).title, /runs for root Otto users only/);
  assert.doesNotMatch(jenkinsChip({ ...base, root: true }).title, /root/);
});
