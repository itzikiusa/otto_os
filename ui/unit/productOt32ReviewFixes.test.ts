// Regression tests for ALL Round 1 review findings in Area OT-32 (OT-32.01..OT-32.26).
// Exercises real TypeScript helpers and Svelte component functions without reading
// raw .svelte source text for string assertions.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { componentFunctions } from './componentFunctions.ts';
import { loadSource } from './sourceHarness.ts';
import {
  applyConflictChoices,
  conflictSectionLabels,
  mergeRequiresManualReview,
  publishConflictMessage,
  type StoryMergeResult,
} from '../src/modules/product/publishConflict.ts';
import {
  availableRepoBranches,
  buildGroundedTurnPayload,
  defaultApprovedAttachmentIds,
} from '../src/modules/product/chatGrounding.ts';

const apiCalls: [string, string, unknown][] = [];
const mockApi = {
  api: {
    get: async (path: string) => {
      apiCalls.push(['GET', path, null]);
      return { ok: true };
    },
    post: async (path: string, body: unknown) => {
      apiCalls.push(['POST', path, JSON.parse(JSON.stringify(body ?? null))]);
      return { ok: true };
    },
  },
};

const terminologyLifecycle = loadSource(
  new URL('../src/modules/product/intelligence/terminologyLifecycle.ts', import.meta.url),
  { '../../../lib/api/client': mockApi },
);
const storyQuality = loadSource(
  new URL('../src/modules/product/intelligence/storyQuality.ts', import.meta.url),
  { '../../../lib/api/client': mockApi, './terminologyLifecycle': terminologyLifecycle },
);
const discoveryIntel = loadSource(
  new URL('../src/modules/product/intelligence/discoveryIntel.ts', import.meta.url),
  { '../../../lib/api/client': mockApi, './storyQuality': storyQuality },
);
const issuePreflight = loadSource(
  new URL('../src/modules/product/intelligence/issuePreflight.ts', import.meta.url),
  { '../../../lib/api/client': mockApi },
);
const deliveryIntel = loadSource(
  new URL('../src/modules/product/intelligence/deliveryIntel.ts', import.meta.url),
  { '../../../lib/api/client': mockApi, './storyQuality': storyQuality },
);

test('OT-32.01 & OT-32.03: PlanTab loads plan impact + provenance and records content-bound owner decisions', async () => {
  const impactCalls: string[] = [];
  const provCalls: string[] = [];
  const confirmCalls: Array<{ sid: string; req: unknown }> = [];

  const tab = componentFunctions(
    new URL('../src/modules/product/PlanTab.svelte', import.meta.url),
    ['loadPlanGuards', 'decideAssumption'],
    {
      guardSeq: 0,
      impactLoading: false,
      provenanceLoading: false,
      planImpact: null,
      provenance: null,
      assumptionNotes: { 'ASSUMP-deadbeef': 'Approved 50k cap for launch' },
      confirmingId: null,
      story: { id: 'story-42' },
      product: {
        selectedId: 'story-42',
        captureSelection: () => () => true,
      },
      fetchPlanImpact: async (sid: string) => {
        impactCalls.push(sid);
        return {
          has_changes: true,
          changes: [{ id: 'AC-1', section: 'AC', kind: 'modified', changed_terms: ['3'] }],
          tasks: [],
          tests: [],
          designs: [],
          unmapped_added_requirements: [],
          summary: {
            requirement_changes: 1,
            unchanged_tasks: 1,
            impacted_tasks: 0,
            needs_replan_tasks: 1,
            preserved_task_approvals: 1,
            affected_tests: 1,
            preserved_test_approvals: 1,
            affected_designs: 0,
            preserved_design_approvals: 0,
            unmapped_added_requirements: 0,
          },
        };
      },
      fetchStoryProvenance: async (sid: string) => {
        provCalls.push(sid);
        return {
          items: [
            {
              id: 'ASSUMP-deadbeef',
              text: 'Cap CSV exports at 50000 rows per request.',
              mandatory: true,
              classification: 'agent_assumption',
              confirmation: 'pending_confirmation',
              source_refs: [],
            },
          ],
          ready_to_start: false,
          blocking_assumption_ids: ['ASSUMP-deadbeef'],
          summary: {
            total: 1,
            supported_count: 0,
            assumption_count: 1,
            confirmed_assumption_count: 0,
            unconfirmed_mandatory_count: 1,
          },
        };
      },
      confirmStoryAssumption: async (sid: string, req: unknown) => {
        confirmCalls.push({ sid, req });
        return {
          items: [],
          ready_to_start: true,
          blocking_assumption_ids: [],
          summary: {
            total: 1,
            supported_count: 0,
            assumption_count: 1,
            confirmed_assumption_count: 1,
            unconfirmed_mandatory_count: 0,
          },
        };
      },
      toasts: { success() {}, warn() {}, info() {} },
      toastError() {},
    },
  );

  await tab.loadPlanGuards('story-42');
  assert.deepEqual(impactCalls, ['story-42']);
  assert.deepEqual(provCalls, ['story-42']);
  assert.equal(tab.planImpact.has_changes, true);
  assert.equal(tab.provenance.ready_to_start, false);

  await tab.decideAssumption('ASSUMP-deadbeef', 'Cap CSV exports at 50000 rows per request.', true);
  assert.equal(confirmCalls.length, 1);
  assert.deepEqual(JSON.parse(JSON.stringify(confirmCalls[0])), {
    sid: 'story-42',
    req: {
      criterion_id: 'ASSUMP-deadbeef',
      criterion_text: 'Cap CSV exports at 50000 rows per request.',
      decision_note: 'Approved 50k cap for launch',
      confirmed: true,
    },
  });
  assert.equal(tab.provenance.ready_to_start, true);
});

