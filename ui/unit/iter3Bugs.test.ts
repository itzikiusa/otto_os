import { test } from 'node:test';
import assert from 'node:assert/strict';
import { componentFunctions } from './componentFunctions.ts';
import { deferred, loadSource } from './sourceHarness.ts';
import { effectiveReadyVersionForReminder } from '../src/lib/updateReminder.ts';
import { triggerSkillDownload } from '../src/modules/skills-eval/runDetailHelpers.ts';

test('B3-UI-01: Providers.saveSkipPermissions fails closed on missing key, reverts !target, and guards re-entrancy', async () => {
  const puts: Array<Record<string, unknown>> = [];
  const askGate = deferred<boolean>();
  let askCount = 0;
  let refreshCount = 0;
  let putImpl: (body: Record<string, unknown>) => Promise<Record<string, unknown>> = async (b) => {
    puts.push(b);
    return {};
  };

  const ctx = componentFunctions(
    new URL('../src/modules/settings/Providers.svelte', import.meta.url),
    ['saveSkipPermissions'],
    {
      skipPermissions: false,
      savingSkip: false,
      confirmer: {
        ask: () => {
          askCount++;
          return askGate.promise;
        },
      },
      api: { put: (_url: string, body: Record<string, unknown>) => putImpl(body) },
      auth: { refreshMeta: async () => { refreshCount++; } },
      toasts: { success() {}, error() {} },
      settingsSaveErrorText: () => 'err',
      loadErrorText: () => 'err',
    },
  );

  // Turning bypass OFF with empty server response must stay false (never fail open to true).
  await ctx.saveSkipPermissions();
  assert.equal(ctx.skipPermissions, false);
  assert.equal(ctx.savingSkip, false);
  assert.equal(puts.length, 1);
  assert.equal(puts[0].agent_skip_permissions, false);
  assert.equal(refreshCount, 1);

  // Turning bypass ON: re-entrant click while confirm is open is ignored; cancel reverts to false.
  ctx.skipPermissions = true;
  const p1 = ctx.saveSkipPermissions();
  assert.equal(ctx.savingSkip, true);
  await ctx.saveSkipPermissions(); // blocked by savingSkip
  assert.equal(askCount, 1);
  askGate.resolve(false);
  await p1;
  assert.equal(ctx.skipPermissions, false);
  assert.equal(ctx.savingSkip, false);
  assert.equal(puts.length, 1);

  // Error while turning OFF reverts to !target (true), even if skipPermissions mutated mid-flight.
  const errGate = deferred<Record<string, unknown>>();
  putImpl = () => errGate.promise;
  ctx.skipPermissions = false;
  const pErr = ctx.saveSkipPermissions();
  ctx.skipPermissions = true; // simulate stray mutation mid-flight
  errGate.reject(new Error('network'));
  await pErr;
  assert.equal(ctx.skipPermissions, true); // !target === !false === true
  assert.equal(ctx.savingSkip, false);
});

test('B3-UI-02: EksView.openInK8s guards re-entrancy, account switch, and unmount', async () => {
  const askGate = deferred<boolean>();
  let askCalls = 0;
  const imports: Array<{ acct: string; name: string; region: string }> = [];
  const jumps: string[] = [];

  const ctx = componentFunctions(
    new URL('../src/modules/aws/EksView.svelte', import.meta.url),
    ['openInK8s'],
    {
      canImport: true,
      importing: null,
      disposed: false,
      account: { id: 'acct-A', region: 'us-east-1' },
      rowRegion: (c: { region?: string }) => c.region ?? 'us-east-1',
      confirmer: {
        ask: () => {
          askCalls++;
          return askGate.promise;
        },
      },
      awsApi: {
        eksImport: async (acct: string, name: string, _opts: unknown, region: string) => {
          imports.push({ acct, name, region });
          return { id: 'k8s-1', name };
        },
      },
      k8s: { loadClusters: async () => {} },
      toasts: { success() {} },
      toastError() {},
      jumpToK8s: (id: string) => jumps.push(id),
    },
  );

  // Re-entrancy blocked during confirm, and switching account A -> B aborts import on confirm.
  const p = ctx.openInK8s({ name: 'prod', region: 'eu-west-1' });
  assert.equal(ctx.importing, 'prod');
  await ctx.openInK8s({ name: 'prod', region: 'eu-west-1' });
  assert.equal(askCalls, 1);
  ctx.account = { id: 'acct-B', region: 'us-west-2' };
  askGate.resolve(true);
  await p;
  assert.equal(imports.length, 0);
  assert.equal(jumps.length, 0);
  assert.equal(ctx.importing, null);

  // Unmounting during eksImport skips jumpToK8s.
  const impGate = deferred<{ id: string; name: string }>();
  const impStarted = deferred<void>();
  ctx.confirmer = { ask: async () => true };
  ctx.awsApi = {
    eksImport: async (acct: string, name: string, _opts: unknown, region: string) => {
      imports.push({ acct, name, region });
      impStarted.resolve();
      return impGate.promise;
    },
  };
  const p2 = ctx.openInK8s({ name: 'staging', region: 'us-west-2' });
  await impStarted.promise;
  ctx.disposed = true;
  impGate.resolve({ id: 'k8s-2', name: 'staging' });
  await p2;
  assert.equal(imports.length, 1);
  assert.equal(imports[0].acct, 'acct-B');
  assert.equal(jumps.length, 0);
});

