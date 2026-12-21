import { test } from 'node:test';
import assert from 'node:assert/strict';
import { componentFunctions } from './componentFunctions.ts';
import { deferred } from './sourceHarness.ts';

function context() {
  const messages: string[] = [];
  const c = componentFunctions(new URL('../src/modules/settings/ContextSoul.svelte', import.meta.url),
    ['materialize', 'toggleAllSkills', 'load', 'retrySkills', 'retrySouls'], {
      generation: 0, wsId: 'a', canMaterialize: true, materializing: null, cfg: null,
      skills: [{ name: 'old' }], souls: [{ name: 'old' }], allSkills: true, selectedSkills: new Set(),
      skillsLoading: false, soulsLoading: false, skillsError: '', soulsError: '',
      loading: false, saving: false, error: '', loadError: '', accept() {}, loadErrorText: String,
      toasts: { success: (s: string) => messages.push(s) }, toastError: (s: string) => messages.push(s),
      contextApi: {
        getWorkspaceContext: async () => ({}),
        listSkills: async () => { throw Error('offline'); },
        listSouls: async () => { throw Error('offline'); },
      },
    });
  return { c, messages };
}

test('failed library reads cannot turn all skills into an empty or stale selection on the next save', async () => {
  const { c } = context();
  await c.load('a');
  c.toggleAllSkills(false);
  assert.equal(c.allSkills, true);
  assert.equal(c.souls.length, 0);
  c.contextApi.listSkills = async () => [{ name: 'new' }];
  await c.retrySkills();
  c.toggleAllSkills(false);
  assert.deepEqual([...c.selectedSkills], ['new']);
});

test('switching workspaces during a library retry keeps the next workspace retryable', async () => {
  const { c } = context();
  const gate = deferred<object[]>();
  c.contextApi.listSkills = c.contextApi.listSouls = () => gate.promise;
  const pending = Promise.all([c.retrySkills(), c.retrySouls()]);
  c.contextApi.listSkills = c.contextApi.listSouls = async () => { throw Error('offline'); };
  await c.load(c.wsId = 'b');
  gate.resolve([{ name: 'old' }]);
  await pending;
  assert.deepEqual([c.skillsLoading, c.soulsLoading], [false, false]);
  assert.deepEqual([c.skillsError, c.soulsError], ['Error: offline', 'Error: offline']);
});

test('a previous workspace context write cannot notify or unlock another workspace’s pending write', async () => {
  const { c, messages } = context();
  const first = deferred<object>();
  const second = deferred<object>();
  c.contextApi.materialize = (id: string) => id === 'a' ? first.promise : second.promise;
  const one = c.materialize('codex');
  await c.load(c.wsId = 'b');
  const two = c.materialize('claude');
  first.resolve({ provider_results: [{ provider: 'codex', files_written: ['old'] }] });
  await one;
  assert.deepEqual(messages, []);
  assert.equal(c.materializing, 'claude');
  second.resolve({ provider_results: [{ provider: 'claude', files_written: ['new'] }] });
  await two;
  assert.deepEqual(messages, ['Materialized claude']);
  assert.equal(c.materializing, null);
});

