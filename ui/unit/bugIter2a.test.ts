// Regression tests for Iteration 2 Wave 2A UI bug fixes across Slice B
// (ui/src/modules/{ide,insights,kubernetes,loops,mcp,panels,personal-agents,phone,plugins,product,rooms,scheduled-tasks,settings,share,skills-eval,skills-lab,snip,threads,usage,vault,workflows}/).
import assert from 'node:assert/strict';
import { test } from 'node:test';
import { componentFunctions } from './componentFunctions.ts';
import { deferred, loadSource } from './sourceHarness.ts';

const src = (rel: string) => new URL(`../src/${rel}`, import.meta.url);

// 1. PodHttpPanel.svelte — saveAction null-deref & wrong-cluster save/delete across confirm
test('PodHttpPanel.saveAction and deleteAction abort safely when workload becomes null or cluster changes across confirm', async () => {
  const prompt1 = deferred<string | null>();
  const savedCalls: unknown[] = [];
  const delCalls: unknown[] = [];
  const s = componentFunctions(src('modules/kubernetes/PodHttpPanel.svelte'), ['saveAction', 'deleteAction'], {
    clusterId: 'c1',
    ns: 'prod',
    workload: { kind: 'Deployment', name: 'api' } as { kind: string; name: string } | null,
    saved: [{ id: 'a1', name: 'Health', workload: 'api' }],
    loadedFrom: null,
    method: 'GET',
    port: '8080',
    path: '/health',
    parsedHeaders: { headers: { Accept: 'application/json' } },
    mutating: false,
    body: '',
    ACTUATOR_PRESETS: [],
    confirmer: {
      promptText: () => prompt1.promise,
      ask: async () => true,
    },
    k8sApi: {
      savePodAction: async (cid: string, payload: unknown) => {
        savedCalls.push({ cid, payload });
        return { id: 'a2', name: 'Saved' };
      },
      deletePodAction: async (cid: string, id: string) => {
        delCalls.push({ cid, id });
      },
    },
    toasts: { success: assert.fail },
    toastError: assert.fail,
  });

  // Workload becomes null while prompt is open -> must NOT throw TypeError or save!
  const pSave = s.saveAction();
  s.workload = null;
  prompt1.resolve('My Action');
  await pSave;
  assert.equal(savedCalls.length, 0);

  // Cluster changes while delete confirmation is open -> must NOT delete on wrong cluster!
  const askDel = deferred<boolean>();
  s.confirmer.ask = () => askDel.promise;
  const pDel = s.deleteAction({ id: 'a1', name: 'Health', workload: 'api' });
  s.clusterId = 'c2';
  askDel.resolve(true);
  await pDel;
  assert.equal(delCalls.length, 0);
  assert.equal(s.saved.length, 1);
});

// 2. SkillsEvalPage.svelte — background poll does not cancel user loadMore + selectRun wsId guard
test('SkillsEvalPage background loadList preserves in-flight loadMore pagination and selectRun guards workspace switch', async () => {
  const pageMore = deferred<{ items: Array<{ id: string }>; next_cursor: string | null }>();
  const leaveConfirm = deferred<boolean>();
  let toasted = 0;
  const s = componentFunctions(
    src('modules/skills-eval/SkillsEvalPage.svelte'),
    ['loadList', 'loadMore', 'selectRun', 'switchWorkspace'],
    {
      ws: { currentId: 'wsA' },
      loadedWs: 'wsA',
      runsTabLoadedWs: 'wsA',
      PAGE: 20,
      listGeneration: 0,
      moreSeq: 0,
      loading: false,
      loadingMore: false,
      loadError: null,
      runs: [{ id: 'r1' }, { id: 'r2' }],
      nextCursor: 'cur-3',
      selectedId: 'r1',
      mode: 'detail',
      phoneOpen: false,
      formSkill: null,
      formDirty: false,
      formRequested: false,
      compareMode: false,
      compareSel: new Set(),
      compareFull: {},
      compareErrors: {},
      compareLoading: {},
      disposed: false,
      untrack: (fn: () => unknown) => fn(),
      loadErrorText: String,
      toastError: () => { toasted++; },
      confirmLeaveForm: () => leaveConfirm.promise,
      skillsLabState: { evalFor: () => ({ loaded: false }) },
      skillsEvalApi: {
        listSummaries: (_ws: string, opts: { cursor?: string }) =>
          opts.cursor ? pageMore.promise : Promise.resolve({ items: [{ id: 'r1' }], next_cursor: 'cur-2' }),
      },
    },
  );

  // User starts loadMore(), then background poll refreshes page 1 (tail preserved -> loadMore stays alive)
  const pMore = s.loadMore();
  assert.equal(s.loadingMore, true);
  await s.loadList('wsA', true);
  assert.equal(s.loadingMore, true);
  pageMore.resolve({ items: [{ id: 'r3' }], next_cursor: null });
  await pMore;
  assert.equal(s.runs.length, 3);
  assert.equal(s.runs[2].id, 'r3');
  assert.equal(s.loadingMore, false);

  // selectRun aborts if workspace changes while confirmLeaveForm is open
  const pSel = s.selectRun('r2');
  s.ws.currentId = 'wsB';
  leaveConfirm.resolve(true);
  await pSel;
  assert.equal(s.selectedId, 'r1');
  assert.equal(toasted, 0);
});