test('OT-32.02: RewriteTab fetches merge preview for disjoint edits and requires explicit resolution on conflict', async () => {
  const autoMergedPreview: StoryMergeResult = {
    status: 'auto_merged',
    has_conflicts: false,
    requires_review: false,
    can_auto_publish: true,
    merged: { title: 'Checkout', body_md: 'Local paragraph 1\n\nRemote disjoint paragraph 2' },
    field_decisions: [],
    body_merge: {
      status: 'auto_merged',
      merged_md: 'Local paragraph 1\n\nRemote disjoint paragraph 2',
      conflicts: [],
      auto_merged_local: 1,
      auto_merged_remote: 1,
      convergent_edits: 0,
    },
    summary: 'Auto-merged 1 local and 1 remote paragraph',
  };

  const reviewedPayloads: Array<{ what: string; note: string | null }> = [];
  const publishedCalls: Array<{ path: string; body: unknown }> = [];
  const publishedIds: string[] = [];

  const disjointTab = componentFunctions(
    new URL('../src/modules/product/RewriteTab.svelte', import.meta.url),
    ['publish', 'submitPublishVersion'],
    {
      suggestedVersion: { id: 'v2', story_id: 's1', version_no: 2, body_md: 'Local paragraph 1' },
      activeRewriteMd: 'Local paragraph 1',
      restoredRewriteMd: null,
      publishing: false,
      loadingMergePreview: false,
      mergePreview: null,
      conflictChoices: {},
      story: { source_kind: 'jira', url: 'https://acme.atlassian.net/browse/PAY-1' },
      source: { kind: 'source', version_no: 1 },
      targetShort: 'PAY-1',
      targetLabel: 'Jira PAY-1 “Checkout”',
      targetNoun: 'description',
      api: {
        post: async (path: string, body: unknown) => {
          publishedCalls.push({ path, body });
          return { ok: true };
        },
      },
      product: {
        selectedId: 's1',
        versions: [],
        captureSelection: () => () => true,
        publishVersion: async (id: string) => {
          publishedIds.push(id);
        },
        refresh: async () => {},
      },
      fetchMergePreview: async () => ({
        ...autoMergedPreview,
        remote_body_md: 'Base paragraph 1\n\nRemote disjoint paragraph 2',
      }),
      mergeRequiresManualReview,
      conflictSectionLabels,
      publishConflictMessage,
      publishReview: {
        ask: async (req: { what: string; note: string | null }) => {
          reviewedPayloads.push({ what: req.what, note: req.note });
          return true;
        },
      },
      suggestionIsStale: () => false,
      STALE_SUGGESTION: 'Stale',
      confirmer: { ask: async () => false },
      initialLoad: async () => {},
      toasts: { success() {}, warn() {}, info() {} },
      toastError() {},
    },
  );

  await disjointTab.publish();
  assert.equal(reviewedPayloads.length, 1);
  assert.equal(
    reviewedPayloads[0].what,
    'Local paragraph 1\n\nRemote disjoint paragraph 2',
    'disjoint remote text must appear in the confirmed publish text',
  );
  assert.match(reviewedPayloads[0].note ?? '', /Remote disjoint changes were merged/);
  assert.equal(publishedCalls.length, 1);
  assert.equal(publishedCalls[0].path, '/product/versions/v2/publish');
  assert.deepEqual(JSON.parse(JSON.stringify(publishedCalls[0].body)), {
    body_md: 'Local paragraph 1\n\nRemote disjoint paragraph 2',
    reviewed_remote_body_md: 'Base paragraph 1\n\nRemote disjoint paragraph 2',
  });

  // Conflicting paragraph: must NOT call publishReview or publishVersion until resolved!
  const conflictPreview: StoryMergeResult = {
    status: 'conflicts_require_review',
    has_conflicts: true,
    requires_review: true,
    can_auto_publish: false,
    merged: {
      title: 'Checkout',
      body_md: '<<<<<<< LOCAL\nLocal limit: 3\n=======\nRemote limit: 5\n>>>>>>> REMOTE',
    },
    field_decisions: [],
    body_merge: {
      status: 'conflicts_require_review',
      merged_md: '<<<<<<< LOCAL\nLocal limit: 3\n=======\nRemote limit: 5\n>>>>>>> REMOTE',
      conflicts: [
        {
          id: 'hunk-1',
          section: 'Security',
          base: 'Limit: 10',
          local: 'Local limit: 3',
          remote: 'Remote limit: 5',
          start_block: 0,
        },
      ],
      auto_merged_local: 0,
      auto_merged_remote: 0,
      convergent_edits: 0,
    },
    summary: '1 conflict in Security',
    remote_body_md: 'Remote limit: 5',
  };

  reviewedPayloads.length = 0;
  publishedCalls.length = 0;
  publishedIds.length = 0;
  const conflictTab = componentFunctions(
    new URL('../src/modules/product/RewriteTab.svelte', import.meta.url),
    ['publish', 'submitPublishVersion'],
    {
      suggestedVersion: { id: 'v2', story_id: 's1', version_no: 2, body_md: 'Local limit: 3' },
      activeRewriteMd: 'Local limit: 3',
      restoredRewriteMd: null,
      publishing: false,
      loadingMergePreview: false,
      mergePreview: null,
      conflictChoices: {},
      story: { source_kind: 'jira', url: 'https://acme.atlassian.net/browse/PAY-1' },
      source: { kind: 'source', version_no: 1 },
      targetShort: 'PAY-1',
      targetLabel: 'Jira PAY-1 “Checkout”',
      targetNoun: 'description',
      api: {
        post: async (path: string, body: unknown) => {
          publishedCalls.push({ path, body });
          return { ok: true };
        },
      },
      product: {
        selectedId: 's1',
        versions: [],
        captureSelection: () => () => true,
        publishVersion: async (id: string) => {
          publishedIds.push(id);
        },
        refresh: async () => {},
      },
      fetchMergePreview: async () => conflictPreview,
      mergeRequiresManualReview,
      conflictSectionLabels,
      publishConflictMessage,
      publishReview: {
        ask: async (req: { what: string; note: string | null }) => {
          reviewedPayloads.push({ what: req.what, note: req.note });
          return true;
        },
      },
      suggestionIsStale: () => false,
      STALE_SUGGESTION: 'Stale',
      confirmer: { ask: async () => false },
      initialLoad: async () => {},
      toasts: { success() {}, warn() {}, info() {} },
      toastError() {},
    },
  );

  await conflictTab.publish();
  assert.equal(publishedIds.length, 0, 'overlapping conflict must block direct publish');
  assert.equal(publishedCalls.length, 0);
  assert.equal(reviewedPayloads.length, 0);
  assert.equal(conflictTab.mergePreview.has_conflicts, true);

  // Unresolved hunk keeps allResolved false; choosing 'both' produces clean resolved text.
  assert.equal(applyConflictChoices(conflictPreview, {}).allResolved, false);
  const resolved = applyConflictChoices(conflictPreview, { 'hunk-1': 'both' });
  assert.equal(resolved.allResolved, true);
  assert.equal(resolved.resolvedMd, 'Local limit: 3\n\nRemote limit: 5');

  // Explicit publish with resolved text posts exact resolved body + reviewed remote revision (OT-32.02).
  await conflictTab.publish(resolved.resolvedMd);
  assert.equal(reviewedPayloads.length, 1);
  assert.equal(reviewedPayloads[0].what, 'Local limit: 3\n\nRemote limit: 5');
  assert.equal(publishedCalls.length, 1);
  assert.equal(publishedCalls[0].path, '/product/versions/v2/publish');
  assert.deepEqual(JSON.parse(JSON.stringify(publishedCalls[0].body)), {
    body_md: 'Local limit: 3\n\nRemote limit: 5',
    reviewed_remote_body_md: 'Remote limit: 5',
  });
  assert.equal(publishedIds.length, 0, 'must not fall back to ID-only publish for resolved conflict');
});

