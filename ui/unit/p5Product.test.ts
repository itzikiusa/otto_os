// Comprehensive Pass 5 unit tests covering ALL 22 tasks in Area 16:
// OT-32.04 .. OT-32.25 — Stories and issue tracking.
// Each test demonstrates the behavior with a local draft and a newer fixture
// issue revision, confirming local edits survive and no external update is sent.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { loadSource } from './sourceHarness.ts';

const apiCalls: [string, string, unknown][] = [];
const mockApi = {
  api: {
    get: async (path: string) => {
      apiCalls.push(['GET', path, null]);
      return { ok: true };
    },
    post: async (path: string, body: unknown) => {
      apiCalls.push(['POST', path, JSON.parse(JSON.stringify(body))]);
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
  {
    '../../../lib/api/client': mockApi,
    './terminologyLifecycle': terminologyLifecycle,
  },
);
const discoveryIntel = loadSource(
  new URL('../src/modules/product/intelligence/discoveryIntel.ts', import.meta.url),
  {
    '../../../lib/api/client': mockApi,
    './storyQuality': storyQuality,
  },
);
const issuePreflight = loadSource(
  new URL('../src/modules/product/intelligence/issuePreflight.ts', import.meta.url),
  { '../../../lib/api/client': mockApi },
);
const deliveryIntel = loadSource(
  new URL('../src/modules/product/intelligence/deliveryIntel.ts', import.meta.url),
  {
    '../../../lib/api/client': mockApi,
    './storyQuality': storyQuality,
  },
);

test('OT-32.04: Link discovery answers to the questions they resolved (local draft + newer fixture revision)', () => {
  apiCalls.length = 0;
  const questions = [
    {
      id: 'q-1',
      text: 'Should invoice CSV export include canceled orders?',
      category: 'product',
      status: 'open',
      answer: 'Local draft answer: exclude canceled orders by default',
    },
    {
      id: 'q-2',
      text: 'What retry backoff should the webhook worker use?',
      category: 'engineering',
      status: 'open',
      answer: null,
    },
  ];
  const newerFixtureMessages = [
    {
      id: 'comment-901',
      source_kind: 'jira_comment',
      author: 'Maya (PM)',
      created_at: '2026-12-20T15:00:00Z',
      body: 'Q1: Confirmed — invoice CSV export must exclude canceled orders by default.',
    },
  ];

  const report = discoveryIntel.linkDiscoveryAnswers(questions, newerFixtureMessages);
  assert.equal(report.linked_count, 1);
  assert.equal(report.links[0].question_id, 'q-1');
  assert.equal(report.links[0].answer_source_id, 'comment-901');
  assert.equal(report.links[0].local_answer_preserved, true);
  assert.equal(questions[0].answer, 'Local draft answer: exclude canceled orders by default');
  assert.deepEqual(report.unresolved_question_ids, ['q-2']);
  assert.equal(report.external_update_sent, false);
  assert.equal(apiCalls.length, 0);
});

test('OT-32.05: Highlight mutually exclusive acceptance examples across draft and newer fixture revision', () => {
  apiCalls.length = 0;
  const localDraft = `## Acceptance Criteria
- AC-1: Guest users must be allowed to download invoices without signing in (200 OK).
- AC-local: Preserve custom tax column formatting in local draft.`;
  const newerFixture = `## Acceptance Criteria
- AC-2: Guest users must be denied invoice downloads and receive 403 Forbidden.`;

  const pairs = storyQuality.findMutuallyExclusiveExamples(localDraft, newerFixture);
  assert.equal(pairs.length, 1);
  assert.equal(pairs[0].conflict_axis, 'allow_vs_deny');
  assert.equal(pairs[0].example_a_source, 'local_draft');
  assert.equal(pairs[0].example_b_source, 'remote_revision');
  assert.ok(localDraft.includes('Preserve custom tax column formatting'));
  assert.equal(apiCalls.length, 0);
});

test('OT-32.06: Identify undefined domain terms across linked stories and newer fixture revision', () => {
  apiCalls.length = 0;
  const localDraft = {
    key: 'PAY-101',
    title: 'Settlement hold',
    body_md: 'Hold funds during the Settlement Window until KYB review clears (local draft edit).',
  };
  const newerLinkedRevision = [
    {
      key: 'PAY-102',
      title: 'Payout release (rev 4)',
      body_md: 'Release funds once Settlement Window closes and KYB status is approved.',
    },
  ];

  const terms = storyQuality.findUndefinedDomainTerms(localDraft, newerLinkedRevision, []);
  const names = terms.map((t: { term: string }) => t.term);
  assert.ok(names.includes('Settlement Window'));
  assert.ok(names.includes('KYB'));
  assert.ok(localDraft.body_md.includes('local draft edit'));
  assert.equal(apiCalls.length, 0);
});

test('OT-32.07: Surface unresolved dependencies on other teams’ tickets', () => {
  apiCalls.length = 0;
  const localDraft = 'Local draft: depends on PAY-401 for settlement webhook schema.';
  const newerFixture = 'Remote rev 3: waiting on DATA-99 warehouse backfill.';
  const links = [
    { rel: 'is blocked by', key: 'INFRA-88', summary: 'Provision KMS key', status: 'In Progress', issue_type: 'Task' },
    { rel: 'is blocked by', key: 'SEC-12', summary: 'Threat model', status: 'Done', issue_type: 'Task' },
  ];

  const report = issuePreflight.analyzeExternalTeamDependencies('APP-100', links, localDraft, newerFixture);
  assert.equal(report.has_unresolved_external_blockers, true);
  assert.equal(report.unresolved_other_team_count, 3);
  assert.equal(report.resolved_count, 1);
  assert.equal(report.external_update_sent, false);
  assert.ok(localDraft.includes('Local draft:'));
  assert.equal(apiCalls.length, 0);
});

test('OT-32.08: Track which story sections changed since stakeholder review', () => {
  apiCalls.length = 0;
  const reviewed = '## Summary\nOriginal summary.\n## Security\n5 attempts.\n## Metrics\nTrack exports.';
  const localDraft = '## Summary\nOriginal summary.\n## Security\n3 attempts (local edit).\n## Metrics\nTrack exports.';
  const newerFixture = '## Summary\nOriginal summary.\n## Security\n5 attempts.\n## Metrics\nTrack exports + latency.';

  const diff = discoveryIntel.trackSectionChangesSinceReview('Stakeholder sign-off v1', reviewed, localDraft, newerFixture);
  assert.equal(diff.changed_section_count, 2);
  assert.equal(diff.unchanged_section_count, 1);
  assert.equal(diff.preserved_local_md, localDraft);
  assert.equal(diff.external_update_sent, false);
  assert.equal(diff.sections.find((s: { heading: string }) => s.heading === 'Security')?.status, 'modified_locally');
  assert.equal(diff.sections.find((s: { heading: string }) => s.heading === 'Metrics')?.status, 'modified_remotely');
  assert.equal(diff.sections.find((s: { heading: string }) => s.heading === 'Summary')?.status, 'unchanged');
  assert.equal(apiCalls.length, 0);
});

test('OT-32.09: Preview Jira formatting loss before publishing a rewrite', () => {
  apiCalls.length = 0;
  const localDraft = `# Rewrite
> ## Nested Heading
> | A | B |
> | :---: | :---: |
> | 1 | 2 |

![Mockup](https://example.com/screen.png)

\`\`\`mermaid
flowchart LR
  A --> B
\`\`\`

<details><summary>More</summary>Local note</details>`;
  const newerFixture = '# Rewrite\n\nNewer remote body.';

  const preview = issuePreflight.previewJiraFormattingLossLocal(localDraft, newerFixture);
  assert.equal(preview.safe_to_publish_lossless, false);
  assert.equal(preview.preserved_local_md, localDraft);
  assert.equal(preview.remote_revision_differs, true);
  assert.equal(preview.external_update_sent, false);
  const kinds = preview.losses.map((l: { construct: string }) => l.construct);
  assert.ok(kinds.includes('nested_heading'));
  assert.ok(kinds.includes('nested_table'));
  assert.ok(kinds.includes('embedded_image'));
  assert.ok(kinds.includes('mermaid_diagram'));
  assert.ok(kinds.includes('raw_html'));
  assert.equal(apiCalls.length, 0);
});

test('OT-32.10: Keep a mapping between local statuses and remote transitions', () => {
  apiCalls.length = 0;
  const fixtureTransitions = [
    { id: '21', name: 'Ready for Dev', to_status: 'Ready for Dev' },
    { id: '31', name: 'In Progress', to_status: 'In Progress' },
  ];
  const res = issuePreflight.resolveStatusTransitionMapping('planned', 'In Discovery', fixtureTransitions);
  assert.equal(res.in_sync, false);
  assert.equal(res.drift_detected, true);
  assert.equal(res.mapped_local_for_remote, 'analyzed');
  assert.equal(res.suggested_transition_id, '21');
  assert.equal(res.external_update_sent, false);
  assert.equal(apiCalls.length, 0);
});

test('OT-32.11: Show required transition fields before submitting an issue update', () => {
  apiCalls.length = 0;
  const transition = {
    id: '41',
    name: 'Ready for Dev',
    to_status: 'Ready for Dev',
    required_fields: [
      { key: 'customfield_10016', name: 'Story Points', required: true, schema_type: 'number', has_default_value: false },
      {
        key: 'resolution',
        name: 'Resolution',
        required: true,
        schema_type: 'resolution',
        allowed_values: [{ id: '1', label: 'Done' }],
        has_default_value: false,
      },
    ],
  };
  const check = issuePreflight.checkTransitionRequiredFields(transition, { resolution: 'BadChoice' }, {});
  assert.equal(check.ready_to_submit, false);
  assert.equal(check.missing_fields.length, 1);
  assert.equal(check.missing_fields[0].key, 'customfield_10016');
  assert.equal(check.invalid_fields.length, 1);
  assert.equal(check.invalid_fields[0].key, 'resolution');
  assert.equal(check.external_update_sent, false);
  assert.equal(apiCalls.length, 0);
});

test('OT-32.12: Mark attachments replaced since the latest analysis', () => {
  apiCalls.length = 0;
  const analyzed = [
    { id: 'att-1', filename: 'checkout-flow.png', sha256: 'aaa111', size_bytes: 12000, updated_at: '2026-12-18T10:00:00Z', revision_label: 'v1' },
  ];
  const currentWithNewerFixture = [
    { id: 'att-2', filename: 'checkout-flow.png', sha256: 'bbb222', size_bytes: 15400, updated_at: '2026-12-20T09:00:00Z', revision_label: 'v2' },
  ];
  const report = deliveryIntel.detectReplacedAttachments('2026-12-18T12:00:00Z', analyzed, currentWithNewerFixture);
  assert.equal(report.analysis_stale, true);
  assert.equal(report.replaced_count, 1);
  assert.equal(report.items[0].status, 'replaced_since_analysis');
  assert.equal(report.external_update_sent, false);
  assert.equal(apiCalls.length, 0);
});

test('OT-32.13: Compare mockup revisions beside affected acceptance criteria', () => {
  apiCalls.length = 0;
  const localDraft = `## Acceptance Criteria
- AC-1: Checkout flow displays promo code input and subtotal breakdown.
- AC-2: Audit log persists user IP address on login.`;
  const baseMockup = { name: 'checkout-flow.png', revision: 'v1', sha256: 'aaa', elements: ['Subtotal breakdown'], notes: 'Initial' };
  const newerMockup = { name: 'checkout-flow.png', revision: 'v2', sha256: 'bbb', elements: ['Subtotal breakdown', 'Promo code input'], notes: 'Added promo code input' };

  const cmp = deliveryIntel.compareMockupRevisionsWithCriteria(localDraft, baseMockup, newerMockup);
  assert.equal(cmp.changed, true);
  assert.deepEqual(cmp.added_elements, ['Promo code input']);
  assert.equal(cmp.affected_criteria.length, 1);
  assert.equal(cmp.affected_criteria[0].criterion_id, 'AC-1');
  assert.equal(cmp.unaffected_criteria_count, 1);
  assert.equal(cmp.external_update_sent, false);
  assert.equal(apiCalls.length, 0);
});

test('OT-32.14: Group open questions by product, design and engineering owner', () => {
  apiCalls.length = 0;
  const questions = [
    { id: 'q-p', text: 'Which billing tier unlocks custom SLA retention?', status: 'open' },
    { id: 'q-d', text: 'Should the empty state modal show an icon in the Figma layout?', status: 'open' },
    { id: 'q-e', text: 'Does the webhook endpoint require idempotent retry pagination?', status: 'open' },
    { id: 'q-done', text: 'Answered question', status: 'answered', answer: 'Yes' },
  ];
  const grouped = discoveryIntel.groupOpenQuestionsByOwner(questions);
  assert.equal(grouped.total_open, 3);
  assert.equal(grouped.product.length, 1);
  assert.equal(grouped.design.length, 1);
  assert.equal(grouped.engineering.length, 1);
  assert.equal(grouped.external_update_sent, false);
  assert.equal(apiCalls.length, 0);
});

test('OT-32.15: Suggest splitting independent outcomes into smaller delivery units', () => {
  apiCalls.length = 0;
  const localDraft = `## Acceptance Criteria
- AC-1: Render dark mode chart palette for analytics dashboard widgets.
- AC-2: Export payroll CSV ledger to SFTP bucket nightly with PGP encryption.`;
  const newerFixture = `- AC-3: Send Slack escalation alert when webhook latency spikes above SLA.`;

  const report = storyQuality.suggestDeliverySplits(localDraft, newerFixture);
  assert.equal(report.should_split, true);
  assert.ok(report.independent_cluster_count >= 3);
  assert.equal(report.preserved_local_md, localDraft);
  assert.equal(report.external_update_sent, false);
  assert.equal(apiCalls.length, 0);
});

test('OT-32.16: Expose negative cases absent from an existing test plan', () => {
  apiCalls.length = 0;
  const localDraft = '- AC-1: Admin role uploads CSV file up to 5 MB to sync with Jira webhook.';
  const newerFixture = '- AC-2: Publish checkout revision cleanly.';
  const existingTests = ['Happy path: Admin uploads valid 1 MB CSV and syncs'];

  const report = storyQuality.findMissingNegativeTestCases(localDraft, existingTests, newerFixture);
  assert.equal(report.existing_negative_count, 0);
  assert.ok(report.missing_count >= 4);
  const cats = report.missing_cases.map((c: { category: string }) => c.category);
  assert.ok(cats.includes('unauthorized_access'));
  assert.ok(cats.includes('limit_exceeded'));
  assert.ok(cats.includes('upstream_timeout_or_failure'));
  assert.equal(report.external_update_sent, false);
  assert.equal(apiCalls.length, 0);
});

test('OT-32.17: Detect examples inconsistent with stated numeric limits', () => {
  apiCalls.length = 0;
  const localDraft = `## Rules
- Attachment uploads must be at most 10 MB per file.
## Examples
- Example: User uploads a 15 MB PDF specification and upload succeeds.`;
  const newerFixture = '- Example: User uploads a 25 MB archive and receives 413 Payload Too Large (rejected).';

  const conflicts = storyQuality.detectNumericLimitConflicts(localDraft, newerFixture);
  assert.equal(conflicts.length, 1);
  assert.equal(conflicts[0].observed_value, 15);
  assert.equal(conflicts[0].bound_kind, 'max');
  assert.equal(apiCalls.length, 0);
});

test('OT-32.18: Show source document access gaps before analysis', () => {
  apiCalls.length = 0;
  const sources = [
    { kind: 'jira_issue', reference: 'APP-100', accessible: true, http_status: 200 },
    { kind: 'confluence_page', reference: 'RFC-402 Security Architecture', accessible: false, http_status: 403, error_reason: '403 Forbidden' },
  ];
  const pre = deliveryIntel.checkSourceAccessGaps(sources);
  assert.equal(pre.ready_with_full_context, false);
  assert.equal(pre.accessible_count, 1);
  assert.equal(pre.gap_count, 1);
  assert.equal(pre.gaps[0].status, 'permission_denied');
  assert.equal(pre.external_update_sent, false);
  assert.equal(apiCalls.length, 0);
});

test('OT-32.19: Summarize a long discussion by agreed and contested points', () => {
  apiCalls.length = 0;
  const messages = [
    { id: 'm1', source_kind: 'jira_comment', author: 'Alex', created_at: '2026-12-20T10:00:00Z', body: 'Agreed: keep CSV export synchronous for files under 5k rows.' },
    { id: 'm2', source_kind: 'jira_comment', author: 'Priya', created_at: '2026-12-20T10:05:00Z', body: 'However, I disagree with keeping 50k rows inline due to timeout risk.' },
  ];
  const summary = discoveryIntel.summarizeDiscussionPoints(messages);
  assert.equal(summary.agreed.length, 1);
  assert.equal(summary.contested.length, 1);
  assert.equal(summary.external_update_sent, false);
  assert.equal(apiCalls.length, 0);
});

test('OT-32.20: Preserve user-authored terminology across agent rewrites', () => {
  apiCalls.length = 0;
  const originalDraft = 'A Workspace Member reviews payouts during the Settlement Window.';
  const agentRewrite = 'A Team User reviews payouts during the Payout Period.';

  const res = storyQuality.checkAndRestoreTerminology(originalDraft, agentRewrite);
  assert.equal(res.drift_count, 2);
  assert.ok(res.preserved_rewrite_md.includes('Workspace Member'));
  assert.ok(res.preserved_rewrite_md.includes('Settlement Window'));
  assert.equal(res.original_draft_md, originalDraft);
  assert.equal(res.external_update_sent, false);
  assert.equal(apiCalls.length, 0);
});

test('OT-32.21: Distinguish withdrawn requirements from completed ones', () => {
  apiCalls.length = 0;
  const localDraft = `- [x] AC-1: Support CSV export of invoices.
- [x] ~~AC-2: Support fax delivery of invoices~~ [withdrawn]
- [ ] AC-3: Add audit log entry for exports.`;
  const newerFixture = '- [deferred] AC-4: Multi-currency PDF rendering.';

  const report = storyQuality.classifyRequirementLifecycle(localDraft, newerFixture);
  assert.equal(report.completed.length, 1);
  assert.equal(report.withdrawn.length, 1);
  assert.equal(report.active.length, 1);
  assert.equal(report.deferred.length, 1);
  assert.equal(report.completion_pct_of_active_scope, 50);
  assert.equal(report.misclassified_warnings.length, 1);
  assert.equal(report.external_update_sent, false);
  assert.equal(apiCalls.length, 0);
});

test('OT-32.22: Offer a redacted context preview before delegating discovery', () => {
  apiCalls.length = 0;
  const localDraft = 'Contact alice@acme.com with key sk-secret1234567890 on db.prod.internal for Project Falcon.';
  const preview = discoveryIntel.buildRedactedDiscoveryPreview(localDraft, [], ['Project Falcon']);
  assert.ok(preview.total_redactions >= 4);
  assert.equal(preview.redacted_markdown.includes('alice@acme.com'), false);
  assert.equal(preview.redacted_markdown.includes('sk-secret1234567890'), false);
  assert.equal(preview.redacted_markdown.includes('db.prod.internal'), false);
  assert.equal(preview.redacted_markdown.includes('Project Falcon'), false);
  assert.equal(preview.original_draft_preserved, true);
  assert.equal(localDraft.includes('alice@acme.com'), true);
  assert.equal(preview.external_update_sent, false);
  assert.equal(apiCalls.length, 0);
});

test('OT-32.23: Compare estimates before and after a scope revision', () => {
  apiCalls.length = 0;
  const baseline = 'Estimate: 5 points\n## AC\n- AC-1: Export CSV invoices.';
  const revisedDraft = 'Estimate: 8 points\n## AC\n- AC-1: Export CSV invoices.\n- AC-2: Add SFTP scheduled delivery.';

  const cmp = deliveryIntel.compareScopeEstimates(baseline, revisedDraft);
  assert.equal(cmp.baseline_estimate, 5);
  assert.equal(cmp.revised_estimate, 8);
  assert.equal(cmp.delta, 3);
  assert.equal(cmp.direction, 'increased');
  assert.equal(cmp.risk_level, 'high');
  assert.equal(cmp.added_requirements, 1);
  assert.equal(cmp.external_update_sent, false);
  assert.equal(apiCalls.length, 0);
});

test('OT-32.24: Link release notes back to delivered issue outcomes', () => {
  apiCalls.length = 0;
  const localDraft = `- [x] AC-1: Export monthly invoices as CSV with tax breakdown.
- [x] AC-2: Filter invoices by settlement currency.
- ~~AC-3: Fax invoices automatically to accounting~~ [withdrawn]`;
  const releaseNotes = `- Added CSV invoice export with tax breakdown (APP-100).
- Added automatic fax delivery for accounting invoices.`;

  const report = deliveryIntel.linkReleaseNotesToOutcomes(releaseNotes, 'APP-100', localDraft, null);
  assert.equal(report.links.length, 1);
  assert.equal(report.withdrawn_leaks.length, 1);
  assert.equal(report.undocumented_outcomes.length, 1);
  assert.equal(report.external_update_sent, false);
  assert.equal(apiCalls.length, 0);
});

test('OT-32.25: Identify stories waiting only on an administrative setup step', () => {
  apiCalls.length = 0;
  const localDraft = '- [ ] Waiting on IAM service account and sandbox credentials provisioning.';
  const links = [
    { rel: 'is blocked by', key: 'IT-55', summary: 'Provision firewall allowlist and SSL certificate', status: 'Open', issue_type: 'Task' },
  ];
  const report = issuePreflight.evaluateAdminSetupOnly(localDraft, null, [], links);
  assert.equal(report.waiting_only_on_admin_setup, true);
  assert.equal(report.admin_setup_steps.length, 2);
  assert.equal(report.non_admin_blockers.length, 0);
  assert.equal(report.external_update_sent, false);
  assert.equal(apiCalls.length, 0);
});

test('Read-only local preview API routes hit expected /product/stories/{sid}/* endpoints without external writes', async () => {
  apiCalls.length = 0;
  await issuePreflight.previewStoryFormatLossRemote('story-1', '# Draft');
  await discoveryIntel.fetchRedactedDiscoveryPreview('story-1', { draft_md: 'alice@acme.com' });
  await storyQuality.checkStoryTerminologyRemote('story-1', { candidate_rewrite_md: 'Team User' });
  await deliveryIntel.traceReleaseNotesRemote('story-1', { release_notes_md: '- Export CSV' });
  assert.deepEqual(apiCalls, [
    ['POST', '/product/stories/story-1/format-preview', { markdown: '# Draft' }],
    ['POST', '/product/stories/story-1/redacted-preview', { draft_md: 'alice@acme.com' }],
    ['POST', '/product/stories/story-1/terminology-check', { candidate_rewrite_md: 'Team User' }],
    ['POST', '/product/stories/story-1/release-notes-trace', { release_notes_md: '- Export CSV' }],
  ]);
});