// 3. RuntimeHistoryBar.svelte — loadMore guards sessionId across await loadOlder
test('RuntimeHistoryBar.loadMore aborts onshowearlier and scroll adjustment when sessionId changes mid-load', async () => {
  const older = deferred<boolean>();
  let showed = 0;
  let prepended = 0;
  const scroller = {
    isConnected: true,
    scrollTop: 50,
    scrollHeight: 200,
    getBoundingClientRect: () => ({ top: 0 }),
    querySelector: () => null,
  };
  const s = componentFunctions(src('modules/threads/runtime/RuntimeHistoryBar.svelte'), ['loadMore'], {
    sessionId: 'sesA',
    busy: false,
    loadingOlder: false,
    hiddenLocalRows: 0,
    hasOlder: true,
    barEl: null,
    scroller,
    streamEl: { offsetHeight: 200, querySelector: () => null },
    onreleasebottom: () => {},
    onshowearlier: () => { showed++; },
    onprepended: () => { prepended++; },
    currentAnchor: () => null,
    restoreReadingAnchor: () => false,
    tick: async () => {},
    runtimeViews: { loadOlder: () => older.promise },
  });

  const p = s.loadMore();
  // Parent scroller DOM element stays the same, but sessionId switches to sesB
  s.sessionId = 'sesB';
  scroller.scrollHeight = 500;
  older.resolve(true);
  await p;
  assert.equal(showed, 0);
  assert.equal(prepended, 0);
  assert.equal(scroller.scrollTop, 50);
  assert.equal(s.busy, false);
});

// 4. IdeGitChangesView.svelte — submitCommit preserves new repo's draft on repo switch
test('IdeGitChangesView.submitCommit does not clear commitMessage or amend after repo switch', async () => {
  const pending = deferred<{ sha: string; status: { branch: string } }>();
  let committedCallbacks = 0;
  const s = componentFunctions(src('modules/ide/git/IdeGitChangesView.svelte'), ['submitCommit'], {
    repo: { id: 'repoA' },
    commitMessage: 'feat: repo A',
    amend: true,
    committing: false,
    stagedList: [{ path: 'a.ts' }],
    CommitCanceled: class extends Error {},
    toasts: { success: () => {} },
    toastError: assert.fail,
    oncommitted: () => { committedCallbacks++; },
    git: { commit: () => pending.promise },
  });

  const p = s.submitCommit();
  s.repo = { id: 'repoB' };
  s.commitMessage = 'draft for repo B';
  s.amend = false;
  pending.resolve({ sha: '1234567890', status: { branch: 'main' } });
  await p;

  assert.equal(s.commitMessage, 'draft for repo B');
  assert.equal(committedCallbacks, 0);
});