test('OT-32.04, OT-32.08, OT-32.14 & OT-32.19: ChatTab loads questions & full reviewed version on direct entry', async () => {
  const loaded: string[] = [];
  const fullVersions: Record<string, { id: string; version_no: number; kind: string; body_md: string; change_notes?: string }> = {
    v1: { id: 'v1', version_no: 1, kind: 'source', body_md: '## Security\nOriginal reviewed rules', change_notes: 'Stakeholder review' },
    v2: { id: 'v2', version_no: 2, kind: 'suggested', body_md: '## Security\nUpdated rules with note' },
  };
  const tab = componentFunctions(
    new URL('../src/modules/product/ChatTab.svelte', import.meta.url),
    ['load', 'loadReviewedAndSuggestedBodies'],
    {
      loadSeq: 0,
      destroyed: false,
      loading: false,
      loadError: null,
      earlierError: null,
      threads: [],
      earlier: [],
      open: null,
      showEarlier: false,
      reviewedBaselineMd: '',
      reviewedBaselineLabel: 'Last stakeholder review',
      latestSuggestedMd: '',
      remoteRevisionMd: null,
      CHAT_COLLATOR: new Intl.Collator(),
      loadErrorText: String,
      product: {
        selectedId: 's1',
        versions: [
          // Intentionally empty body_md matching list_versions summary projection!
          { id: 'v1', version_no: 1, kind: 'source', body_md: '', change_notes: 'Stakeholder review' },
          { id: 'v2', version_no: 2, kind: 'suggested', body_md: '', change_notes: null },
        ],
        captureSelection: () => () => true,
        listRefinementThreads: async () => [{ id: 't1', title: 'Discovery', status: 'active', updated_at: '2026-12-20T10:00:00Z' }],
        listDiscoveryChats: async () => [],
        loadQuestions: async () => { loaded.push('questions'); },
        loadNotes: async () => { loaded.push('notes'); },
        loadVersions: async () => { loaded.push('versions'); },
        getVersion: async (id: string) => {
          loaded.push(`version:${id}`);
          return fullVersions[id];
        },
      },
    },
  );

  await tab.load();
  await new Promise((r) => setTimeout(r, 10));
  assert.ok(loaded.includes('questions'), 'ChatTab must load questions on direct entry (OT-32.14)');
  assert.ok(loaded.includes('notes'), 'ChatTab must load notes on direct entry so redacted preview includes sensitive notes (OT-32.22)');
  assert.ok(loaded.includes('versions'), 'ChatTab must load versions on direct entry (OT-32.08)');
  assert.ok(loaded.includes('version:v1'), 'ChatTab must fetch full reviewed body by ID');
  assert.equal(tab.reviewedBaselineMd, '## Security\nOriginal reviewed rules');
  assert.equal(tab.latestSuggestedMd, '## Security\nUpdated rules with note');
});

test('OT-32.05: must vs must not negation handling works in single draft and across revisions', () => {
  const single = `## AC
- AC-1: Customers must download invoices
- AC-2: Customers must not download invoices`;
  const pairsSingle = storyQuality.findMutuallyExclusiveExamples(single, null);
  assert.equal(pairsSingle.length, 1);
  assert.equal(pairsSingle[0].conflict_axis, 'mandatory_vs_prohibited');

  const pairsCross = storyQuality.findMutuallyExclusiveExamples(
    '- AC-1: Customers must download invoices',
    '- AC-2: Customers must not download invoices',
  );
  assert.equal(pairsCross.length, 1);
  assert.equal(pairsCross[0].example_a_source, 'local_draft');
  assert.equal(pairsCross[0].example_b_source, 'remote_revision');
});

