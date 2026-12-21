// Focused unit tests for Pass 4 Product Story helpers:
// OT-32.26 (chatGrounding), OT-32.01 (planImpact), OT-32.02 (publishConflict 3-way merge),
// and OT-32.03 (provenance gate).
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { loadSource } from './sourceHarness.ts';
import { chatMessageGrounding, repoSnapshotCitation } from '../src/modules/product/chatGrounding.ts';
import {
  conflictSectionLabels,
  mergeRequiresManualReview,
  publishConflictMessage,
} from '../src/modules/product/publishConflict.ts';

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

const planImpactMod = loadSource(new URL('../src/modules/product/planImpact.ts', import.meta.url), {
  '../../lib/api/client': mockApi,
});
const provenanceMod = loadSource(new URL('../src/modules/product/provenance.ts', import.meta.url), {
  '../../lib/api/client': mockApi,
});

test('OT-32.26: chatGrounding extracts branch@sha, approved mockup versions, and inaccessible gaps', () => {
  const meta = JSON.stringify({
    story_updated: false,
    version_no: null,
    grounding: {
      repo: {
        cwd: '/work/repo',
        repo_root: '/work/repo',
        checked_out_branch: 'branch-a',
        selected_branch: 'branch-b',
        commit_sha: 'abcdef0123456789',
        short_sha: 'abcdef012345',
        other_branches: ['branch-a'],
        dirty: false,
        read_only: true,
        is_repo_bound: true,
      },
      approved_attachments: [
        {
          id: 'att-1',
          filename: 'checkout.mmd',
          mime: 'text/vnd.mermaid',
          version: 'v2 (sha256:998877665544)',
          path: '/data/product/attachments/s1/checkout.mmd',
          inlined: true,
        },
      ],
      inaccessible_materials: [
        { kind: 'branch', identifier: 'missing-branch', reason: 'not found' },
      ],
    },
  });
  const g = chatMessageGrounding({ meta_json: meta });
  assert.ok(g);
  assert.equal(repoSnapshotCitation(g.repo), 'branch-b @ abcdef012345');
  assert.equal(g.approved_attachments?.length, 1);
  assert.equal(g.inaccessible_materials?.[0]?.kind, 'branch');
  assert.equal(chatMessageGrounding({ meta_json: 'invalid json' }), null);
  assert.equal(chatMessageGrounding({ meta_json: null }), null);
});

test('OT-32.01: planImpact partitions affected vs preserved tasks and hits story impact route', async () => {
  apiCalls.length = 0;
  await planImpactMod.fetchPlanImpact('story-1');
  await planImpactMod.fetchPlanImpact('story-1', { updated_body_md: '## AC\n- AC-1: updated' });
  assert.deepEqual(apiCalls, [
    ['GET', '/product/stories/story-1/plan/impact', null],
    ['POST', '/product/stories/story-1/plan/impact', { updated_body_md: '## AC\n- AC-1: updated' }],
  ]);

  const { affected, preserved } = planImpactMod.partitionTaskImpacts({
    has_changes: true,
    changes: [],
    tasks: [
      {
        task_index: 0,
        title: 'Task 1: Lockout',
        line_index: 0,
        progress_status: 'done',
        review_status: 'needs_replan',
        preserve_approval: false,
        matched_change_ids: ['AC-1'],
        reasons: ['references AC-1'],
      },
      {
        task_index: 1,
        title: 'Task 2: Audit log',
        line_index: 5,
        progress_status: 'done',
        review_status: 'unchanged',
        preserve_approval: true,
        matched_change_ids: [],
        reasons: [],
      },
    ],
    tests: [],
    designs: [],
    unmapped_added_requirements: [],
    summary: {
      requirement_changes: 1,
      unchanged_tasks: 1,
      impacted_tasks: 0,
      needs_replan_tasks: 1,
      preserved_task_approvals: 1,
      affected_tests: 0,
      preserved_test_approvals: 0,
      affected_designs: 0,
      preserved_design_approvals: 0,
      unmapped_added_requirements: 0,
    },
  });
  assert.equal(affected.length, 1);
  assert.equal(preserved.length, 1);
  assert.equal(planImpactMod.reviewStatusLabel('needs_replan'), 'Needs replan');
  assert.equal(planImpactMod.reviewStatusLabel('unchanged'), 'Unchanged · approval preserved');
});

test('OT-32.02: publishConflict handles structured 3-way merge conflicts and section labels', () => {
  const msg = 'the issue changed in Jira since Otto last synced it (1 conflicting section(s): ## Security Rules); refresh the story, review the changes, then publish again';
  assert.equal(publishConflictMessage({ status: 409, message: msg }), msg);

  const preview = {
    status: 'conflicts_require_review' as const,
    has_conflicts: true,
    requires_review: true,
    can_auto_publish: false,
    merged: { title: 'Updated offline title', body_md: '<<<<<<< local...' },
    field_decisions: [
      { field: 'title', outcome: 'kept_local' as const, detail: 'kept offline local title' },
      { field: 'body_md', outcome: 'conflict' as const, detail: '1 conflict' },
    ],
    body_merge: {
      status: 'conflicts_require_review' as const,
      merged_md: '<<<<<<< local...',
      conflicts: [
        {
          id: 'conflict-1',
          section: '## Security Rules',
          base: '5 attempts',
          local: '3 attempts',
          remote: '5 attempts + SOC alert',
          start_block: 3,
        },
      ],
      auto_merged_local: 1,
      auto_merged_remote: 1,
      convergent_edits: 0,
    },
    summary: '1 conflict(s) require manual review before publishing.',
  };
  assert.equal(mergeRequiresManualReview(preview), true);
  assert.deepEqual(conflictSectionLabels(preview), ['## Security Rules']);
});

test('OT-32.03: provenance separates supported requirements from blocking assumptions and confirms via route', async () => {
  apiCalls.length = 0;
  await provenanceMod.fetchStoryProvenance('story-2');
  await provenanceMod.confirmStoryAssumption('story-2', {
    criterion_id: 'ASSUMP-1',
    decision_note: 'Confirmed 50k cap',
    confirmed: true,
  });
  assert.deepEqual(apiCalls, [
    ['GET', '/product/stories/story-2/provenance', null],
    [
      'POST',
      '/product/stories/story-2/provenance/confirm',
      { criterion_id: 'ASSUMP-1', decision_note: 'Confirmed 50k cap', confirmed: true },
    ],
  ]);

  const split = provenanceMod.splitProvenanceItems({
    items: [
      {
        id: 'REQ-1',
        text: 'Export CSV with timestamp, actor, action',
        mandatory: true,
        classification: 'supported_requirement',
        confirmation: 'grounded',
        source_refs: [{ kind: 'story_section', ref_id: 'story:v1#AC-2', label: 'AC · AC-2' }],
      },
      {
        id: 'ASSUMP-1',
        text: 'Rate limit exports to 2 per hour',
        mandatory: true,
        classification: 'agent_assumption',
        confirmation: 'pending_confirmation',
        source_refs: [],
      },
    ],
    ready_to_start: false,
    blocking_assumption_ids: ['ASSUMP-1'],
    summary: {
      total: 2,
      supported_count: 1,
      assumption_count: 1,
      confirmed_assumption_count: 0,
      unconfirmed_mandatory_count: 1,
    },
  });
  assert.equal(split.supported.length, 1);
  assert.equal(split.assumptions.length, 1);
  assert.equal(split.blocking.length, 1);
  assert.equal(split.blocking[0].id, 'ASSUMP-1');
});