// 5. AgentConversation.svelte — startWith guards agent switch & encodes session_id
test('AgentConversation.startWith does not clobber Agent B draft/started when switched mid-send', async () => {
  const chatReq = deferred<{ session_id: string; runtime: boolean }>();
  const posted: string[] = [];
  const s = componentFunctions(src('modules/personal-agents/AgentConversation.svelte'), ['startWith'], {
    agent: { id: 'agA', name: 'Alice', chat_session_id: null },
    draft: 'hello Alice',
    started: false,
    sending: false,
    echo: '',
    destroyed: false,
    personalAgentsApi: { chatSession: () => chatReq.promise },
    api: {
      post: async (url: string) => {
        posted.push(url);
      },
    },
    copyText: async () => true,
    toasts: { info: assert.fail, error: assert.fail },
    loadErrorText: String,
  });

  const p = s.startWith('hello Alice');
  s.agent = { id: 'agB', name: 'Bob', chat_session_id: null };
  s.draft = 'draft for Bob';
  chatReq.resolve({ session_id: 'ses/1', runtime: true });
  await p;

  assert.equal(posted[0], '/runtime-sessions/ses%2F1/prompt');
  assert.equal(s.draft, 'draft for Bob');
  assert.equal(s.started, false);
});

// 6. AgentMemoryInspector.svelte — loadSeq & forget targetAgent check across confirm
test('AgentMemoryInspector.load drops ABA stale responses and forget aborts on agent switch across confirm', async () => {
  const r1 = deferred<{ version: number; items: unknown[] }>();
  const r2 = deferred<{ version: number; items: unknown[] }>();
  let n = 0;
  const edits: unknown[] = [];
  const ask = deferred<boolean>();
  const s = componentFunctions(src('modules/personal-agents/AgentMemoryInspector.svelte'), ['load', 'submit', 'forget'], {
    agentId: 'agA',
    data: null,
    dataFor: '',
    error: null,
    loading: false,
    editingKey: null,
    draft: '',
    busy: false,
    loadSeq: 0,
    destroyed: false,
    loadErrorText: String,
    toasts: { error: assert.fail },
    confirmer: { ask: () => ask.promise },
    personalAgentsApi: {
      memories: () => (n++ === 0 ? r1.promise : r2.promise),
      editMemory: async (id: string, body: unknown) => {
        edits.push({ id, body });
        return { version: 2, items: [] };
      },
    },
  });

  const l1 = s.load();
  const l2 = s.load();
  r2.resolve({ version: 2, items: [{ line: 1, raw: '- new', text: 'new', source: 'chat' }] });
  await l2;
  r1.resolve({ version: 1, items: [{ line: 1, raw: '- stale', text: 'stale', source: 'chat' }] });
  await l1;
  assert.equal(s.data.version, 2);

  // Switch agent while forget confirmation is open -> must NOT delete on Agent B
  const f = s.forget({ line: 1, raw: '- new', text: 'new', source: 'chat' });
  s.agentId = 'agB';
  s.dataFor = 'agB';
  s.data = { version: 2, items: [{ line: 1, raw: '- bob', text: 'bob', source: 'chat' }] };
  ask.resolve(true);
  await f;
  assert.equal(edits.length, 0);
});

// 7. ExecView.svelte — pod change across confirmProd or k8sApi.exec deletes orphaned session & preserves Pod B's opening state
test('ExecView.open aborts and deletes orphaned session on pod switch without clearing Pod B opening flag', async () => {
  const execA = deferred<{ id: string }>();
  const execB = deferred<{ id: string }>();
  const deleted: string[] = [];
  let calls = 0;
  const s = componentFunctions(src('modules/kubernetes/ExecView.svelte'), ['open'], {
    execKey: 'w1/c', attachedScope: null, canExec: true,
    opening: false,
    openSeq: 0,
    isProd: false,
    error: '',
    sessionId: null,
    container: '',
    clusterId: 'c1',
    ns: 'default',
    pod: 'pod-a',
    alive: true,
    cluster: { name: 'dev' },
    ws: { currentId: 'w1' },
    NO_WORKSPACE: 'No workspace',
    clusterLabel: (c: { name: string }) => c.name,
    confirmProd: async () => true,
    loadErrorText: String,
    k8sApi: { exec: () => (++calls === 1 ? execA.promise : execB.promise) },
    api: { del: async (url: string) => { deleted.push(url); } },
  });

  const pA = s.open();
  assert.equal(s.opening, true);
  // Simulate pod switch cleanup ($effect cleanup bumps openSeq and resets opening)
  s.openSeq++;
  s.opening = false;
  s.pod = 'pod-b';
  // Start opening Pod B while Pod A's exec is still in flight
  const pB = s.open();
  assert.equal(s.opening, true);
  // Pod A resolves late -> orphan deleted, Pod B's opening stays true!
  execA.resolve({ id: 'ses/orphan' });
  await pA;
  assert.equal(s.sessionId, null);
  assert.equal(deleted[0], '/sessions/ses%2Forphan');
  assert.equal(s.opening, true);
  // Now Pod B resolves cleanly
  execB.resolve({ id: 'ses-b' });
  await pB;
  assert.equal(s.sessionId, 'ses-b');
  assert.equal(s.opening, false);
});