test('OT-32.06: shared undefined term across sibling stories is flagged unless defined by sibling', () => {
  const p = { key: 'PAY-101', title: 'Hold', body_md: 'Hold funds until KYB completes.' };
  const sibUndefined = [{ key: 'PAY-102', title: 'Release', body_md: 'Release funds after KYB clears.' }];
  const found = storyQuality.findUndefinedDomainTerms(p, sibUndefined);
  assert.ok(found.some((t: { term: string; story_count: number }) => t.term === 'KYB' && t.story_count === 2));

  const sibDefined = [
    { key: 'PAY-102', title: 'Release', body_md: 'KYB (Know Your Business) clears before payout.' },
  ];
  const definedCheck = storyQuality.findUndefinedDomainTerms(p, sibDefined);
  assert.ok(!definedCheck.some((t: { term: string }) => t.term === 'KYB'));
});

test('OT-32.07: unresolved and not done cross-team tickets remain blockers', () => {
  const draft = `- Blocked by PAY-401 (unresolved)\n- Waiting on INFRA-202 (not done)\n- Completed SEC-99 (resolved)`;
  const report = issuePreflight.analyzeExternalTeamDependencies('APP-100', [], draft, null);
  assert.equal(report.has_unresolved_external_blockers, true);
  assert.equal(report.unresolved_other_team_count, 2);
  assert.equal(report.resolved_count, 1);
  const pay = report.dependencies.find((d: { ticket_key: string }) => d.ticket_key === 'PAY-401');
  assert.equal(pay.resolved, false);
  assert.equal(pay.blocking, true);
});

test('OT-32.09: list-item heading `- ## Approval rules` is flagged as degraded in ADF preview', () => {
  const preview = issuePreflight.previewJiraFormattingLossLocal('- ## Approval rules\n');
  assert.equal(preview.safe_to_publish_lossless, false);
  assert.ok(
    preview.losses.some(
      (l: { construct: string; location: string }) =>
        l.construct === 'nested_heading' && l.location === 'list item',
    ),
  );
});

test('OT-32.11: JiraIssueEditor preflights required transition fields before confirmation and never submits incomplete updates', async () => {
  const applied: string[] = [];
  const confirms: string[] = [];
  const warnings: string[] = [];

  const mod = loadSource(
    new URL('../src/modules/product/jira/issueEditorState.svelte.ts', import.meta.url),
    {
      '../../../lib/api/issues': {
        applyTransition: async (_acc: string, _key: string, tid: string) => {
          applied.push(tid);
        },
        transitions: async () => [],
        assignableUsers: async () => [],
        editMeta: async () => [],
      },
      '../../../lib/confirmOutward': {
        confirmOutward: async (req: { title: string }) => {
          confirms.push(req.title);
          return true;
        },
      },
      '../../../lib/contextmenu.svelte': { ctxMenu: { show() {} } },
      '../../../lib/loadError': { loadErrorText: String },
      '../../../lib/inlineEdit': { refocusEditTrigger() {} },
      '../../../lib/toastError': { toastError() {} },
      '../../../lib/toast.svelte': {
        toasts: {
          info() {},
          warn(t: string, b?: string) {
            warnings.push(`${t}: ${b ?? ''}`);
          },
        },
      },
      '../intelligence/issuePreflight': issuePreflight,
    },
  );

  let fullIssue: Record<string, unknown> = {
    status: 'In Discovery',
    priority: 'High',
    assignee: null,
    labels: [],
    fields: [],
  };

  const editor = new mod.JiraIssueEditor({
    issue: () => ({ id: 's1', account_id: 'acc-1', source_key: 'APP-41', title: 'Checkout' }),
    full: () => fullIssue,
    setFull: (f: Record<string, unknown>) => {
      fullIssue = f;
    },
    isCurrent: () => true,
    reload: async () => {},
  });

  const transition41 = {
    id: '41',
    name: 'Ready for Dev',
    to_status: 'Ready for Dev',
    required_fields: [
      {
        key: 'customfield_10016',
        name: 'Story Points',
        required: true,
        schema_type: 'number',
        has_default_value: false,
      },
    ],
  };

  // Preview sends ZERO external updates and reports missing Story Points.
  const pre = editor.previewTransition(transition41);
  assert.equal(pre.ready_to_submit, false);
  assert.equal(pre.missing_fields[0].name, 'Story Points');
  assert.equal(applied.length, 0);
  assert.equal(confirms.length, 0);

  // Attempting applyTransition with missing Story Points blocks before confirmation & submit.
  await editor.applyTransition(transition41);
  assert.equal(applied.length, 0);
  assert.equal(confirms.length, 0);
  assert.ok(warnings[0].includes('Story Points'));

  // Providing Story Points satisfies preflight -> confirms and applies transition 41.
  fullIssue = {
    ...fullIssue,
    fields: [{ key: 'customfield_10016', name: 'Story Points', value: '5' }],
  };
  await editor.applyTransition(transition41);
  assert.equal(confirms.length, 1);
  assert.deepEqual(applied, ['41']);
});

test('OT-32.11: preflight reads Jira component lists and preserves single labels with commas', () => {
  const fields = issuePreflight.issueFieldValues({
    fields: [
      { key: 'components', name: 'Components', value: 'UI, API' },
      { key: 'fixVersions', name: 'Fix versions', value: 'Release, stable' },
    ],
  });
  const transition = {
    id: '1', name: 'Resolve', to_status: 'Resolved',
    required_fields: [
      { key: 'components', name: 'Components', schema_type: 'array', required: true,
        allowed_values: [{ id: '1', label: 'UI' }, { id: '2', label: 'API' }] },
      { key: 'fixVersions', name: 'Fix versions', schema_type: 'array', required: true,
        allowed_values: [{ id: '3', label: 'Release, stable' }] },
    ],
  };
  assert.equal(issuePreflight.checkTransitionRequiredFields(transition, fields).ready_to_submit, true);
  const invalid = issuePreflight.checkTransitionRequiredFields(transition, fields, { components: ['unknown'] });
  assert.equal(invalid.ready_to_submit, false);
  assert.equal(invalid.invalid_fields[0].key, 'components');
});

