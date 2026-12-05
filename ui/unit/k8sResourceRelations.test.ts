// Kubernetes workload relations & label selector matching unit tests.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import type { K8sRow } from '../src/lib/api/types';
import {
  matchesLabelSelector,
  resolveHttpWorkload,
  resolveRelatedResource,
  resolveWorkloadSelector,
  scaledDownPodStatus,
} from '../src/modules/kubernetes/resourceRelations.ts';

function row(overrides: Partial<K8sRow> = {}): K8sRow {
  return {
    name: 'alea',
    namespace: 'koala-production',
    kind: 'Deployment',
    status: 'Ready',
    age_seconds: 100,
    labels: {},
    extra: {},
    health: 'ok',
    ...overrides,
  };
}

test('resolveHttpWorkload distinguishes Argo Rollout pods from Deployment pods', () => {
  assert.deepEqual(
    resolveHttpWorkload('pods', 'alea-664f7b9cdd-g9drp', {
      metadata: {
        ownerReferences: [{ kind: 'ReplicaSet', name: 'alea-664f7b9cdd' }],
        labels: { 'rollouts-pod-template-hash': '664f7b9cdd' },
      },
    }),
    { kind: 'rollout', name: 'alea' },
  );
  assert.deepEqual(
    resolveHttpWorkload('pods', 'web-5f6c7d8e9-abc12', {
      metadata: {
        ownerReferences: [{ kind: 'ReplicaSet', name: 'web-5f6c7d8e9' }],
        labels: { 'pod-template-hash': '5f6c7d8e9' },
      },
    }),
    { kind: 'deployment', name: 'web' },
  );
  assert.deepEqual(resolveHttpWorkload('rollouts', 'alea', null), { kind: 'rollout', name: 'alea' });
  assert.deepEqual(
    resolveHttpWorkload('deployments', 'alea', null, row({ extra: { managed_by_rollout: 'alea' } })),
    { kind: 'rollout', name: 'alea' },
  );
  assert.deepEqual(
    resolveHttpWorkload('deployments', 'standalone', null, row({ name: 'standalone' })),
    { kind: 'deployment', name: 'standalone' },
  );
});

test('resolveWorkloadSelector handles matchExpressions and strips Rollout status.selector hash', () => {
  assert.equal(
    resolveWorkloadSelector('deployments', row(), {
      spec: {
        selector: {
          matchLabels: { app: 'billing' },
          matchExpressions: [
            { key: 'tier', operator: 'In', values: ['web', 'api'] },
            { key: 'canary', operator: 'DoesNotExist' },
          ],
        },
      },
    }),
    'app=billing,tier in (web,api),!canary',
  );
  assert.equal(
    resolveWorkloadSelector('rollouts', row({ kind: 'Rollout' }), {
      spec: { workloadRef: { kind: 'Deployment', name: 'alea' } },
      status: { selector: 'app=alea,env=prod,rollouts-pod-template-hash=664f7b9cdd' },
    }),
    'app=alea,env=prod',
  );
  // Listed Rollout row carrying an active-only hash in `row.extra.selector` also strips it.
  assert.equal(
    resolveWorkloadSelector(
      'rollouts',
      row({ kind: 'Rollout', extra: { selector: 'app=alea,rollouts-pod-template-hash=664f7b9cdd' } }),
      null,
    ),
    'app=alea',
  );
});

test('resolveRelatedResource resolves Deployment <-> Rollout and HPA targets', () => {
  assert.deepEqual(
    resolveRelatedResource('deployments', row({ extra: { managed_by_rollout: 'alea-ro' } })),
    { kind: 'rollouts', name: 'alea-ro', label: 'Open Rollout' },
  );
  assert.deepEqual(
    resolveRelatedResource('rollouts', row({ kind: 'Rollout', extra: { workload_ref: 'Deployment/alea' } })),
    { kind: 'deployments', name: 'alea', label: 'Open Deployment' },
  );
  assert.deepEqual(
    resolveRelatedResource('hpas', row({ kind: 'HorizontalPodAutoscaler', extra: { reference: 'Rollout/alea' } })),
    { kind: 'rollouts', name: 'alea', label: 'Open Rollout' },
  );
});

test('running pods override a scaled-down Deployment status until the list catches up', () => {
  const scaled = row({ status: 'ScaledDown', ready: '0/0', health: 'warn' });
  assert.equal(scaledDownPodStatus('deployments', scaled, 4), '4 ready (pods)');
  assert.equal(scaledDownPodStatus('deployments', scaled, 0), '0 ready (pods)');
  assert.equal(scaledDownPodStatus('deployments', scaled, null), null);
  assert.equal(scaledDownPodStatus('statefulsets', scaled, 4), null);
  assert.equal(scaledDownPodStatus('deployments', row({ status: 'Rollout (Healthy)', ready: '4/4' }), 4), null);
});

test('matchesLabelSelector evaluates equality, inequality, set, and existence clauses', () => {
  const labels = { app: 'alea', tier: 'api', env: 'prod' };
  assert.equal(matchesLabelSelector(labels, 'app=alea,tier in (web,api),env!=staging,!canary,env'), true);
  assert.equal(matchesLabelSelector(labels, 'app=other'), false);
  assert.equal(matchesLabelSelector(labels, 'tier notin (api,worker)'), false);
  assert.equal(matchesLabelSelector(labels, '!env'), false);
  assert.equal(matchesLabelSelector(labels, 'missing'), false);
});