// 8. ActionCard.svelte — applyCanvas ignores repeat click once applied & undoCreated encodes IDs
test('ActionCard.applyCanvas blocks duplicate clicks after applied and undoCreated URL-encodes IDs', async () => {
  let applyCount = 0;
  const deleted: string[] = [];
  const s = componentFunctions(src('modules/product/ActionCard.svelte'), ['applyCanvas', 'undoCreated'], {
    tid: 't1',
    action: { type: 'create_canvas', title: 'Flow' },
    applying: false,
    applied: false,
    appliedLabel: '',
    undoing: false,
    createdQuestionIds: ['q/1'],
    createdNoteIds: ['n/2'],
    applyChatAction: async () => {
      applyCount++;
      return { canvas_id: 'cv1' };
    },
    openSceneInHall: async () => {},
    product: {
      loadQuestions: async () => {},
      loadNotes: async () => {},
    },
    api: { del: async (url: string) => { deleted.push(url); } },
    toasts: { success: () => {} },
    toastError: assert.fail,
  });

  await s.applyCanvas();
  await s.applyCanvas();
  assert.equal(applyCount, 1);

  await s.undoCreated();
  assert.equal(deleted[0], '/product/questions/q%2F1');
  assert.equal(deleted[1], '/product/notes/n%2F2');
});

// 9. ExposePanel.svelte — toggleNetwork snapshots port/next across confirm & loadNetwork cannot clobber toggle
test('ExposePanel.toggleNetwork snapshots port across confirm and supersedes in-flight loadNetwork', async () => {
  const loadReq = deferred<Record<string, unknown>>();
  const confirm = deferred<boolean>();
  const puts: unknown[] = [];
  const s = componentFunctions(src('modules/mcp/ExposePanel.svelte'), ['loadNetwork', 'toggleNetwork'], {
    loopbackPort: 7700,
    networkLoading: false,
    networkForbidden: false,
    networkError: null,
    netEnabled: false,
    netPort: 7701,
    netPortTouched: false,
    netBusy: false,
    netSeq: 0,
    netAbort: null,
    destroyed: false,
    AbortController,
    ApiError: Error,
    loadErrorText: String,
    toasts: { error: assert.fail, success: () => {} },
    toastError: assert.fail,
    confirmer: { ask: () => confirm.promise },
    api: {
      get: () => loadReq.promise,
      put: async (_url: string, body: unknown) => {
        puts.push(body);
        return {};
      },
    },
  });

  const pLoad = s.loadNetwork();
  const input = { checked: true };
  const pToggle = s.toggleNetwork(input);
  // Mutating netPort while confirm is open must NOT change the confirmed port
  s.netPort = 9999;
  confirm.resolve(true);
  await pToggle;
  // Stale initial loadNetwork resolves with enabled: false -> must NOT overwrite
  loadReq.resolve({ network_listener: { enabled: false, port: 7701 } });
  await pLoad;

  assert.equal((puts[0] as { network_listener: { port: number; enabled: boolean } }).network_listener.port, 7701);
  assert.equal(s.netEnabled, true);
});