test('OT-32.15, OT-32.16, OT-32.17: exact AC-1 boundary, covered limit test, distinct count units', () => {
  // OT-32.15: AC-1 must not collapse with AC-10 or AC-11
  const split = storyQuality.suggestDeliverySplits(
    `- AC-1: Render dark mode chart palette for dashboard.\n- AC-10: Export payroll CSV ledger to SFTP nightly.`,
    `- AC-11: Send Slack escalation alert on webhook latency spike.`,
  );
  assert.equal(split.should_split, true);
  assert.equal(split.independent_cluster_count, 3);

  // OT-32.16: covered limit test is recognized
  const neg = storyQuality.findMissingNegativeTestCases(
    '- AC-1: Uploads must be at most 5 MB.',
    ['Reject 6 MB CSV with 413'],
  );
  assert.ok(!neg.missing_cases.some((c: { category: string }) => c.category === 'limit_exceeded'));

  // OT-32.17: files vs rows do not falsely collide, while KB vs MB still normalize
  assert.equal(
    storyQuality.detectNumericLimitConflicts(
      '- Upload accepts at most 2 files.\n- Example: importing 100 rows succeeds.',
    ).length,
    0,
  );
  assert.equal(
    storyQuality.detectNumericLimitConflicts(
      '- Maximum upload size is 10 MB.\n- Example: user uploads 15360 KB file and succeeds.',
    ).length,
    1,
  );
});

test('OT-32.18, OT-32.21, OT-32.22, OT-32.23, OT-32.24, OT-32.25: preflight, lifecycle reconciliation, inline code redaction, estimate metadata, tentative release notes, mixed blockers', () => {
  // OT-32.18
  const linked = deliveryIntel.extractLinkedSourceRefs('Cached body referencing RFC-402', 'APP-100');
  const access = deliveryIntel.checkSourceAccessGaps([
    { kind: 'jira', reference: 'APP-100', accessible: true, checked: true },
    ...linked,
    { kind: 'confluence_page', reference: 'RFC-403', accessible: false, http_status: 403, error_reason: 'Forbidden' },
  ]);
  assert.equal(access.ready_with_full_context, false);
  assert.ok(access.gaps.some((g: { reference: string; status: string }) => g.reference === 'RFC-402' && g.status === 'unknown'));
  assert.ok(access.gaps.some((g: { reference: string; status: string }) => g.reference === 'RFC-403' && g.status === 'permission_denied'));

  // OT-32.21
  const draftFax = '- [x] AC-1: Fax invoices';
  const life = terminologyLifecycle.classifyRequirementLifecycle(
    draftFax,
    '- ~~AC-1: Fax invoices~~ [withdrawn]',
  );
  assert.equal(life.completed.length, 0);
  assert.equal(life.withdrawn.length, 1);
  assert.equal(life.completion_pct_of_active_scope, 0);
  assert.equal(life.misclassified_warnings.length, 1);
  assert.equal(draftFax, '- [x] AC-1: Fax invoices');

  // OT-32.22
  const red = discoveryIntel.buildRedactedDiscoveryPreview(
    'Use `sk-secret1234567890` for API calls.',
    [{ title: 'Note', body: 'Codename Project Falcon' }],
    ['Project Falcon'],
  );
  assert.ok(!red.redacted_markdown.includes('sk-secret1234567890'));
  assert.ok(red.redacted_markdown.includes('`[REDACTED:SECRET_TOKEN#1]`'));
  assert.ok(!red.redacted_markdown.includes('Project Falcon'));
  assert.equal(red.original_draft_preserved, true);

  // OT-32.23
  const est = deliveryIntel.compareScopeEstimates(
    'Estimate: 5 points\n- AC-1: Export CSV.',
    'Estimate: 8 points\n- AC-1: Export CSV.\n- AC-2: Schedule SFTP.',
  );
  assert.equal(est.delta, 3);
  assert.equal(est.added_requirements, 1);

  // OT-32.24
  const rel = deliveryIntel.linkReleaseNotesToOutcomes(
    '- Export monthly invoices',
    'APP-100',
    '- [ ] AC-1: Export monthly invoices',
  );
  assert.equal(rel.links.length, 0);
  assert.equal(rel.tentative_links.length, 1);
  assert.equal(rel.delivered_outcome_coverage_pct, 0);

  // OT-32.25
  const admin = issuePreflight.evaluateAdminSetupOnly(
    '- [ ] Waiting on IAM provisioning',
    null,
    [],
    [{ rel: 'is blocked by', key: 'DB-12', summary: 'Run schema migration for ledger table', status: 'In Progress', issue_type: 'Task' }],
  );
  assert.equal(admin.waiting_only_on_admin_setup, false);
  assert.ok(admin.non_admin_blockers.length >= 1);
});

test('OT-32.20: RewriteTab restores user terminology locally without mutating sourceVersion', () => {
  const tab = componentFunctions(
    new URL('../src/modules/product/RewriteTab.svelte', import.meta.url),
    ['applyRestoredTerminology'],
    {
      sourceVersion: { id: 'v1', body_md: 'A Workspace Member approves payouts.' },
      suggestedVersion: { id: 'v2', body_md: 'A Team User approves payouts.' },
      restoredRewriteMd: null,
      toasts: { info() {} },
    },
  );
  tab.applyRestoredTerminology('A Workspace Member approves payouts.');
  assert.equal(tab.restoredRewriteMd, 'A Workspace Member approves payouts.');
  assert.equal(tab.sourceVersion.body_md, 'A Workspace Member approves payouts.');
  assert.equal(tab.suggestedVersion.body_md, 'A Team User approves payouts.');
});