test('B3-UI-03: IdeSearchEverywhere guards replaceMode re-entrancy and skips apply after unmount', async () => {
  const askGate = deferred<boolean>();
  const calls: Array<{ dryRun: boolean; paths?: string[] }> = [];
  let closed = 0;

  const ctx = componentFunctions(
    new URL('../src/modules/ide/IdeSearchEverywhere.svelte', import.meta.url),
    ['replaceSingleFile', 'confirmAndReplaceAll'],
    {
      query: 'foo',
      replacement: 'bar',
      replaceMode: null,
      replaceError: null,
      replaceCriteriaEpoch: 1,
      destroyed: false,
      snapshotReplace: () => ({ target: 't1', epoch: 1, q: 'foo', repl: 'bar', opts: { caseSensitive: false, regex: false, wholeWord: false } }),
      ide: {
        target: 't1',
        replacePreview: null,
        replaceInWorkspace: async (_q: string, _r: string, dryRun: boolean, opts: { paths?: string[] }) => {
          calls.push({ dryRun, paths: opts?.paths });
          return { replacements: 3, files_changed: 1, previews: [{ path: 'a.ts' }] };
        },
      },
      confirmer: { ask: () => askGate.promise },
      plural: (n: number, w: string) => `${n} ${w}`,
      previewReplace: async () => {},
      triggerSearch() {},
      close: () => { closed++; },
    },
  );

  const p = ctx.confirmAndReplaceAll();
  await Promise.resolve();
  assert.equal(ctx.replaceMode, 'apply');
  // Concurrent single-file replace is blocked while replaceMode !== null.
  await ctx.replaceSingleFile('a.ts');
  assert.equal(calls.length, 1); // only dry-run so far

  // Unmount before confirm resolves -> must NOT call replaceInWorkspace(false) or close().
  ctx.destroyed = true;
  askGate.resolve(true);
  await p;
  assert.equal(calls.length, 1);
  assert.equal(calls[0].dryRun, true);
  assert.equal(closed, 0);
  assert.equal(ctx.replaceMode, null);
});