// 10. PoliciesTab.svelte — evaluate drops stale evaluation after workspace/server switch
test('PoliciesTab.evaluate drops stale result after workspace or server switch', async () => {
  const eval1 = deferred<{ decision: string }>();
  const s = componentFunctions(src('modules/mcp/PoliciesTab.svelte'), ['evaluate'], {
    wsId: 'wsA',
    evalServerId: 'srvA',
    evalTool: 'read_file',
    evalResult: null,
    evaluating: false,
    evalSeq: 0,
    destroyed: false,
    toastError: assert.fail,
    mcpCpApi: { cpEvaluate: () => eval1.promise },
  });

  const p = s.evaluate();
  s.wsId = 'wsB';
  s.evalSeq++;
  eval1.resolve({ decision: 'allow' });
  await p;
  assert.equal(s.evalResult, null);
});

// 11. LanguageServers.svelte — installLang guards workspace switch across confirm & load/recheck seq
test('LanguageServers.installLang aborts if workspace changes during confirm and encodes wsId', async () => {
  const confirm = deferred<boolean>();
  const posted: string[] = [];
  const s = componentFunctions(src('modules/settings/LanguageServers.svelte'), ['installLang'], {
    wsId: 'ws/1',
    installing: new Set<string>(),
    installingAll: false,
    destroyed: false,
    NO_WORKSPACE: 'No workspace',
    langLabel: (l: string) => l,
    loadErrorText: String,
    toasts: { error: assert.fail, info: () => {} },
    ws: { addSession: () => {} },
    confirmer: { ask: () => confirm.promise },
    api: { post: async (url: string) => { posted.push(url); return { id: 's1' }; } },
  });

  const p1 = s.installLang('go', 'go install gopls');
  s.wsId = 'ws/2';
  confirm.resolve(true);
  await p1;
  assert.equal(posted.length, 0);

  s.confirmer.ask = async () => true;
  await s.installLang('go', 'go install gopls');
  assert.equal(posted[0], '/workspaces/ws%2F2/lsp/install');
});

// 12. ThreadsSettings.svelte — slow loadCaps cannot overwrite newer saveCaps
test('ThreadsSettings.saveCaps supersedes in-flight loadCaps', async () => {
  const slowLoad = deferred<Record<string, unknown>>();
  const s = componentFunctions(src('modules/threads/ThreadsSettings.svelte'), ['loadCaps', 'saveCaps'], {
    capsLoading: false,
    capsError: '',
    capsSaving: false,
    capsSaved: false,
    capsValid: true,
    maxLinkedInput: '25',
    wfParallelInput: '8',
    maxHopsInput: '300',
    savedMaxLinked: '',
    savedWfParallel: '',
    savedMaxHops: '',
    maxLinkedParsed: { value: 25, error: '' },
    wfParallelParsed: { value: 8, error: '' },
    maxHopsParsed: { value: 300, error: '' },
    capsSeq: 0,
    capsAbort: null,
    destroyed: false,
    AbortController,
    ApiError: Error,
    api: {
      get: () => slowLoad.promise,
      put: async () => ({ thread_max_linked_open: 25, wf_max_parallel_steps: 8, thread_max_agent_hops: 300 }),
    },
  });

  const pLoad = s.loadCaps();
  await s.saveCaps({ preventDefault() {} });
  slowLoad.resolve({ thread_max_linked_open: 5, wf_max_parallel_steps: 2, thread_max_agent_hops: 10 });
  await pLoad;

  assert.equal(s.maxLinkedInput, '25');
  assert.equal(s.savedMaxLinked, '25');
});

// 13. EmailSenderSetup.svelte — saveBaseUrl supersedes slow loadBaseUrl
test('EmailSenderSetup.saveBaseUrl supersedes slow loadBaseUrl', async () => {
  const slow = deferred<Record<string, unknown>>();
  const s = componentFunctions(src('modules/settings/EmailSenderSetup.svelte'), ['loadBaseUrl', 'saveBaseUrl'], {
    fBaseUrl: 'https://new.example.com',
    savedBaseUrl: '',
    baseUrlInvalid: false,
    savingBaseUrl: false,
    domainLoading: false,
    baseUrlError: '',
    baseUrlSeq: 0,
    baseUrlAbort: null,
    destroyed: false,
    AbortController,
    loadErrorText: String,
    toasts: { success: () => {}, error: assert.fail },
    api: {
      get: () => slow.promise,
      put: async () => ({}),
    },
  });

  const pLoad = s.loadBaseUrl();
  await s.saveBaseUrl();
  slow.resolve({ share_base_url: 'https://old.example.com' });
  await pLoad;
  assert.equal(s.fBaseUrl, 'https://new.example.com');
  assert.equal(s.savedBaseUrl, 'https://new.example.com');
});

