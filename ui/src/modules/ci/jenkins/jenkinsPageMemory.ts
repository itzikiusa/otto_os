// What the CI/CD page's Jenkins console holds per connection, kept in memory
// when the page unmounts: the job tree, the open job's build list and build,
// its history, and the person's pins. A return to the page paints all of it in
// the first frame — no request before paint — and refreshes in the background
// (DESIGN §11 "Return to the CI page"). Dropped on sign-out.
import type { JenkinsJobViewExt, JenkinsPin } from '../../../lib/api/types';
import { JenkinsBuildStore } from './jenkinsBuildStore.svelte';
import { JenkinsHistoryStore } from './jenkinsHistoryStore.svelte';
import { JenkinsTreeStore } from './jenkinsTreeStore.svelte';

export interface PageMemory {
  tree: JenkinsTreeStore;
  build: JenkinsBuildStore;
  history: JenkinsHistoryStore;
  /** The open job's build list (`GET …/job`). */
  jobView: { job: string; view: JenkinsJobViewExt } | null;
  /** When the tree, build list and pins were last read (ms): a return under FRESH_MS reads none again. */
  readAt: number;
}

/** A read younger than this is not repeated when the person comes back. */
export const FRESH_MS = 60_000;

const pages = new Map<string, PageMemory>();
/** The person's pins on every connection (one list: the Pinned group shows all). */
export const pinMemory: { pins: JenkinsPin[] | null } = { pins: null };

export function pageMemory(controllerId: string): PageMemory {
  let m = pages.get(controllerId);
  if (!m) {
    m = { tree: new JenkinsTreeStore(), build: new JenkinsBuildStore(), history: new JenkinsHistoryStore(), jobView: null, readAt: 0 };
    pages.set(controllerId, m);
  }
  return m;
}

/** The kept build is still in memory: a return paints it without a request. */
export function warmFor(m: PageMemory, saved: { job: string | null; number: number | null } | null): boolean {
  return !!saved?.job && m.tree.tree.length > 0 && m.jobView?.job === saved.job && !!m.build.view && m.build.number === saved.number;
}

export function clearPageMemory(): void {
  pages.clear();
  pinMemory.pins = null;
}

if (typeof window !== 'undefined') window.addEventListener('otto:auth-changed', clearPageMemory);