test('OT-07.06: ContextSoul loads and persists request budget reserve via budget API and restores on refresh', async () => {
  let storedReserve = 2048;
  const savedBudgets: Array<Record<string, unknown>> = [];
  const baseCfg = {
    skills: null, soul: null, extra_context_md: 'Rule A', goal_md: '', memory_md: '',
    decisions_md: '', references: [], artifacts: [], context_version: 1,
    include_memory: true, include_repo_map: false, thread_context_providers: [],
  };
  const c = componentFunctions(
    new URL('../src/modules/settings/ContextSoul.svelte', import.meta.url),
    ['load', 'save', 'accept', 'draftKey'],
    {
      generation: 0, wsId: 'ws-budget', editing: true, loading: false, saving: false,
      error: '', loadError: '', skillsError: '', soulsError: '', skillsLoading: false,
      soulsLoading: false, skills: [], souls: [], materializing: null, cfg: null,
      references: '', artifacts: '', allSkills: true, selectedSkills: new Set(),
      savedKey: '', dirty: false, diagRefreshSeq: 0,
      DEFAULT_CONTEXT_WINDOW_TOKENS: 128000,
      DEFAULT_MIN_USER_REQUEST_TOKENS: 4000,
      DEFAULT_RESPONSE_HEADROOM_TOKENS: 4096,
      contextWindowTokens: 128000,
      minUserRequestTokens: 4000,
      responseHeadroomTokens: 4096,
      lines: (t: string) => t.split('\n').map((s: string) => s.trim()).filter(Boolean),
      loadErrorText: String,
      toasts: { success: () => {}, error: () => {} },
      contextApi: {
        getWorkspaceContext: async () => ({ ...baseCfg }),
        listSkills: async () => [],
        listSouls: async () => [],
        updateWorkspaceContext: async (_id: string, body: Record<string, unknown>) => ({
          ...baseCfg,
          ...body,
          context_version: 2,
        }),
      },
      contextMemoryApi: {
        getRequestBudget: async () => ({
          request_budget: {
            context_window_tokens: 128000,
            min_user_request_tokens: storedReserve,
            response_headroom_tokens: 4096,
          },
        }),
        putRequestBudget: async (_id: string, budget: { min_user_request_tokens: number }) => {
          savedBudgets.push(budget as Record<string, unknown>);
          storedReserve = budget.min_user_request_tokens;
          return { request_budget: budget };
        },
      },
    },
  );

  // 1. Initial load hydrates persisted reserve (2048).
  await c.load('ws-budget');
  assert.equal(c.minUserRequestTokens, 2048);
  const keyBefore = c.draftKey(c.cfg);

  // 2. Editing reserve changes draftKey (marks form dirty) and save() persists it.
  c.minUserRequestTokens = 6144;
  assert.notEqual(c.draftKey(c.cfg), keyBefore);
  c.dirty = true;
  await c.save();
  assert.equal(savedBudgets.length, 1);
  assert.equal(savedBudgets[0].min_user_request_tokens, 6144);

  // 3. Refresh restores saved 6144 (not the default 4000).
  c.minUserRequestTokens = 4000;
  await c.load('ws-budget');
  assert.equal(c.minUserRequestTokens, 6144);
});