test('OT-32.26: RefineChat grounding controls carry selected branch and explicit approved attachment allowlist', async () => {
  const branches = availableRepoBranches({
    cwd: '/repo',
    checked_out_branch: 'main',
    other_branches: ['feature/payments', 'main'],
    dirty: false,
    read_only: true,
    is_repo_bound: true,
  });
  assert.deepEqual(branches, ['main', 'feature/payments']);

  // Two unmarked mockups: neither is auto-approved until explicitly selected!
  const defaultsUnmarked = defaultApprovedAttachmentIds([
    { id: 'att-1', meta_json: null },
    { id: 'att-2', meta_json: null },
  ]);
  assert.deepEqual(defaultsUnmarked, []);

  // Explicitly approved mockup IS pre-selected; unapproved is excluded.
  const defaultsMarked = defaultApprovedAttachmentIds([
    { id: 'att-1', meta_json: JSON.stringify({ approved: true }) },
    { id: 'att-2', meta_json: JSON.stringify({ approved: false }) },
  ]);
  assert.deepEqual(defaultsMarked, ['att-1']);

  const payload = buildGroundedTurnPayload({
    body: 'Compare checkout rules',
    provider: 'claude',
    turnId: 'turn-9',
    branch: 'feature/payments',
    approvedAttachmentIds: ['att-1'],
  });
  assert.deepEqual(payload, {
    body: 'Compare checkout rules',
    provider: 'claude',
    model: undefined,
    turn_id: 'turn-9',
    branch: 'feature/payments',
    approved_attachment_ids: ['att-1'],
  });

  // Verify RefineChat.send() routes through sendGroundedTurn when branch & attachments are active.
  const groundedSends: Array<{ tid: string; body: string; turnId: string }> = [];
  const chat = componentFunctions(
    new URL('../src/modules/product/RefineChat.svelte', import.meta.url),
    ['send'],
    {
      tid: 'thread-1',
      loadSeq: 0,
      alive: true,
      sending: false,
      stopping: false,
      loading: false,
      loadError: null,
      inputText: 'Check branch rules',
      messages: [],
      activeTurnId: null,
      inFlightTurnId: null,
      stopNotice: null,
      backgroundTurn: false,
      drafts: new Map(),
      stopRequestedTurns: new Set(),
      provider: 'claude',
      selectedBranch: 'feature/payments',
      storyAttachments: [{ id: 'att-1', filename: 'approved.png' }, { id: 'att-2', filename: 'draft.png' }],
      approvedAttachmentIds: ['att-1'],
      newId: () => 'turn-9',
      sendGroundedTurn: async (tid: string, body: string, turnId: string) => {
        groundedSends.push({ tid, body, turnId });
        return {
          user_message: { id: 'u1', thread_id: tid, role: 'user', body, meta_json: null, created_at: '' },
          agent_message: { id: 'a1', thread_id: tid, role: 'agent', body: 'Grounded reply', meta_json: null, created_at: '' },
        };
      },
      product: {
        sendRefinementMessage: async () => {
          throw new Error('must not bypass grounded turn when branch/attachments selected');
        },
      },
      toastError() {},
    },
  );

  await chat.send();
  assert.deepEqual(groundedSends, [{ tid: 'thread-1', body: 'Check branch rules', turnId: 'turn-9' }]);
  assert.equal(chat.messages.length, 2);
});

test('OT-32.01: planImpact partitions affected tests and designs individually alongside preserved items', () => {
  const planImpactMod = loadSource(
    new URL('../src/modules/product/planImpact.ts', import.meta.url),
    { '../../lib/api/client': mockApi },
  );
  const report = {
    has_changes: true,
    changes: [{ id: 'AC-1', section: 'AC', kind: 'modified', changed_terms: ['promo'] }],
    tasks: [],
    tests: [
      { id: 't1', title: 'Apply valid promo code at checkout', category: 'happy', current_status: 'approved', review_status: 'impacted', preserve_approval: false, matched_change_ids: ['AC-1'], reasons: ['Matched AC-1'] },
      { id: 't2', title: 'Render user profile avatar', category: 'happy', current_status: 'approved', review_status: 'unchanged', preserve_approval: true, matched_change_ids: [], reasons: [] },
    ],
    designs: [
      { id: 'd1', name: 'checkout-screen.html', kind: 'mockup', review_status: 'impacted', preserve_approval: false, matched_change_ids: ['AC-1'], reasons: ['Matched AC-1'] },
      { id: 'd2', name: 'profile-settings.html', kind: 'mockup', review_status: 'unchanged', preserve_approval: true, matched_change_ids: [], reasons: [] },
    ],
    unmapped_added_requirements: [],
    summary: {
      requirement_changes: 1,
      unchanged_tasks: 0,
      impacted_tasks: 0,
      needs_replan_tasks: 0,
      preserved_task_approvals: 0,
      affected_tests: 1,
      preserved_test_approvals: 1,
      affected_designs: 1,
      preserved_design_approvals: 1,
      unmapped_added_requirements: 0,
    },
  };
  const tests = planImpactMod.partitionTestImpacts(report);
  const designs = planImpactMod.partitionDesignImpacts(report);
  assert.deepEqual(Array.from(tests.affected, (t: { title: string }) => t.title), ['Apply valid promo code at checkout']);
  assert.deepEqual(Array.from(tests.preserved, (t: { title: string }) => t.title), ['Render user profile avatar']);
  assert.deepEqual(Array.from(designs.affected, (d: { name: string }) => d.name), ['checkout-screen.html']);
  assert.deepEqual(Array.from(designs.preserved, (d: { name: string }) => d.name), ['profile-settings.html']);
});

