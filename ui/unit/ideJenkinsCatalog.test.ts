// The Jenkinsfile server's step catalogue in the IDE (design jenkins-devops.md §4 layer 1): which
// controller's catalogue the server is pointed at, and how the status item names it.
import assert from 'node:assert/strict';
import { test } from 'node:test';
import { jenkinsLspSettings, onJenkinsLspSettings, setJenkinsLspController } from '../src/lib/components/cm-ide-lsp-jenkins.ts';
import { catalogAge, catalogLine, jenkinsChip } from '../src/modules/ide/jenkins/ideJenkinsModel.ts';
import type { JenkinsController } from '../src/lib/api/types.ts';

const ctl = { id: 'c1', name: 'sandbox', url: 'http://127.0.0.1:18080/', username: 'u', has_token: true, environment: 'dev', allow_private: true, created_at: '', updated_at: '' } as JenkinsController;

test('every live Jenkinsfile client hears which controller to read, null = the baseline', () => {
  const seen: unknown[] = [];
  const off = onJenkinsLspSettings(() => seen.push(jenkinsLspSettings()));
  setJenkinsLspController('c1');
  setJenkinsLspController('c1'); // a refresh of the same controller is sent again
  setJenkinsLspController(null);
  off();
  setJenkinsLspController('c2');
  assert.deepEqual(seen, [{ jenkins: { controller: 'c1' } }, { jenkins: { controller: 'c1' } }, { jenkins: { controller: null } }]);
  assert.deepEqual(jenkinsLspSettings(), { jenkins: { controller: 'c2' } });
});

test('the catalogue line names its source and age', () => {
  const now = 1_800_000_000_000;
  assert.equal(catalogAge(30_000), 'just now');
  assert.equal(catalogAge(12 * 60_000), '12 min old');
  assert.equal(catalogAge(2 * 3600_000 + 5), '2 h old');
  assert.equal(catalogAge(3 * 86_400_000), '3 days old');
  assert.equal(
    catalogLine({ source: 'controller', jenkins_version: '2.580.3', steps: 62, fetched_at: now - 9 * 86_400_000, checked_at: now - 2 * 3600_000, changed: false }, 'sandbox', now),
    'Catalogue: sandbox’s, 62 steps, 2 h old',
  );
  assert.equal(
    catalogLine({ source: 'baseline', jenkins_version: '2.580.3', steps: 62, changed: false, error: 'Jenkins is unreachable.' }, 'sandbox', now),
    'Catalogue: Otto’s bundled baseline (Jenkins 2.580.3) (couldn’t ask sandbox: Jenkins is unreachable.)',
  );
  assert.equal(catalogLine(null, 'sandbox', now), 'Catalogue: Otto’s bundled baseline until the controller’s is cached');
  const chip = jenkinsChip({ path: '/r/Jenkinsfile', controllers: [ctl], listError: null, controller: ctl, lint: { kind: 'ok' }, catalog: 'Catalogue: sandbox’s, 62 steps, 2 h old' });
  assert.equal(chip.label, 'Jenkins: sandbox');
  assert.equal(chip.title, 'Valid on sandbox (Declarative linter, last save)\nCatalogue: sandbox’s, 62 steps, 2 h old');
  const none = jenkinsChip({ path: '/r/Jenkinsfile', controllers: [], listError: null, controller: null, lint: undefined, catalog: 'x' });
  assert.ok(!none.title.includes('Catalogue'), 'no controller: no catalogue line');
});