test('OT-07.04/05/10/17: ContextDiagnostics fetches server comparison, viewer memory breakdown, 4 KiB ref disclosure, and per-provider skips', async () => {
  const auditCalls: Array<Record<string, unknown>> = [];
  const compareCalls: Array<Record<string, unknown>> = [];

  const diag = componentFunctions(
    new URL('../src/modules/settings/ContextDiagnostics.svelte', import.meta.url),
    ['requestedAuditProviders', 'refreshDiagnostics'],
    {
      wsId: 'ws-1',
      previewProvider: 'claude',
      compareWithProvider: 'codex',
      providers: ['claude', 'codex'],
      minUserRequestTokens: 4000,
      contextWindowTokens: 128000,
      responseHeadroomTokens: 4096,
      audit: null,
      comparison: null,
      loading: false,
      diagError: '',
      reqSeq: 0,
      loadErrorText: String,
      contextMemoryApi: {
        auditWorkspaceContext: async (_ws: string, req: Record<string, unknown>) => {
          auditCalls.push(req);
          const isCodex = req.provider === 'codex';
          return {
            token_breakdown: {
              workspace_id: 'ws-1',
              provider: req.provider,
              total_tokens: 420,
              budget_tokens: 119904,
              over_budget_tokens: 0,
              sections: [
                { section_id: 'workspace_decisions', label: 'Decisions', category: 'decisions', bytes: 120, lines: 4, estimated_tokens: 30, share_pct: 7.1, optional: false, truncated: false },
                { section_id: 'memory_brief', label: 'Workspace Memory Brief', category: 'memory', bytes: 800, lines: 12, estimated_tokens: 200, share_pct: 47.6, optional: true, truncated: false },
              ],
            },
            reference_contributions: isCodex
              ? [
                  { workspace_id: 'ws-1', reference: 'docs/arch.md', mode: 'path_only', path_only: true, inlined_bytes: 0, reason: 'Path only' },
                  { workspace_id: 'ws-1', reference: 'CONTEXT.md', mode: 'path_only', path_only: true, inlined_bytes: 0, reason: 'Block (4210 bytes) exceeds Codex 4096-byte inline cap' },
                ]
              : [
                  { workspace_id: 'ws-1', reference: 'docs/arch.md', mode: 'path_only', path_only: true, inlined_bytes: 0, reason: 'Path only' },
                ],
            duplicate_skill_rules: { skills_scanned: [], duplicates: [], total_redundant_tokens: 0 },
            provider_skips: [
              { workspace_id: 'ws-1', provider: 'claude', skipped_entirely: false, skipped_items: [], delivery_mechanism: 'append_system_prompt_file', recommendation: 'All delivered.' },
              {
                workspace_id: 'ws-1',
                provider: 'codex',
                skipped_entirely: false,
                skipped_items: [{ item_kind: 'inline_instructions', label: 'Inline developer_instructions', reason: 'Codex index exceeds 4096-byte cap' }],
                delivery_mechanism: 'codex_file_pointer',
                recommendation: 'Keep under 4 KiB.',
              },
            ],
          };
        },
        compareProviders: async (_ws: string, req: Record<string, unknown>) => {
          compareCalls.push(req);
          return {
            workspace_id: 'ws-1',
            left: {
              workspace_id: 'ws-1', cwd: '/repo', provider: req.left_provider, skipped: false,
              delivery_mode: 'append_system_prompt_file', context_version: 2, total_tokens: 420, total_lines: 1000, bundle_hash: 'aaa',
              items: [
                { index: 1, section_id: 'workspace_decisions', title: 'Decisions', category: 'decisions', origin: 'ws', scope: 'ws', delivery_channel: 'CONTEXT.md', optional: false, included: true, line_count: 10, byte_count: 120, estimated_tokens: 30, stale: true, stale_reason: 'last launched bundle v1 lags saved workspace context v2' },
                { index: 2, section_id: 'references', title: 'References', category: 'refs', origin: 'ws', scope: 'ws', delivery_channel: 'CONTEXT.md', optional: true, included: false, line_count: 0, byte_count: 0, estimated_tokens: 0, stale: false, stale_reason: 'omitted by 1000-line context budget' },
              ],
            },
            right: {
              workspace_id: 'ws-1', cwd: '/repo', provider: req.right_provider, skipped: false,
              delivery_mode: 'codex_file_pointer', context_version: 2, total_tokens: 420, total_lines: 1000, bundle_hash: 'bbb',
              items: [
                { index: 1, section_id: 'workspace_decisions', title: 'Decisions', category: 'decisions', origin: 'ws', scope: 'ws', delivery_channel: 'CONTEXT.md', optional: false, included: true, line_count: 10, byte_count: 120, estimated_tokens: 30, stale: false },
              ],
            },
            differences: [{ section_id: 'references', left_index: 2, right_index: null, detail: 'Omitted past 1,000-line cap' }],
          };
        },
      },
    },
  );

  // 1. Previewing Claude: STILL reports Codex > 4 KiB skip from per-provider server audit (OT-07.17),
  //    includes memory_brief in token breakdown (OT-07.05), and carries stale launch + omitted line-cap item (OT-07.04).
  await diag.refreshDiagnostics();
  assert.equal(auditCalls.length, 1);
  assert.equal(auditCalls[0].provider, 'claude');
  assert.ok((auditCalls[0].providers as string[]).includes('codex'));
  assert.ok(diag.audit.token_breakdown.sections.some((s: { section_id: string }) => s.section_id === 'memory_brief'));
  assert.equal(diag.comparison.left.items[0].stale, true);
  assert.match(diag.comparison.left.items[0].stale_reason, /v1 lags.*v2/);
  assert.equal(diag.comparison.left.items[1].included, false);
  const codexSkip = diag.audit.provider_skips.find((d: { provider: string }) => d.provider === 'codex');
  assert.ok(codexSkip.skipped_items.some((i: { item_kind: string }) => i.item_kind === 'inline_instructions'));
  assert.ok(!diag.audit.reference_contributions.some((r: { reference: string }) => r.reference === 'CONTEXT.md'));

  // 2. Switching displayed provider to Codex fetches Codex reference_contributions (showing 4 KiB path-only warning, OT-07.10).
  diag.previewProvider = 'codex';
  await diag.refreshDiagnostics();
  assert.equal(auditCalls.length, 2);
  assert.equal(auditCalls[1].provider, 'codex');
  assert.ok(
    diag.audit.reference_contributions.some(
      (r: { reference: string; path_only: boolean }) => r.reference === 'CONTEXT.md' && r.path_only,
    ),
  );
  assert.equal(compareCalls[1].left_provider, 'codex');
});
