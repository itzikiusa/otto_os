import { test } from 'node:test';
import assert from 'node:assert/strict';
import { loadSource } from './sourceHarness.ts';

// Kept state: a folder left open (reload, restart) whose children the tree
// read did not bring is read again, so it never shows open and empty.

type Job = { full_name: string; name: string; kind: string; children?: Job[] };

function setup() {
  const reads: Array<{ folder?: string; depth?: number }> = [];
  const pages: Record<string, Job[]> = {
    '': [{ full_name: 'acme', name: 'acme', kind: 'folder', children: [
      { full_name: 'acme/fleet', name: 'fleet', kind: 'folder' },
      { full_name: 'acme/app', name: 'app', kind: 'pipeline' },
    ] }],
    'acme/fleet': [{ full_name: 'acme/fleet/svc-01', name: 'svc-01', kind: 'folder' }],
    'acme/fleet/svc-01': [{ full_name: 'acme/fleet/svc-01/x', name: 'x', kind: 'pipeline' }],
  };
  const findJob = (jobs: Job[], full: string): Job | null => {
    for (const j of jobs) {
      if (j.full_name === full) return j;
      const hit = j.children ? findJob(j.children, full) : null;
      if (hit) return hit;
    }
    return null;
  };
  const { JenkinsTreeStore } = loadSource(new URL('../src/modules/ci/jenkins/jenkinsTreeStore.svelte.ts', import.meta.url), {
    './jenkinsExtApi': { jenkinsExtApi: { jobsPage: async (_c: string, o: { folder?: string; depth?: number } = {}) => { reads.push(o); return { jobs: structuredClone(pages[o.folder ?? '']), has_more: false }; } } },
    './jenkinsModel': { findJob, isContainer: (j: Job) => j.kind === 'folder', keepLoaded: (jobs: Job[]) => jobs },
  });
  return { store: new JenkinsTreeStore(), reads, findJob };
}

const settle = () => new Promise((r) => setTimeout(r, 0));

test('an open folder the tree read left unloaded is read, nested ones too', async () => {
  const { store, reads, findJob } = setup();
  store.open.add('acme');
  store.open.add('acme/fleet');
  store.open.add('acme/fleet/svc-01');
  await store.load('c1', () => true);
  await settle();
  await settle();
  assert.deepEqual(reads.map((r) => r.folder), [undefined, 'acme/fleet', 'acme/fleet/svc-01']);
  assert.equal(findJob(store.tree, 'acme/fleet/svc-01/x')?.name, 'x');
});

test('closed folders and loaded ones are not read', async () => {
  const { store, reads } = setup();
  store.open.add('acme');
  await store.load('c1', () => true);
  await settle();
  assert.deepEqual(reads.map((r) => r.folder), [undefined]);
});

test('the filter reads four levels deep; a controller switch allows it again', async () => {
  const { store, reads } = setup();
  await store.load('c1', () => true, 4);
  assert.equal(reads[0].depth, 4);
  await store.load('c1', () => true);
  assert.equal(reads[1].depth, undefined, 'the usual read stays shallow');
  store.deep = true;
  store.reset();
  assert.equal(store.deep, false);
});
