import test from 'node:test';
import assert from 'node:assert/strict';
import { register } from 'node:module';

const hook =
  'export async function resolve(s, c, n) {' +
  "  if (/^\\.{1,2}\\//.test(s) && !/\\.[a-z]+$/i.test(s)) { try { return await n(s + '.ts', c); } catch {} }" +
  '  return n(s, c);' +
  '}';
register('data:text/javascript,' + encodeURIComponent(hook));

const themeMod = await import('../src/modules/design-hall/site/engine/theme.ts');

import {
  propagationBadge,
  summarizePropagationCounts,
  type ExtendedBrandConsumer,
  type ExtendedBrandImpactResp,
} from '../src/modules/design-hall/brand/propagation.ts';

function consumer(overrides: Partial<ExtendedBrandConsumer>): ExtendedBrandConsumer {
  return {
    artifact: {
      id: 'a1',
      project_id: null,
      workspace_id: 'w1',
      studio: 'frames',
      format: 'html',
      mime: 'text/html',
      title: 'Checkout Screen',
      status: 'approved',
      head_version_id: 'v1',
      head_seq: 1,
      approved_version_id: 'v1',
      tags: [],
      thumb_blob: null,
      meta: {},
      source_kind: null,
      source_id: null,
      created_by: 'u1',
      created_by_kind: 'user',
      created_session_id: null,
      created_at: '2026-09-24T10:00:00Z',
      updated_at: '2026-09-24T10:00:00Z',
      created_by_name: null,
      last_editor_id: null,
      last_editor_kind: null,
      last_editor_name: null,
      story_ids: [],
      created_session_title: null,
    },
    policy: 'follow_approved',
    pinned_version_id: null,
    tokens: ['color.primary'],
    whole_kit: false,
    affected: ['color.primary'],
    scanned: true,
    ...overrides,
  };
}

test('propagationBadge distinguishes preserved exceptions, pinned skips, and approval-required updates', () => {
  const exempt = consumer({
    propagation_action: 'preserve_exception',
    propagated_tokens: [],
    overridden_tokens: ['color.primary'],
    approved_exception: {
      artifact_id: 'a1',
      tokens: ['color.primary'],
      override_values: { 'color.primary': '#1E1E2E' },
      reason: 'Dark hero campaign override',
      status: 'approved_exception',
      approved_by: 'u1',
      approved_at: '2026-09-24T10:00:00Z',
    },
  });
  assert.deepEqual(propagationBadge(exempt, 5), {
    text: 'exception · override preserved',
    tone: 'ok',
  });

  const pinned = consumer({ policy: 'pinned', propagation_action: 'pinned_skip' });
  assert.deepEqual(propagationBadge(pinned, 5), {
    text: 'pinned · stays until updated',
    tone: 'warn',
  });

  const normal = consumer({
    policy: 'follow_approved',
    propagation_action: 'propagate_requires_approval',
    propagated_tokens: ['color.primary'],
    requires_approval: true,
  });
  assert.deepEqual(propagationBadge(normal, 5), {
    text: 'follows approved · approval required for v5',
    tone: 'accent',
  });
});

test('summarizePropagationCounts reads backend propagation_plan and falls back cleanly', () => {
  const impact: ExtendedBrandImpactResp = {
    kit_id: 'kit-1',
    base: 'approved',
    base_version_id: 'v4',
    base_seq: 4,
    changes: [{ token: 'color.primary', change: 'changed', before: '#5B3DF5', after: '#0F9D8A' }],
    artifact_count: 3,
    studio_count: 2,
    by_studio: [{ studio: 'frames', count: 2 }, { studio: 'site', count: 1 }],
    affected_count: 3,
    affected_studio_count: 2,
    affected_by_studio: [{ studio: 'frames', count: 2 }, { studio: 'site', count: 1 }],
    consumers: [
      consumer({ propagation_action: 'propagate_requires_approval' }),
      consumer({ propagation_action: 'preserve_exception' }),
      consumer({ policy: 'pinned', propagation_action: 'pinned_skip' }),
    ],
    hidden_count: 0,
    contrast: { ink: { name: 'ink', hex: '#14122B' }, colors: [], pairs: [] },
    warnings: [],
    propagation_plan: {
      kit_id: 'kit-1',
      base_version_id: 'v4',
      changes: [{ token: 'color.primary', change: 'changed', before: '#5B3DF5', after: '#0F9D8A' }],
      items: [],
      to_propagate_count: 1,
      preserved_exception_count: 1,
      pinned_count: 1,
      requires_approval_count: 1,
    },
  };
  assert.deepEqual(summarizePropagationCounts(impact), {
    toPropagate: 1,
    preservedExceptions: 1,
    requiresApproval: 1,
    pinned: 1,
  });
  assert.deepEqual(summarizePropagationCounts(null), {
    toPropagate: 0,
    preservedExceptions: 0,
    requiresApproval: 0,
    pinned: 0,
  });
});

test('OT-34.02: buildTheme renders propagated colors while honoring preserved_overrides', () => {
  const approvedKit = {
    type: 'otto-brand',
    version: 1,
    color: {
      primary: { $value: '#5B3DF5' },
      accent: { $value: '#FFB547' },
      ink: { $value: '#14122B' },
      surface: { $value: '#FFFFFF' },
    },
  };

  // Before propagation: renders the approved kit colors.
  const before = themeMod.buildTheme(approvedKit, 'Acme Brand');
  assert.equal(before.primary, '#5B3DF5');
  assert.equal(before.accent, '#FFB547');

  // After propagation to review version: propagated color.primary renders the new value
  // while preserved_overrides keeps the explicit exception color for color.accent.
  const propagatedSiteDoc = {
    _brand_propagation: {
      kit_id: 'kit-1',
      resolved_tokens: {
        'color.primary': '#0F9D8A',
        'color.accent': '#E0457B',
      },
      preserved_overrides: {
        'color.accent': '#1E1E2E',
      },
      requires_approval: true,
    },
  };
  const after = themeMod.buildTheme(approvedKit, 'Acme Brand', propagatedSiteDoc);
  assert.equal(after.primary, '#0F9D8A');
  assert.equal(after.accent, '#1E1E2E');
});
