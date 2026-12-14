import assert from 'node:assert/strict';
import { test } from 'node:test';
import {
  canonicalRoot,
  disambiguateRepoNames,
  previewProjectScope,
  reconcileWorkspaceRollup,
  uniqueCanonicalRoots,
} from '../src/modules/ide/security/scopeReconcile.ts';

test('SEC2: canonicalRoot and disambiguateRepoNames deduplicate canonical roots and distinguish duplicate folder basenames', () => {
  assert.equal(canonicalRoot('/work/payments/api/'), '/work/payments/api');
  assert.deepEqual(
    uniqueCanonicalRoots(['/work/payments/api', '/work/payments/api/', '/work/billing/api']),
    ['/work/payments/api', '/work/billing/api'],
  );

  const labels = disambiguateRepoNames([
    '/work/payments/api',
    '/work/billing/api',
    '/work/shared/worker',
  ]);
  assert.equal(labels.get('/work/payments/api'), 'payments/api');
  assert.equal(labels.get('/work/billing/api'), 'billing/api');
  assert.equal(labels.get('/work/shared/worker'), 'worker');
});

test('SEC2: previewProjectScope prevents empty selection from starting and previews exclusions and duplicate display names', () => {
  const roots = ['/work/payments/api', '/work/billing/api', '/work/offline/legacy'];
  const excluded = ['/work/offline/legacy'];

  const allPreview = previewProjectScope(roots, excluded, null);
  assert.equal(allPreview.scopeKind, 'all_eligible');
  assert.equal(allPreview.canRun, true);
  assert.deepEqual(allPreview.selectedRoots, ['/work/payments/api', '/work/billing/api']);
  assert.deepEqual(allPreview.excludedRoots, ['/work/offline/legacy']);
  assert.deepEqual(allPreview.duplicateDisplayNames, ['api']);

  const emptyPreview = previewProjectScope(roots, excluded, []);
  assert.equal(emptyPreview.scopeKind, 'empty');
  assert.equal(emptyPreview.canRun, false);
  assert.deepEqual(emptyPreview.selectedRoots, []);

  // Duplicate trailing slash in custom selection appears once
  const subset = previewProjectScope(roots, excluded, ['/work/payments/api/', '/work/payments/api']);
  assert.equal(subset.scopeKind, 'single');
  assert.deepEqual(subset.selectedRoots, ['/work/payments/api']);
});

test('SEC3: reconcileWorkspaceRollup counts a project shared by two views once, surfaces shared roots, and targets retry only to failed/canceled children', () => {
  const rollup = reconcileWorkspaceRollup([
    {
      projectId: 'proj-payments',
      projectName: 'Payments',
      views: ['team-core'],
      roots: ['/work/payments/api', '/work/shared/lib'],
      excludedRoots: ['/work/payments/sandbox'],
      scanId: 'scan-pay-1',
      status: 'completed',
      openCount: 2,
    },
    // Same project appearing in a second view -> must be counted ONCE
    {
      projectId: 'proj-payments',
      projectName: 'Payments',
      views: ['release-train'],
      roots: ['/work/payments/api/', '/work/shared/lib'],
      scanId: 'scan-pay-1',
      status: 'completed',
      openCount: 2,
    },
    {
      projectId: 'proj-billing',
      projectName: 'Billing',
      views: ['team-core'],
      roots: ['/work/billing/api', '/work/shared/lib'],
      scanId: 'scan-bill-1',
      status: 'failed',
      openCount: 0,
      error: 'Offline root unreachable',
    },
    {
      projectId: 'proj-portal',
      projectName: 'Portal',
      views: ['release-train'],
      roots: ['/work/portal/web'],
      scanId: 'scan-port-1',
      status: 'partial',
      openCount: 1,
    },
  ]);

  assert.equal(rollup.totalProjects, 3);
  assert.equal(rollup.completed, 1);
  assert.equal(rollup.failed, 1);
  assert.equal(rollup.partial, 1);
  assert.equal(rollup.totalOpen, 3);
  assert.equal(rollup.overallStatus, 'partial');
  assert.deepEqual(rollup.sharedRoots, ['/work/shared/lib']);
  assert.deepEqual(rollup.retryTargetProjectIds, ['proj-billing']);
  assert.deepEqual(rollup.projects[0].views, ['release-train', 'team-core']);
});
