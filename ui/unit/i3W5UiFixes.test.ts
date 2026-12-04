import { describe, it } from 'node:test';
import assert from 'node:assert/strict';
import { componentFunctions } from './componentFunctions.ts';
import { deferred } from './sourceHarness.ts';

describe('ResourceDrawer selector chip splitting', () => {
  it('splits only on top-level commas so matchExpressions stay intact', () => {
    const mod = componentFunctions(
      new URL('../src/modules/kubernetes/ResourceDrawer.svelte', import.meta.url),
      ['splitSelectorTerms'],
      {},
    );
    assert.deepEqual(
      Array.from(mod.splitSelectorTerms('app=web,tier in (front,back),env notin (dev,qa),!canary')),
      ['app=web', 'tier in (front,back)', 'env notin (dev,qa)', '!canary'],
    );
    assert.deepEqual(Array.from(mod.splitSelectorTerms('app=api,env=prod')), ['app=api', 'env=prod']);
    assert.deepEqual(Array.from(mod.splitSelectorTerms('tier in (a, b, c)')), ['tier in (a, b, c)']);
  });
});

describe('AccountWizard session token clearing', () => {
  it('omits session_token when typing a secret without changing access_key_id or checking clear', () => {
    const state = componentFunctions(
      new URL('../src/modules/aws/AccountWizard.svelte', import.meta.url),
      ['body'],
      {
        name: 'Staging',
        mode: 'access_keys',
        region: 'us-east-1',
        environment: 'staging',
        color: '#22c55e',
        roleArn: '',
        endpointUrl: '',
        profile: '',
        accessKeyId: 'ASIAEXAMPLE',
        secret: 're-entered-secret',
        sessionToken: '',
        clearSessionToken: false,
        editing: true,
        init: { access_key_id: 'ASIAEXAMPLE' },
      },
    );
    // Re-entering a secret with unchanged access_key_id leaves session_token undefined
    // so the server can compare against the stored secret before clearing.
    const sameAkid = state.body();
    assert.equal(sameAkid.secret_access_key, 're-entered-secret');
    assert.equal('session_token' in sameAkid, false);

    // Explicitly checking clearSessionToken sends empty string.
    state.clearSessionToken = true;
    assert.equal(state.body().session_token, '');

    // Changing access_key_id also sends empty string.
    state.clearSessionToken = false;
    state.accessKeyId = 'AKIANEWKEY';
    assert.equal(state.body().session_token, '');
  });
});

describe('JenkinsConsole controller capture during build launch', () => {
  it('captures controller before await and refuses to follow on a newly selected controller', async () => {
    const startReq = deferred<{ queue_id: number }>();
    const startedOn: string[] = [];
    const queuePolledOn: string[] = [];
    const state = componentFunctions(
      new URL('../src/modules/ci/jenkins/JenkinsConsole.svelte', import.meta.url),
      ['confirmBuild', 'follow'],
      {
        mounted: true,
        ctrl: { id: 'ctrl-A', name: 'Alpha', environment: 'dev' },
        selected: 'team/app',
        jobView: { parameters: [] },
        paramsBusy: false,
        paramsError: '',
        paramsOpen: true,
        queued: null,
        popAnchor: null,
        queuePoller: null,
        jobLabel: (full: string) => full,
        isProdEnv: (env: string) => env === 'prod',
        isCtrl: (id: string) => () => state.mounted && state.ctrl.id === id,
        statusStore: { load: async () => {} },
        stopQueueFollow: () => {},
        startQueueFollow: (controllerId: string) => {
          queuePolledOn.push(controllerId);
          return { stop() {} };
        },
        confirmProd: async () => true,
        jenkinsApi: {
          startBuild: (controllerId: string) => {
            startedOn.push(controllerId);
            return startReq.promise;
          },
          queueItem: async (controllerId: string) => {
            queuePolledOn.push(controllerId);
            return { cancelled: true };
          },
        },
        toasts: { success: () => {}, info: () => {} },
        toastError: (msg: string, e: unknown) => {
          assert.fail(`unexpected toastError(${msg}): ${String(e)}`);
        },
        loadErrorText: (e: unknown) => String(e),
        loadStatus: async () => {},
        loadJobBuilds: async () => {},
        openBuild: async () => {},
        announce: () => {},
        hidden: () => false,
      },
    );

    const pending = state.confirmBuild({});
    // Wait a tick for confirmProd -> startBuild to launch on ctrl-A.
    await new Promise((r) => setTimeout(r, 0));
    assert.deepEqual(startedOn, ['ctrl-A']);

    // Switch to controller B (which also has job `team/app`) while POST is pending.
    state.ctrl = { id: 'ctrl-B', name: 'Beta', environment: 'dev' };
    startReq.resolve({ queue_id: 42 });
    await pending;

    assert.deepEqual(queuePolledOn, [], 'must not poll ctrl-A queue item against ctrl-B');
    assert.equal(state.paramsOpen, true, 'must not touch ctrl-B modal state');
  });
});
