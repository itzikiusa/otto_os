// One job's build facts (docs/contracts/api.md "Jenkins: pins, build facts,
// history and search"): the newest page, read once when the job is opened
// (the build picker and the facts row read it), and the History tab's own
// filtered, paged list with stage ticks. Kept per connection in page memory
// (jenkinsPageMemory.ts), so a return paints it without a request. The daemon
// answers from its own copy at once; when work runs behind it (new builds,
// stage ticks) the store asks once more with `fresh` and swaps the answer in.
import { jenkinsApi } from '../../../lib/api/jenkins';
import { loadErrorText } from '../../../lib/loadError';
import type { JenkinsBuildFacts, JenkinsHistory, JenkinsResultFilter } from '../../../lib/api/types';
import type { HistoryResult } from './jenkinsViewState';
import { SvelteMap } from 'svelte/reactivity';

/** A read younger than this is not repeated when the person comes back. */
export const FRESH_MS = 60_000;
/** How many jobs / builds / lists page memory keeps. */
export const KEEP = 30;
/** Put `k` newest in a kept map; the oldest beyond KEEP go. */
export function keep<V>(m: Map<string, V>, k: string, v: V): void {
  m.delete(k);
  m.set(k, v);
  while (m.size > KEEP) m.delete(m.keys().next().value!);
}
const fresh = (at: number | undefined) => Date.now() - (at ?? 0) < FRESH_MS;

/** The History tab's filter words → the route's `result`. */
const RESULT: Record<HistoryResult, JenkinsResultFilter | undefined> = {
  all: undefined,
  success: 'success',
  failure: 'failure',
  running: 'running',
  aborted: 'aborted',
};

export class JenkinsHistoryStore {
  /** The job the data below belongs to. */
  job = $state<string | null>(null);
  /** The newest page, unfiltered (picker, facts row). */
  recent = $state.raw<JenkinsHistory | null>(null);
  recentError = $state('');
  /** The History tab: what it shows, for which query. */
  tab = $state.raw<JenkinsHistory | null>(null);
  tabKey = $state('');
  tabLoading = $state(false);
  tabMore = $state(false);
  tabError = $state('');
  /** The daemon is reading new builds / stage ticks behind the list shown. */
  tabRefreshing = $state(false);
  /** When the History tab's list was last read (ms). */
  tabAt = 0;
  /** Every History list read, by query (the last KEEP): a return paints it at once. */
  readonly tabs = new SvelteMap<string, { r: JenkinsHistory; at: number }>();
  /** Each job's newest page (the last KEEP). */
  private recents = new Map<string, { r: JenkinsHistory; at: number }>();
  private seq = 0;
  private tabSeq = 0;

  /** The cached facts of build `n` of the open job. */
  facts(n: number | null): JenkinsBuildFacts | undefined {
    if (n === null) return undefined;
    return this.recent?.rows.find((r) => r.number === n) ?? this.tab?.rows.find((r) => r.number === n);
  }

  /** A job was opened (or its builds changed): read its newest page. */
  async open(ctrlId: string, job: string, isCurrent: () => boolean, refresh = true): Promise<void> {
    const kept = this.recents.get(job);
    if (this.job !== job) {
      this.job = job;
      this.recent = kept?.r ?? null;
      this.tabSeq++;
      this.tabLoading = this.tabMore = this.tabRefreshing = false;
      this.tabError = this.recentError = '';
      this.tab = null;
      this.tabKey = '';
    }
    if (refresh && kept && fresh(kept.at)) return;
    const my = ++this.seq;
    const show = (r: JenkinsHistory): boolean => {
      if (my !== this.seq || !isCurrent() || this.job !== job) return false;
      this.recent = r;
      keep(this.recents, job, { r, at: Date.now() });
      this.recentError = '';
      return true;
    };
    try {
      // Request stage ticks (`stages: true`) so stage timing baselines (OT-25.05) and
      // stage-level failure history (OT-25.02) have real comparable stage samples on cold open.
      show(await jenkinsApi.history(ctrlId, job, { refresh, limit: 30, stages: true }, (fresh) => void fresh.then(show, () => {})));
    } catch (e) {
      if (my === this.seq && isCurrent()) this.recentError = loadErrorText(e);
    }
  }

  /** The History tab's list for (search, result); `more` appends the next page. */
  async loadTab(ctrlId: string, job: string, search: string, result: HistoryResult, isCurrent: () => boolean, more = false): Promise<void> {
    const key = `${job}\n${search.trim()}\n${result}`;
    // Returning to a warm tab can skip loadTab entirely. Page from the
    // displayed query, even when the last request was for a different one.
    if (this.job !== null && this.job !== job) return;
    const cached = this.tabs.get(key)?.r;
    const offset = more ? cached?.next_offset : 0;
    if (more && offset === undefined) return;
    const my = ++this.tabSeq;
    if (more) this.tabMore = true;
    else this.tabLoading = true;
    const o = { offset, limit: 50, q: search.trim() || undefined, result: RESULT[result], stages: true };
    const before = more && cached ? cached.rows : [];
    const show = (r: JenkinsHistory, refreshing: boolean): boolean => {
      if (my !== this.tabSeq || !isCurrent()) return false;
      this.tab = more ? { ...r, rows: [...before, ...r.rows] } : r;
      this.tabKey = key;
      this.tabAt = Date.now();
      keep(this.tabs, key, { r: this.tab, at: this.tabAt });
      this.tabError = '';
      this.tabLoading = this.tabMore = false;
      this.tabRefreshing = refreshing;
      return true;
    };
    try {
      // The rows show at once; the same page again once the work behind them landed.
      let behind = undefined as Promise<JenkinsHistory> | undefined;
      show(await jenkinsApi.history(ctrlId, job, o, (fresh) => (behind = fresh)), behind !== undefined);
      if (behind) show(await behind, false);
    } catch (e) {
      if (my === this.tabSeq && isCurrent()) this.tabError = loadErrorText(e);
    } finally {
      if (my === this.tabSeq) {
        this.tabLoading = false;
        this.tabMore = false;
        this.tabRefreshing = false;
      }
    }
  }
}