test('B3-UI-04: AthenaView scopes wgDetails by account.id and ignores stale account responses', async () => {
  const gateA = deferred<{ output_location: string | null }>();
  const gateB = deferred<{ output_location: string | null }>();
  const urls: string[] = [];

  const ctx = componentFunctions(
    new URL('../src/modules/aws/AthenaView.svelte', import.meta.url),
    ['workgroupLabel', 'loadWorkgroupDetail'],
    {
      account: { id: 'acct-A', region: 'us-east-1' },
      rq: 'us-east-1',
      wgDetails: {} as Record<string, { output_location?: string | null; loaded: boolean }>,
      wgDetailKey(name: string) {
        return `${ctx.account.id}:${ctx.rq}:${name}`;
      },
      api: {
        get: (url: string) => {
          urls.push(url);
          return url.includes('acct-A') ? gateA.promise : gateB.promise;
        },
      },
    },
  );

  const pA = ctx.loadWorkgroupDetail('primary', 'us-east-1');
  // Switch account A -> B before A completes.
  ctx.account = { id: 'acct-B', region: 'us-east-1' };
  const pB = ctx.loadWorkgroupDetail('primary', 'us-east-1');
  assert.equal(urls.length, 2);
  assert.match(urls[0], /\/acct-A\//);
  assert.match(urls[1], /\/acct-B\//);

  gateB.resolve({ output_location: null });
  await pB;
  assert.equal(ctx.workgroupLabel({ name: 'primary' }), 'primary (no output location)');

  // Late A response must not overwrite or leak into B.
  gateA.resolve({ output_location: 's3://bucket-a/' });
  await pA;
  assert.equal(ctx.wgDetails['acct-A:us-east-1:primary'], undefined);
  assert.equal(ctx.workgroupLabel({ name: 'primary' }), 'primary (no output location)');
});

test('B3-UI-05: IdeSecurityPage guards action() re-entrancy and skips DAST/ZAP after unmount', async () => {
  const askGate = deferred<boolean>();
  const posts: string[] = [];

  const ctx = componentFunctions(
    new URL('../src/modules/ide/security/IdeSecurityPage.svelte', import.meta.url),
    ['action', 'runActiveDast', 'runOwaspZap'],
    {
      alive: true,
      acting: false,
      error: '',
      base: '/ide/security',
      passiveRunReady: true,
      overview: { zap: null },
      passive: {
        confirmed: { run_config_id: 'rc1', url: 'http://localhost:3000', confirmed_at: '2026-01-01T00:00:00Z' },
      },
      activeDastPrompt: () => ({ message: 'm', title: 't', confirmLabel: 'c' }),
      owaspZapPrompt: () => ({ message: 'm', title: 't', confirmLabel: 'c' }),
      confirmer: { ask: () => askGate.promise },
      api: {
        post: async (url: string) => {
          posts.push(url);
          return { id: 'scan-1' };
        },
      },
      refresh: async () => {},
      loadErrorText: (e: unknown) => String(e),
    },
  );

  const p = ctx.runActiveDast();
  ctx.alive = false;
  askGate.resolve(true);
  await p;
  assert.equal(posts.length, 0);

  // Re-entrancy guard on action()
  ctx.alive = true;
  const workGate = deferred<void>();
  let ran = 0;
  const a1 = ctx.action(async () => {
    ran++;
    await workGate.promise;
  });
  await ctx.action(async () => {
    ran++;
  });
  assert.equal(ran, 1);
  workGate.resolve();
  await a1;
  assert.equal(ctx.acting, false);
});

test('B3-ADV-02: AudioLine revokes URL on unmount mid-fetch, resets on clipId change, and clears current', async () => {
  const fetchGate = deferred<string>();
  const revoked: string[] = [];
  let playCalls = 0;
  let pauseCalls = 0;

  class FakeAudio {
    src: string;
    loop = false;
    currentTime = 0;
    onplay: (() => void) | null = null;
    onpause: (() => void) | null = null;
    onended: (() => void) | null = null;
    constructor(u: string) { this.src = u; }
    async play() {
      playCalls++;
      this.onplay?.();
    }
    pause() {
      pauseCalls++;
      this.onpause?.();
    }
  }

  const ctx = componentFunctions(
    new URL('../src/modules/design-hall/create/AudioLine.svelte', import.meta.url),
    ['resetAudio', 'ensure', 'toggle'],
    {
      clipId: 'clip-1',
      loop: false,
      audio: null,
      url: null,
      loadedClipId: '',
      loadSeq: 0,
      destroyed: false,
      playing: false,
      loading: false,
      current: null,
      together: new Set<unknown>(),
      Audio: FakeAudio,
      URL: { revokeObjectURL: (u: string) => revoked.push(u) },
      fetchTtsClipAudioUrl: () => fetchGate.promise,
      toasts: { warn() {} },
    },
  );

  // Unmount mid-fetch must revoke fetched blob URL and never call play().
  const p = ctx.toggle(true);
  ctx.destroyed = true;
  ctx.loadSeq++;
  fetchGate.resolve('blob:clip-1');
  await p;
  assert.deepEqual(revoked, ['blob:clip-1']);
  assert.equal(playCalls, 0);
  assert.equal(ctx.together.size, 0);
  assert.equal(ctx.current, null);

  // Live playback + clipId change revokes old blob and resets audio.
  ctx.destroyed = false;
  ctx.fetchTtsClipAudioUrl = async (id: string) => `blob:${id}`;
  await ctx.toggle(false);
  assert.equal(playCalls, 1);
  assert.equal(ctx.playing, true);
  assert.equal(ctx.loadedClipId, 'clip-1');
  ctx.clipId = 'clip-2';
  ctx.playing = false;
  await ctx.toggle(false);
  assert.ok(revoked.includes('blob:clip-1'));
  assert.equal(ctx.loadedClipId, 'clip-2');
  assert.ok(pauseCalls >= 1);

  // resetAudio (called onDestroy) clears shared `current` pointer and revokes blob URL.
  assert.notEqual(ctx.current, null);
  ctx.resetAudio();
  assert.equal(ctx.current, null);
  assert.ok(revoked.includes('blob:clip-2'));
});

test('B3-ADV-03: all 4 download handlers delegate to downloadBlob and defer URL.revokeObjectURL to 1000ms', async () => {
  const blobCalls: Array<{ filename: string; type: string }> = [];
  const fakeDownloadBlob = (blob: Blob, filename: string) => {
    blobCalls.push({ filename, type: blob.type });
  };

  // SchemaTab.downloadSchema
  const schemaCtx = componentFunctions(
    new URL('../src/modules/brokers/SchemaTab.svelte', import.meta.url),
    ['prettySchema', 'downloadSchema'],
    { Blob, downloadBlob: fakeDownloadBlob },
  );
  schemaCtx.downloadSchema({ subject: 'orders/v1', version: 3, schema_type: 'AVRO', schema: '{"a":1}' });
  assert.equal(blobCalls.length, 1);
  assert.equal(blobCalls[0].filename, 'orders_v1-v3.avsc');

  // DiffView.downloadSource
  const diffCtx = componentFunctions(
    new URL('../src/lib/components/DiffView.svelte', import.meta.url),
    ['downloadSource'],
    { Blob, before: 'old', after: 'new', downloadBlob: fakeDownloadBlob },
  );
  diffCtx.downloadSource('after');
  assert.equal(blobCalls.length, 2);
  assert.equal(blobCalls[1].filename, 'after.txt');

  // StoryTranscripts.downloadTranscript
  const trCtx = componentFunctions(
    new URL('../src/modules/product/StoryTranscripts.svelte', import.meta.url),
    ['downloadTranscript'],
    {
      Blob,
      downloadBlob: fakeDownloadBlob,
      product: { getTranscript: async () => ({ body: 'hello' }), errMsg: String },
      toasts: { error() {} },
    },
  );
  await trCtx.downloadTranscript({ id: 't1', title: 'Discovery' });
  assert.equal(blobCalls.length, 3);
  assert.equal(blobCalls[2].filename, 'Discovery.txt');

  const origDoc = (globalThis as any).document;
  const origURL = globalThis.URL;
  const origSetTimeout = globalThis.setTimeout;
  const events: string[] = [];
  const scheduled: Array<{ fn: () => void; ms: number }> = [];
  try {
    (globalThis as any).document = {
      createElement: () => ({
        href: '',
        download: '',
        click: () => events.push('click'),
        remove: () => events.push('remove'),
      }),
      body: {
        appendChild: () => events.push('append'),
      },
    };
    (globalThis as any).URL = {
      createObjectURL: () => 'blob:test-skill',
      revokeObjectURL: (u: string) => events.push(`revoke:${u}`),
    };
    (globalThis as any).setTimeout = (fn: () => void, ms: number) => {
      scheduled.push({ fn, ms });
      return 1;
    };

    triggerSkillDownload(
      { skill_name: 'demo', skill_before: '# skill', skill_after: null } as any,
      'tested',
    );
    assert.deepEqual(events, ['append', 'click', 'remove']);
    assert.equal(scheduled.length, 1);
    assert.equal(scheduled[0].ms, 1000);
    scheduled[0].fn();
    assert.deepEqual(events, ['append', 'click', 'remove', 'revoke:blob:test-skill']);
  } finally {
    (globalThis as any).document = origDoc;
    (globalThis as any).URL = origURL;
    (globalThis as any).setTimeout = origSetTimeout;
  }
});

test('B3-UI-06: PluginsSettings guards busy/alive across confirmer.ask in toggle and remove', async () => {
  const askGate = deferred<boolean>();
  const apiCalls: string[] = [];
  const ctx = componentFunctions(
    new URL('../src/modules/settings/PluginsSettings.svelte', import.meta.url),
    ['startAgain', 'toggle', 'remove'],
    {
      alive: true,
      busy: null,
      confirmer: { ask: () => askGate.promise },
      api: {
        post: async (u: string) => { apiCalls.push(`POST ${u}`); },
        del: async (u: string) => { apiCalls.push(`DEL ${u}`); },
      },
      load: async () => {},
      plugins: { load: async () => {} },
      toasts: { success() {}, error() {} },
      errText: (e: unknown) => String(e),
    },
  );

  const p = ctx.remove({ slug: 'demo', name: 'Demo', enabled: true, exec: [] });
  assert.equal(ctx.busy, 'demo');
  // Re-entrant startAgain while busy is blocked.
  await ctx.startAgain({ slug: 'demo', name: 'Demo', enabled: true, exec: [] });
  assert.equal(apiCalls.length, 0);

  // Unmount before confirm resolves -> no DELETE call.
  ctx.alive = false;
  askGate.resolve(true);
  await p;
  assert.equal(apiCalls.length, 0);
});

test('B3-UI-07: IssueEditorState deduplicates loads, checks isCurrent/isConnected before menuUnder, and guards double applyTransition', async () => {
  const transGate = deferred<Array<{ id: string; name: string; to_status: string }>>();
  const confirmGate = deferred<boolean>();
  let transFetchCount = 0;
  let applyCount = 0;
  let menuCalls = 0;

  const mod = loadSource(
    new URL('../src/modules/product/jira/issueEditorState.svelte.ts', import.meta.url),
    {
      '../intelligence/issuePreflight': loadSource(
        new URL('../src/modules/product/intelligence/issuePreflight.ts', import.meta.url),
        { '../../../lib/api/client': { api: {} } },
      ),
      '../../../lib/api/issues': {
        transitions: () => {
          transFetchCount++;
          return transGate.promise;
        },
        applyTransition: async () => { applyCount++; },
        assignableUsers: async () => [],
        setAssignee: async () => {},
      },
      '../../../lib/confirmOutward': {
        confirmOutward: () => confirmGate.promise,
      },
      '../../../lib/contextmenu.svelte': {
        ctxMenu: { show: () => { menuCalls++; } },
      },
      '../../../lib/inlineEdit': { refocusEditTrigger() {} },
      '../../../lib/toast.svelte': { toasts: { info() {} } },
      '../../../lib/toastError': { toastError() {} },
    },
  );

  let currentIssue = { account_id: 'a1', source_key: 'GS-1', title: 'One' };
  const editor = new mod.JiraIssueEditor({
    issue: () => currentIssue,
    full: () => ({ status: 'Open', assignee: null }),
    isCurrent: (s: { source_key: string }) => s.source_key === currentIssue.source_key,
    reload: async () => {},
  });

  // Deduplicate concurrent loadTransitions and skip menuUnder after issue switch.
  const el = { isConnected: true } as unknown as HTMLElement;
  const pMenu = editor.openTransitionMenu({ currentTarget: el } as unknown as MouseEvent);
  const pDup = editor.loadTransitions();
  assert.equal(transFetchCount, 1);

  currentIssue = { account_id: 'a1', source_key: 'GS-2', title: 'Two' };
  editor.reset();
  transGate.resolve([{ id: 't1', name: 'Done', to_status: 'Done' }]);
  await Promise.all([pMenu, pDup]);
  assert.equal(menuCalls, 0);

  // Double-calling applyTransition while confirmOutward is open fires only ONE API call.
  const t = { id: 't1', name: 'Done', to_status: 'Done' };
  const a1 = editor.applyTransition(t);
  const a2 = editor.applyTransition(t);
  confirmGate.resolve(true);
  await Promise.all([a1, a2]);
  assert.equal(applyCount, 1);
  assert.equal(editor.transitionWorking, false);
});

test('B3-UI-08: JenkinsTreeStore does not clear controller B folderLoading when stale controller A finishes', async () => {
  const gateA = deferred<{ jobs: any[]; has_more: boolean }>();
  const gateB = deferred<{ jobs: any[]; has_more: boolean }>();
  const mod = loadSource(
    new URL('../src/modules/ci/jenkins/jenkinsTreeStore.svelte.ts', import.meta.url),
    {
      'svelte/reactivity': { SvelteSet: Set },
      './jenkinsExtApi': {
        jenkinsExtApi: {
          jobsPage: (ctrlId: string) => (ctrlId === 'ctrl-A' ? gateA.promise : gateB.promise),
        },
      },
      '../../../lib/loadError': { loadErrorText: (e: unknown) => String(e) },
      './jenkinsModel': {
        findJob: () => null,
        isContainer: () => true,
        keepLoaded: (jobs: any[]) => jobs,
      },
    },
  );

  const store = new mod.JenkinsTreeStore();
  let active = 'ctrl-A';
  const folderA = { full_name: 'team', children_next_offset: 10 };
  const folderB = { full_name: 'team', children_next_offset: 10 };

  const pA = store.loadFolder('ctrl-A', folderA, () => active === 'ctrl-A');
  assert.equal(store.folderLoading.has('team'), true);

  // Switch controller A -> B (resets folderLoading on switch, then B starts loading 'team').
  active = 'ctrl-B';
  store.folderLoading.clear();
  const pB = store.loadMoreFolder('ctrl-B', folderB, () => active === 'ctrl-B');
  assert.equal(store.folderLoading.has('team'), true);

  // Controller A settles -> must NOT delete 'team' from B's folderLoading.
  gateA.resolve({ jobs: [], has_more: false });
  await pA;
  assert.equal(store.folderLoading.has('team'), true);

  gateB.resolve({ jobs: [], has_more: false });
  await pB;
  assert.equal(store.folderLoading.has('team'), false);
});

test('B3-UI-09: IdeJenkins.syncCatalog uses catalogSeq so slow call cannot clobber newer refresh or catalogBusy', async () => {
  const slowGate = deferred<{ source: string; jenkins_version: string; steps: number; changed: boolean }>();
  const fastGate = deferred<{ source: string; jenkins_version: string; steps: number; changed: boolean }>();
  const mod = loadSource(
    new URL('../src/modules/ide/jenkins/ideJenkins.svelte.ts', import.meta.url),
    {
      '../../../lib/api/client': { api: {}, ApiError: class extends Error { status = 0; } },
      '../../../lib/api/jenkins': {
        jenkinsApi: {
          listControllers: async () => [{ id: 'c1', name: 'Main' }],
          catalog: (_id: string, refresh: boolean) => (refresh ? fastGate.promise : slowGate.promise),
        },
      },
      '../../../lib/components/cm-ide-lsp-jenkins': { setJenkinsLspController() {} },
      '../../../lib/contextmenu.svelte': { ctxMenu: { showAt() {} } },
      '../../../lib/router.svelte': { router: { go() {} } },
      '../../../lib/stores/auth.svelte': { auth: { isRoot: true } },
      '../../../lib/toast.svelte': { toasts: { error() {}, success() {} } },
      '../ideStore.svelte': { ide: { projectEnv: { env_vars: {} }, getBuffer: () => '' } },
      '../security/projectSecurity.svelte': { projectSecurity: { setExternalDiagnostics() {} } },
      '../store/ideBufferPerf': { subscribeIdeFileSaved: () => () => {} },
      '../store/ideTypes': { ideTargetKey: () => 'k' },
      './ideJenkinsModel': {
        boundController: (_env: unknown, list: Array<{ id: string; name: string }> | null) => list?.[0] ?? null,
        catalogLine: () => '',
        isDeclarativeText: () => false,
        isJenkinsfilePath: () => false,
        jenkinsChip: () => ({}),
        lintDiagnostics: () => [],
        withControllerChoice: (x: unknown) => x,
      },
    },
  );

  await mod.ideJenkins.load();
  const pSlow = mod.ideJenkins.syncCatalog(false);
  await new Promise((r) => setImmediate(r));
  const pFast = mod.ideJenkins.syncCatalog(true);
  await new Promise((r) => setImmediate(r));
  assert.equal(mod.ideJenkins.catalogBusy, true);

  fastGate.resolve({ source: 'live', jenkins_version: '2.450', steps: 120, changed: true });
  await pFast;
  assert.equal(mod.ideJenkins.catalog?.steps, 120);
  assert.equal(mod.ideJenkins.catalogBusy, false);

  // Slow earlier response settles after refresh -> must be ignored.
  slowGate.resolve({ source: 'baseline', jenkins_version: '2.400', steps: 10, changed: false });
  await pSlow;
  assert.equal(mod.ideJenkins.catalog?.steps, 120);
  assert.equal(mod.ideJenkins.catalogBusy, false);
});

test('B3-UI-10: IdePythonConsole.refreshVariables ignores response after shutdown or chooseKernel', async () => {
  const varsGate = deferred<{ variables: Array<{ name: string; type: string; value: string }> }>();
  const mod = loadSource(
    new URL('../src/modules/ide/console/ideConsoleState.svelte.ts', import.meta.url),
    {
      '../../../lib/api/client': {
        api: {
          post: (url: string) => {
            if (url === '/ide/notebooks/variables') return varsGate.promise;
            return Promise.resolve({ ok: true });
          },
        },
      },
      '../../../lib/confirm.svelte': { confirmer: { ask: async () => true } },
      '../../../lib/toast.svelte': { toasts: { success() {} } },
      '../editor/ideNotebookModel': { applyNotebookStreamOutput: () => {}, pickNotebookKernel: () => null },
      '../ideStore.svelte': { ide: { hasTarget: true, target: { kind: 'local', root: '/proj' } } },
      '../store/ideTypes': { streamIdeSse: () => Promise.resolve() },
      './ideConsoleOpen': { consoleHooks: {} },
    },
  );

  const c = mod.idePythonConsole;
  (c as any).target = { kind: 'local', root: '/proj' };
  const pVars = c.refreshVariables();
  await c.shutdown();
  varsGate.resolve({ variables: [{ name: 'x', type: 'int', value: '42' }] });
  await pVars;
  assert.equal(c.variables.length, 0);
});

test('B3-UI-11: UpdatesStore guards restart() across confirmer.ask and sequences loadImpact()', async () => {
  const impact1 = deferred<{ keeps: any[]; ends: any[] }>();
  const impact2 = deferred<{ keeps: any[]; ends: any[] }>();
  const askGate = deferred<boolean>();
  let impactCalls = 0;
  let invokeCalls = 0;

  const mod = loadSource(
    new URL('../src/lib/stores/updates.svelte.ts', import.meta.url),
    {
      '../updateReminder': { effectiveReadyVersionForReminder },
      '../api/client': {
        api: {
          get: () => (++impactCalls === 1 ? impact1.promise : impact2.promise),
        },
      },
      '../confirm.svelte': { confirmer: { ask: () => askGate.promise } },
      '../desktop': { isDesktopApp: true },
      '../toast.svelte': { toasts: { success() {}, error() {} } },
      '#desktop/core': {
        invoke: async () => { invokeCalls++; },
      },
    },
  );

  // Out-of-order failing loadImpact #1 must not overwrite successful #2.
  const i1 = mod.updates.loadImpact();
  const i2 = mod.updates.loadImpact();
  impact2.resolve({ keeps: [{ kind: 'sessions', count: 1 }], ends: [] });
  await i2;
  impact1.reject(new Error('timeout'));
  await i1;
  assert.deepEqual(mod.updates.impact, { keeps: [{ kind: 'sessions', count: 1 }], ends: [] });
  assert.equal(mod.updates.impactError, null);

  // Double-calling restart() while confirm dialog is open invokes update_restart once.
  mod.updates.state = { phase: 'staged', version: '0.8.4' };
  const r1 = mod.updates.restart(false);
  const r2 = mod.updates.restart(false);
  askGate.resolve(true);
  await Promise.all([r1, r2]);
  assert.equal(invokeCalls, 1);
});

test('B3-UI-12: BrowserLiveStore.load sequences overlapping status polls', async () => {
  const g1 = deferred<any>();
  const g2 = deferred<any>();
  let n = 0;
  const mod = loadSource(
    new URL('../src/lib/stores/browserLive.svelte.ts', import.meta.url),
    {
      '../api/browserLive': {
        liveStatus: () => (++n === 1 ? g1.promise : g2.promise),
      },
      '../live': { appLive: { subscribe: () => () => {} } },
      '../api/client': { ApiError: class extends Error { status = 0; } },
      '../nativeBrowser': { nativeBrowserAvailable: false },
      '../lazyModule': { announceModule() {} },
    },
  );

  const p1 = mod.browserLive.load();
  const p2 = mod.browserLive.load();
  assert.equal(mod.browserLive.loading, true);

  // Older request #1 settles first -> must NOT overwrite status or clear loading.
  g1.resolve({ ready: false, platform_supported: true, builds: [] });
  await p1;
  assert.equal(mod.browserLive.status, null);
  assert.equal(mod.browserLive.loading, true);

  // Newer request #2 settles -> applies status and clears loading.
  g2.resolve({ ready: true, platform_supported: true, builds: [] });
  await p2;
  assert.equal(mod.browserLive.status?.ready, true);
  assert.equal(mod.browserLive.loading, false);
});

test('B3-UI-13: ApiClientStore.loadStorage cannot overwrite fresher applyRetention() storage gauge', async () => {
  const loadGate = deferred<any>();
  const mod = loadSource(
    new URL('../src/lib/stores/apiClient.svelte.ts', import.meta.url),
    {
      '../api/client': {
        api: {
          get: () => loadGate.promise,
          post: async () => ({ total_bytes: 5_000_000, history_bytes: 5_000_000, runs_bytes: 0 }),
        },
        ApiError: class extends Error { status = 0; },
      },
      'lib/api/scriptRunner': { runScript: async () => ({ logs: [], tests: [], envUpdates: {} }) },
      '../live': { appLive: { connected: () => false, subscribe: () => () => {}, onConnection: () => () => {}, onResync: () => () => {} } },
      '../toast.svelte': { toasts: { error() {}, success() {}, info() {} } },
      'lib/stores/workspace.svelte': { ws: { currentId: 'ws-1', workspaces: [{ id: 'ws-1' }] } },
    },
    {},
    { relative: true },
  );

  const store = mod.apiClient;
  store.home.saved = 'ws-1';
  const pLoad = store.loadStorage({ force: true });
  const ok = await store.applyRetention();
  assert.equal(ok, true);
  assert.equal(store.storage?.total_bytes, 5_000_000);

  // Stale pre-prune loadStorage settles late with 50 MB -> must be ignored.
  loadGate.resolve({ total_bytes: 50_000_000, history_bytes: 50_000_000, runs_bytes: 0 });
  await pLoad;
  assert.equal(store.storage?.total_bytes, 5_000_000);
});

test('B3-UI-14 & B3-UI-15: Users.loadGrants/loadMatrix and FocusView.loadWork ignore superseded reads', async () => {
  const grantGate = deferred<{ grants: Array<{ feature: string; capability: string }> }>();
  const usersCtx = componentFunctions(
    new URL('../src/modules/settings/Users.svelte', import.meta.url),
    ['loadGrants'],
    {
      grantRead: 0,
      grantUserId: 'u-1',
      grantLoading: false,
      grantError: '',
      grantMap: {} as Record<string, string>,
      encodeURIComponent,
      api: { get: () => grantGate.promise },
      loadErrorText: String,
    },
  );
  const pg = usersCtx.loadGrants('u-1');
  assert.equal(usersCtx.grantLoading, true);
  // Clearing grantUserId increments grantRead and resets loading/map.
  usersCtx.grantUserId = '';
  usersCtx.grantRead++;
  usersCtx.grantLoading = false;
  usersCtx.grantMap = {};
  grantGate.resolve({ grants: [{ feature: 'database', capability: 'edit' }] });
  await pg;
  assert.equal(usersCtx.grantLoading, false);
  assert.equal(Object.keys(usersCtx.grantMap).length, 0);

  const workGate = deferred<Array<{ key: string }>>();
  const focusCtx = componentFunctions(
    new URL('../src/modules/git/FocusView.svelte', import.meta.url),
    ['loadWork'],
    {
      workRevision: 0,
      issueAccountId: 'acct-1',
      workLoading: false,
      workError: null,
      work: [] as Array<{ key: string }>,
      myWork: () => workGate.promise,
      providerErrorText: String,
    },
  );
  const pw = focusCtx.loadWork('acct-1');
  assert.equal(focusCtx.workLoading, true);
  focusCtx.issueAccountId = '';
  focusCtx.workRevision++;
  focusCtx.workLoading = false;
  focusCtx.workError = null;
  workGate.resolve([{ key: 'GS-1' }]);
  await pw;
  assert.equal(focusCtx.workLoading, false);
  assert.equal(focusCtx.work.length, 0);
});

test('B3-UI-17: IdeDevicesStore.loadPorts and BrandEditor.loadRules ignore out-of-order responses', async () => {
  const p1Gate = deferred<{ ports: Array<{ remote_port: number; local_port: number }> }>();
  const p2Gate = deferred<{ ports: Array<{ remote_port: number; local_port: number }> }>();
  let portCalls = 0;

  const devMod = loadSource(
    new URL('../src/modules/ide/devices/ideDevicesState.svelte.ts', import.meta.url),
    {
      '../../../lib/api/simulators': {
        simulatorsApi: {
          listPorts: () => (++portCalls === 1 ? p1Gate.promise : p2Gate.promise),
        },
      },
      '../../../lib/toast.svelte': { toasts: { success() {}, error() {} } },
      '../../../lib/toastError': { toastError() {} },
      './ideDeviceRunTarget': { setIdeMobileRunTarget() {} },
      './ideDevServerDetect': { nativeDeviceRunId: (d: { id: string }) => d.id },
    },
  );

  const lp1 = devMod.ideDevices.loadPorts('dev-1');
  const lp2 = devMod.ideDevices.loadPorts('dev-1');
  p2Gate.resolve({ ports: [{ remote_port: 8080, local_port: 8080 }] });
  await lp2;
  p1Gate.resolve({ ports: [{ remote_port: 3000, local_port: 3000 }] });
  await lp1;
  assert.deepEqual(devMod.ideDevices.portsByDevice['dev-1'], [{ remote_port: 8080, local_port: 8080 }]);

  // BrandEditor.loadRules
  const rA = deferred<{ active: Array<{ id: string }> }>();
  const rB = deferred<{ active: Array<{ id: string }> }>();
  const brandCtx = componentFunctions(
    new URL('../src/modules/design-hall/brand/BrandEditor.svelte', import.meta.url),
    ['loadRules'],
    {
      alive: true,
      rulesSeq: 0,
      rules: [] as Array<{ id: string }>,
      artifact: { workspace_id: 'ws-A' },
      getLearned: (wsId: string) => (wsId === 'ws-A' ? rA.promise : rB.promise),
    },
  );

  const b1 = brandCtx.loadRules('ws-A');
  brandCtx.artifact = { workspace_id: 'ws-B' };
  const b2 = brandCtx.loadRules('ws-B');
  rB.resolve({ active: [{ id: 'rule-B' }] });
  await b2;
  assert.deepEqual(brandCtx.rules, [{ id: 'rule-B' }]);
  rA.resolve({ active: [{ id: 'rule-A' }] });
  await b1;
  assert.deepEqual(brandCtx.rules, [{ id: 'rule-B' }]);
});

test('B3-UI-18: WorkbenchPersist.restoreView and readPersistedOpen return null cleanly on localStorage SecurityError', () => {
  const throwingStorage = {
    getItem() {
      const err = new Error('storage blocked');
      err.name = 'SecurityError';
      throw err;
    },
    setItem() {},
    removeItem() {},
  };

  const mod = loadSource(
    new URL('../src/lib/stores/database/workbenchPersist.svelte.ts', import.meta.url),
    {
      '../auth.svelte': { auth: { user: { id: 'u1' } } },
      '../workspace.svelte': { ws: { currentId: 'ws-1' } },
      '../../toast.svelte': { toasts: { warn() {}, error() {} } },
      '../../editor-history': { PERSIST_MAX_BYTES: 1024, hydrateEditorHistory: () => {} },
      './statement': { tabLabel: () => 'Query' },
      './model': {
        PENDING_SQL_MAX: 100,
        blankTab: () => ({}),
        isDbKind: () => true,
        isViewMode: () => false,
        normalizeVars: () => ({}),
        orderPinnedFirst: (x: unknown[]) => x,
      },
    },
    { localStorage: throwingStorage },
  );

  const p = new mod.DbWorkbenchPersistStore({
    activeDb: {},
    activeTab: null,
    conn: null,
    connStatus: {},
    connView: {},
    connections: [],
    mainTab: 'query',
    openConnIds: [],
    openState: { hydratedOnly: false },
    selectedConnId: null,
    sideTab: 'schema',
    tabs: [],
  });
  assert.equal(p.restoreView('conn-1'), null);
  assert.equal(p.readPersistedOpen(), null);
});