// 14. TrustSafety.svelte — startOfDayIso & endOfDayIso handle invalid date strings without throwing
test('TrustSafety startOfDayIso and endOfDayIso return undefined on invalid date strings', () => {
  const s = componentFunctions(src('modules/settings/TrustSafety.svelte'), ['startOfDayIso', 'endOfDayIso'], {});
  assert.equal(s.startOfDayIso(''), undefined);
  assert.equal(s.startOfDayIso('not-a-date'), undefined);
  assert.equal(s.endOfDayIso('2026-99-99'), undefined);
  assert.ok(typeof s.startOfDayIso('2026-05-01') === 'string');
  assert.ok(typeof s.endOfDayIso('2026-05-01') === 'string');
});

// 15. StoryDesignsLine.svelte — load drops stale story response
test('StoryDesignsLine.load drops stale response when storyId changes mid-flight', async () => {
  const r1 = deferred<unknown[]>();
  const s = componentFunctions(src('modules/product/StoryDesignsLine.svelte'), ['load'], {
    storyId: 'stA',
    isEpic: false,
    n: null,
    error: null,
    seq: 0,
    loadErrorText: String,
    listArtifacts: () => r1.promise,
  });

  const p = s.load();
  s.storyId = 'stB';
  r1.resolve([{}, {}, {}]);
  await p;
  assert.equal(s.n, null);
});

// 16. MatrixView.svelte — switchWorkspace resets detailLoading and bumps detailGeneration
test('MatrixView.switchWorkspace cancels in-flight selectMatrix and resets detailLoading', async () => {
  const det = deferred<{ id: string }>();
  const s = componentFunctions(src('modules/skills-eval/MatrixView.svelte'), ['selectMatrix', 'switchWorkspace'], {
    ws: { currentId: 'wsA' },
    workspaceGen: 0,
    listGeneration: 0,
    detailGeneration: 0,
    matrices: [],
    loading: false,
    loadError: null,
    detailError: null,
    pollError: null,
    showForm: false,
    selected: null,
    selectedId: null,
    detailLoading: false,
    fName: '',
    fTestCmd: '',
    fPrompts: [],
    fProviders: [],
    fMode: 'generate',
    fSkills: [],
    phoneOpen: false,
    untrack: (fn: () => unknown) => fn(),
    defaultAgentProvider: () => 'claude',
    loadErrorText: String,
    syncListEntry: () => {},
    loadList: async () => {},
    skillsEvalApi: { getMatrix: () => det.promise },
  });

  const p = s.selectMatrix('m1');
  assert.equal(s.detailLoading, true);
  s.ws.currentId = null;
  s.switchWorkspace(null);
  assert.equal(s.detailLoading, false);
  assert.equal(s.detailGeneration, 2);
  det.resolve({ id: 'm1' });
  await p;
  assert.equal(s.selected, null);
});