test('OT-32.11: JiraIssueEditor confirms and submits unsaved staged required fields BEFORE transition_id', async () => {
  const order: Array<{ op: string; payload: unknown }> = [];
  const confirmTexts: string[] = [];

  const mod = loadSource(
    new URL('../src/modules/product/jira/issueEditorState.svelte.ts', import.meta.url),
    {
      '../../../lib/api/issues': {
        updateFields: async (_acc: string, _key: string, fields: Record<string, unknown>) => {
          order.push({ op: 'updateFields', payload: fields });
          return {
            status: 'In Discovery',
            priority: 'High',
            assignee: null,
            labels: [],
            fields: [{ key: 'customfield_10016', name: 'Story Points', value: String(fields.customfield_10016) }],
          };
        },
        applyTransition: async (_acc: string, _key: string, tid: string) => {
          order.push({ op: 'applyTransition', payload: tid });
        },
        transitions: async () => [],
        assignableUsers: async () => [],
        editMeta: async () => [],
      },
      '../../../lib/confirmOutward': {
        confirmOutward: async (req: { what: string }) => {
          confirmTexts.push(req.what);
          return true;
        },
      },
      '../../../lib/contextmenu.svelte': { ctxMenu: { show() {} } },
      '../../../lib/loadError': { loadErrorText: String },
      '../../../lib/inlineEdit': { refocusEditTrigger() {} },
      '../../../lib/toastError': { toastError() {} },
      '../../../lib/toast.svelte': { toasts: { info() {}, warn() {} } },
      '../intelligence/issuePreflight': issuePreflight,
    },
  );

  let fullIssue: Record<string, unknown> = {
    status: 'In Discovery',
    priority: 'High',
    assignee: null,
    labels: [],
    fields: [], // Story Points NOT saved in Jira yet!
  };

  const editor = new mod.JiraIssueEditor({
    issue: () => ({ id: 's1', account_id: 'acc-1', source_key: 'APP-41', title: 'Checkout' }),
    full: () => fullIssue,
    setFull: (f: Record<string, unknown>) => {
      fullIssue = f;
    },
    isCurrent: () => true,
    reload: async () => {},
  });
  editor.editmeta = [
    { key: 'customfield_10016', name: 'Story Points', schema_type: 'number' },
  ];
  editor.editingField = 'customfield_10016';
  editor.fieldDraft = '5';

  await editor.applyTransition({
    id: '41',
    name: 'Ready for Dev',
    to_status: 'Ready for Dev',
    required_fields: [
      {
        key: 'customfield_10016',
        name: 'Story Points',
        required: true,
        schema_type: 'number',
        has_default_value: false,
      },
    ],
  });

  assert.equal(confirmTexts.length, 1);
  assert.match(confirmTexts[0], /Will save staged field\(s\) first: Story Points: 5/);
  assert.deepEqual(JSON.parse(JSON.stringify(order)), [
    { op: 'updateFields', payload: { customfield_10016: 5 } },
    { op: 'applyTransition', payload: '41' },
  ]);
  assert.equal(editor.editingField, null);
});

test('OT-32.13: selectMockupRevisionPair compares in-place refined single mockup and rejects unrelated images', () => {
  const refinedSingle = {
    id: 'att-checkout',
    filename: 'checkout.html',
    kind: 'mockup',
    sha256: 'sha-v2',
    created_at: '2026-12-20T10:00:00Z',
    updated_at: '2026-12-20T10:05:00Z',
    meta_json: JSON.stringify({
      version: 'v2',
      elements: ['Checkout', 'Promo code', 'Pay Now'],
      revision_history: [
        { name: 'checkout.html', revision: 'v1', sha256: 'sha-v1', elements: ['Checkout', 'Pay Now'], notes: 'Initial' },
        { name: 'checkout.html', revision: 'v2', sha256: 'sha-v2', elements: ['Checkout', 'Promo code', 'Pay Now'], notes: 'Added promo code' },
      ],
    }),
  };
  const pair = deliveryIntel.selectMockupRevisionPair([refinedSingle]);
  assert.ok(pair, 'in-place refined single mockup must produce a before/after pair');
  assert.equal(pair.base.revision, 'v1');
  assert.equal(pair.latest.revision, 'v2');

  const cmp = deliveryIntel.compareMockupRevisionsWithCriteria(
    '- AC-1: Shopper can apply a promo code during checkout.\n- AC-2: Account avatar shows initials.',
    pair.base,
    pair.latest,
  );
  assert.deepEqual(Array.from(cmp.added_elements), ['Promo code']);
  assert.deepEqual(
    Array.from(cmp.affected_criteria, (c: { criterion_id: string }) => c.criterion_id),
    ['AC-1'],
  );

  // Two unrelated images must NEVER pair as revisions.
  const unrelatedPair = deliveryIntel.selectMockupRevisionPair([
    { id: 'att-a', filename: 'login.png', kind: 'mockup', sha256: 's1', created_at: '2026-12-20T10:00:00Z', updated_at: '2026-12-20T10:00:00Z', meta_json: null },
    { id: 'att-b', filename: 'settings.png', kind: 'mockup', sha256: 's2', created_at: '2026-12-20T10:01:00Z', updated_at: '2026-12-20T10:01:00Z', meta_json: null },
  ]);
  assert.equal(unrelatedPair, null, 'unrelated images must not qualify as mockup revisions');
});