// 17. RecapSettingsModal.svelte, AgentAccounts.svelte, SessionNames.svelte — stale load / abort / URL encoding
test('RecapSettingsModal, AgentAccounts, and SessionNames drop stale reads and encode theme IDs', async () => {
  const req = deferred<unknown>();
  const rm = componentFunctions(src('modules/rooms/RecapSettingsModal.svelte'), ['load'], {
    config: { whisper_executable: 'old', whisper_model: '', language: 'auto', threads: 2 },
    capability: null,
    loading: false,
    error: '',
    loadError: '',
    loaded: false,
    loadSeq: 0,
    loadAbort: null,
    destroyed: false,
    AbortController,
    loadErrorText: String,
    recapRequest: () => req.promise,
  });
  const pRm = rm.load();
  rm.destroyed = true;
  rm.loadAbort.abort();
  req.resolve({ whisper_executable: 'stale' });
  await pRm;
  assert.equal(rm.loaded, false);

  const dates = deferred<{ providers: Record<string, unknown> }>();
  const aa = componentFunctions(src('modules/settings/AgentAccounts.svelte'), ['loadDates'], {
    fetched: null,
    failed: false,
    datesSeq: 0,
    datesAbort: null,
    destroyed: false,
    AbortController,
    api: { get: () => dates.promise },
  });
  const pAa = aa.loadDates();
  aa.destroyed = true;
  aa.datesAbort.abort();
  dates.resolve({ providers: { claude: {} } });
  await pAa;
  assert.equal(aa.fetched, null);

  const delUrls: string[] = [];
  const sn = componentFunctions(src('modules/settings/SessionNames.svelte'), ['deleteTheme', 'busy'], {
    resp: { active: 'none', themes: [{ id: 'theme/1', label: 'T', capacity: 1 }] },
    loading: false,
    saving: false,
    creating: false,
    deleting: null,
    loadError: '',
    plural: () => '1 name',
    loadErrorText: String,
    confirmer: { ask: async () => true },
    toasts: { success: () => {}, error: assert.fail },
    load: async () => {},
    api: { del: async (u: string) => { delUrls.push(u); } },
  });
  await sn.deleteTheme({ id: 'theme/1', label: 'T', capacity: 1 });
  assert.equal(delUrls[0], '/name-themes/theme%2F1');
});

// 18. Workflows & CanvasPanel URL path encoding verification
test('workflowActions encodes workspace and workflow IDs in API paths', async () => {
  const calls: string[] = [];
  const mod = loadSource(src('modules/workflows/list/workflowActions.ts'), {
    './credentialBindings': loadSource(src('modules/workflows/list/credentialBindings.ts'), {}),
    '../../../lib/api/client': {
      api: {
        post: async (u: string) => { calls.push(`POST ${u}`); return { id: 'wf2' }; },
        get: async (u: string) => {
          calls.push(`GET ${u}`);
          return u.includes('/runs') ? [] : { id: 'wf/1', name: 'N', description: '', graph: { nodes: [], edges: [] } };
        },
        del: async (u: string) => { calls.push(`DEL ${u}`); },
      },
      ApiError: Error,
    },
    '../../../lib/api/scheduledTasks': { scheduledTasksApi: { list: async () => [] } },
    '../../../lib/api/workflows': { patchWorkflow: async () => ({}) },
    '../../../lib/confirm.svelte': { confirmer: { ask: async () => true } },
    '../../../lib/stores/auth.svelte': { auth: { can: () => false } },
    '../../../lib/toast.svelte': { toasts: { success: () => {}, error: assert.fail } },
    '../../../lib/toastError': { toastError: assert.fail },
    '../scheduledBy': { canSeeScheduledBy: () => false },
  });

  await mod.createBlankWorkflow('ws/a');
  await mod.duplicateWorkflow('ws/a', { id: 'wf/1', name: 'N' });
  await mod.deleteWorkflow({ id: 'wf/1', name: 'N' });
  assert.equal(calls[0], 'POST /workspaces/ws%2Fa/workflows');
  assert.equal(calls[1], 'GET /workflows/wf%2F1');
  assert.equal(calls[2], 'POST /workspaces/ws%2Fa/workflows');
  assert.equal(calls[3], 'GET /workflows/wf%2F1/runs?summary=true');
  assert.equal(calls[4], 'DEL /workflows/wf%2F1');
});

// 19. ManualTrigger.svelte — copyMtSlack clears previous timer on repeat clicks
test('ManualTrigger.copyMtSlack clears previous reset timer on repeat copy', async () => {
  const cleared: unknown[] = [];
  let nextId = 1;
  const s = componentFunctions(src('modules/workflows/inspector/ManualTrigger.svelte'), ['copyMtSlack'], {
    mtCopied: false,
    mtSlackSnippet: '@otto',
    copyTimer: null,
    copyTextOrThrow: async () => {},
    toasts: { error: assert.fail },
    setTimeout: () => nextId++,
    clearTimeout: (id: unknown) => cleared.push(id),
  });

  await s.copyMtSlack();
  await s.copyMtSlack();
  assert.equal(cleared.length, 1);
  assert.equal(cleared[0], 1);
  assert.equal(s.copyTimer, 2);
});