test('OT-32.20: RewriteTab publishes restored Workspace Member text and keeps original Team User version intact', async () => {
  const posted: Array<{ path: string; body: unknown }> = [];
  const reviewed: string[] = [];
  const tab = componentFunctions(
    new URL('../src/modules/product/RewriteTab.svelte', import.meta.url),
    ['applyRestoredTerminology', 'publish', 'submitPublishVersion'],
    {
      sourceVersion: { id: 'v1', body_md: 'A Workspace Member approves payouts.' },
      suggestedVersion: { id: 'v2', story_id: 's1', version_no: 2, body_md: 'A Team User approves payouts.' },
      restoredRewriteMd: null,
      activeRewriteMd: 'A Team User approves payouts.',
      publishing: false,
      loadingMergePreview: false,
      mergePreview: null,
      conflictChoices: {},
      story: { source_kind: 'jira', url: 'https://acme.atlassian.net/browse/PAY-20' },
      source: { kind: 'source', version_no: 1 },
      targetShort: 'PAY-20',
      targetLabel: 'Jira PAY-20 “Payouts”',
      targetNoun: 'description',
      api: {
        post: async (path: string, body: unknown) => {
          posted.push({ path, body });
          return { ok: true };
        },
      },
      product: {
        selectedId: 's1',
        versions: [],
        captureSelection: () => () => true,
        publishVersion: async () => {
          throw new Error('must not publish ID-only original Team User draft');
        },
        refresh: async () => {},
      },
      fetchMergePreview: async (_vid: string, bodyOverride?: string | null) => ({
        status: 'clean_no_remote_change',
        has_conflicts: false,
        requires_review: false,
        can_auto_publish: true,
        merged: { title: 'Payouts', body_md: bodyOverride ?? 'A Team User approves payouts.' },
        field_decisions: [],
        body_merge: {
          status: 'clean_no_remote_change',
          merged_md: bodyOverride ?? 'A Team User approves payouts.',
          conflicts: [],
          auto_merged_local: 1,
          auto_merged_remote: 0,
          convergent_edits: 0,
        },
        summary: 'Remote unchanged',
        remote_body_md: 'A Workspace Member approves payouts.',
      }),
      mergeRequiresManualReview,
      conflictSectionLabels,
      publishConflictMessage,
      publishReview: {
        ask: async (req: { what: string }) => {
          reviewed.push(req.what);
          return true;
        },
      },
      suggestionIsStale: () => false,
      STALE_SUGGESTION: 'Stale',
      confirmer: { ask: async () => false },
      initialLoad: async () => {},
      toasts: { success() {}, warn() {}, info() {} },
      toastError() {},
    },
  );

  tab.applyRestoredTerminology('A Workspace Member approves payouts.');
  await tab.publish();
  assert.deepEqual(reviewed, ['A Workspace Member approves payouts.']);
  assert.equal(posted.length, 1);
  assert.equal(posted[0].path, '/product/versions/v2/publish');
  assert.deepEqual(JSON.parse(JSON.stringify(posted[0].body)), {
    body_md: 'A Workspace Member approves payouts.',
    reviewed_remote_body_md: 'A Workspace Member approves payouts.',
  });
  assert.equal(tab.suggestedVersion.body_md, 'A Team User approves payouts.');
});

test('OT-32.26: RefineChat sends explicit empty approved_attachment_ids when listAttachments is delayed or fails (with or without branch)', async () => {
  const postedPayloads: unknown[] = [];

  for (const selectedBranch of ['feature/payments', '']) {
    postedPayloads.length = 0;
    const chat = componentFunctions(
      new URL('../src/modules/product/RefineChat.svelte', import.meta.url),
      ['loadThread', 'send', 'sendGroundedTurn'],
      {
        tid: 'thread-delayed',
        activeId: '',
        loadSeq: 0,
        alive: true,
        sending: false,
        stopping: false,
        loading: false,
        loadError: null,
        inputText: 'Check rules before attachments resolve',
        messages: [],
        threadModel: null,
        activeTurnId: null,
        inFlightTurnId: null,
        stopNotice: null,
        backgroundTurn: false,
        drafts: new Map(),
        stopRequestedTurns: new Set(),
        provider: 'claude',
        repoSnapshot: null,
        selectedBranch,
        storyAttachments: [],
        approvedAttachmentIds: [],
        newId: () => 'turn-delayed',
        buildGroundedTurnPayload,
        defaultApprovedAttachmentIds,
        loadErrorText: String,
        api: {
          post: async (_path: string, body: unknown) => {
            postedPayloads.push(body);
            return {
              user_message: { id: 'u1', thread_id: 'thread-delayed', role: 'user', body: 'hi', meta_json: null, created_at: '' },
              agent_message: { id: 'a1', thread_id: 'thread-delayed', role: 'agent', body: 'ok', meta_json: null, created_at: '' },
            };
          },
        },
        product: {
          getRefinementThread: async () => ({
            thread: { id: 'thread-delayed', model: null },
            messages: [],
            repo_snapshot: null,
          }),
          // Simulate failed / delayed listAttachments!
          listAttachments: () => Promise.reject(new Error('network timeout')),
          sendRefinementMessage: async () => {
            throw new Error('must not bypass explicit empty attachment allowlist');
          },
        },
        toastError() {},
      },
    );

    await chat.loadThread('thread-delayed');
    chat.inputText = 'Check rules before attachments resolve';
    await chat.send();

    assert.equal(postedPayloads.length, 1);
    const sent = postedPayloads[0] as { approved_attachment_ids?: string[]; branch?: string };
    assert.deepEqual(
      sent.approved_attachment_ids,
      [],
      `must send explicit empty allowlist [] even when listAttachments fails (branch="${selectedBranch}")`,
    );
    if (selectedBranch) assert.equal(sent.branch, selectedBranch);
    else assert.equal(sent.branch, undefined);
  }
});
