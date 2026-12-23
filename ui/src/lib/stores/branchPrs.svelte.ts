// The open pull request for a repo branch — Git's commit card ("Open pull
// request"), Threads' details card and "Pull request" surface — cached per
// repo:branch.
// One `GET /repos/{id}/prs?state=open` per key; `forget` re-reads.
import { api } from '../api/client';
import { gitApi } from '../api/git';
import type { GitAccount, GitProviderKind, PrSummary, Repo } from '../api/types';
import { forgeLabel } from '../gitNextStep';
import { syncResource } from '../resourceSync';

const ACCOUNTS_TTL_MS = 60_000;
const FAILED_RETRY_MS = 30_000;

class BranchPrs {
  private byKey = $state.raw<Record<string, PrSummary | null>>({});
  /** Keys whose repo has no account and the person none for its forge:
   *  "no PR" there means "can't look", which the surface says. */
  private unlinked = $state.raw<Record<string, boolean>>({});
  private inflight = new Set<string>();
  private genByKey = new Map<string, number>();
  private accountProviders: Set<GitProviderKind> | null = null;
  private accountsFetchedAt = 0;
  private accountsInflight: Promise<Set<GitProviderKind>> | null = null;
  private failedAt = new Map<string, number>();
  /** Bumped when a failed lookup's backoff ends, so `prFor` readers ask again. */
  private retryTick = $state(0);

  /** The open PR from `branch`, null when none (or unknown yet — see `checked`). */
  prFor(repo: Repo | null, branch: string | null): PrSummary | null {
    if (!repo || !branch || !repo.provider || !forgeLabel(repo)) return null;
    const key = `${repo.id}:${branch}`;
    if (key in this.byKey) return this.byKey[key];
    void this.retryTick;
    // A failed lookup is retried after a short backoff instead of being memoized as "no PR".
    if (Date.now() - (this.failedAt.get(key) ?? -Infinity) < FAILED_RETRY_MS) return null;
    queueMicrotask(() => void this.load(repo, branch, key));
    return null;
  }

  checked(repo: Repo | null, branch: string | null): boolean {
    return !repo || !branch || !repo.provider || !forgeLabel(repo) || `${repo.id}:${branch}` in this.byKey;
  }

  /** Whether `repo`'s PRs can't be read because no git account covers its
   *  forge (known once `checked`). */
  needsAccount(repo: Repo | null, branch: string | null): boolean {
    return !!repo && !!branch && !!this.unlinked[`${repo.id}:${branch}`];
  }

  forget(repo: Repo | null, branch: string | null): void {
    if (!repo || !branch) {
      this.accountProviders = null;
      this.accountsFetchedAt = 0;
      this.accountsInflight = null;
      return;
    }
    const key = `${repo.id}:${branch}`;
    this.genByKey.set(key, (this.genByKey.get(key) ?? 0) + 1);
    this.failedAt.delete(key);
    this.inflight.delete(key);
    const next = { ...this.byKey };
    delete next[key];
    this.byKey = next;
    if (this.unlinked[key]) {
      // A previously unlinked repo may now have an account configured.
      this.accountProviders = null;
      this.accountsFetchedAt = 0;
      this.accountsInflight = null;
      const { [key]: _gone, ...rest } = this.unlinked;
      this.unlinked = rest;
    }
  }

  /** A git account was added, edited or removed (here or on another
   *  client): re-read the forges, and re-ask every "needs an account" key. */
  accountsChanged(): void {
    this.forget(null, null);
    const keys = Object.keys(this.unlinked);
    if (!keys.length) return;
    const next = { ...this.byKey };
    for (const key of keys) {
      this.genByKey.set(key, (this.genByKey.get(key) ?? 0) + 1);
      this.inflight.delete(key);
      delete next[key];
    }
    this.byKey = next;
    this.unlinked = {};
  }

  private async ensureAccountProviders(): Promise<Set<GitProviderKind>> {
    const now = Date.now();
    if (this.accountProviders && now - this.accountsFetchedAt < ACCOUNTS_TTL_MS) {
      return this.accountProviders;
    }
    if (this.accountsInflight) return this.accountsInflight;
    const task = api
      .get<GitAccount[]>('/git/accounts')
      .then((list) => {
        const set = new Set<GitProviderKind>();
        if (Array.isArray(list)) {
          for (let i = 0; i < list.length; i++) {
            if (list[i]?.provider) set.add(list[i].provider);
          }
        }
        this.accountProviders = set;
        this.accountsFetchedAt = Date.now();
        return set;
      })
      .finally(() => {
        this.accountsInflight = null;
      });
    this.accountsInflight = task;
    return task;
  }

  /** Ask the forge again for `branch`, keeping the last answer until (and
   *  unless) there is a new one. Throws when the forge can't be asked. */
  async refresh(repo: Repo, branch: string): Promise<void> {
    const key = `${repo.id}:${branch}`;
    const gen = this.genByKey.get(key) ?? 0;
    const { pr, unlinked } = await this.lookUp(repo, branch);
    if ((this.genByKey.get(key) ?? 0) !== gen || unlinked) return;
    this.keep(key, pr);
  }

  /** `pr` (from `branch`) was just read; merged or closed, it is no longer the
   *  branch's open pull request. */
  put(repo: Repo, branch: string, pr: PrSummary): void {
    this.keep(`${repo.id}:${branch}`, pr.state === 'open' ? pr : null);
  }

  private keep(key: string, pr: PrSummary | null): void {
    if (key in this.byKey && JSON.stringify(this.byKey[key]) === JSON.stringify(pr)) return;
    this.failedAt.delete(key);
    this.byKey = { ...this.byKey, [key]: pr };
  }

  private async lookUp(repo: Repo, branch: string): Promise<{ pr: PrSummary | null; unlinked: boolean }> {
    if (!repo.provider) return { pr: null, unlinked: false };
    if (!repo.git_account_id && !(await this.ensureAccountProviders()).has(repo.provider)) return { pr: null, unlinked: true };
    const r = await gitApi.prs.list(repo.id, 'open', 1, 50);
    return { pr: r.items.find((p) => p.source_branch === branch) ?? null, unlinked: false };
  }

  private async load(repo: Repo, branch: string, key: string): Promise<void> {
    if (key in this.byKey || this.inflight.has(key)) return;
    const gen = this.genByKey.get(key) ?? 0;
    this.inflight.add(key);
    let pr: PrSummary | null = null;
    let unlinked = false;
    try {
      ({ pr, unlinked } = await this.lookUp(repo, branch));
    } catch {
      if ((this.genByKey.get(key) ?? 0) !== gen) return;
      this.failedAt.set(key, Date.now());
      setTimeout(() => this.retryTick++, FAILED_RETRY_MS);
      return;
    } finally {
      if ((this.genByKey.get(key) ?? 0) === gen) this.inflight.delete(key);
    }
    if ((this.genByKey.get(key) ?? 0) !== gen) return;
    this.failedAt.delete(key);
    if (unlinked) this.unlinked = { ...this.unlinked, [key]: true };
    this.byKey = { ...this.byKey, [key]: pr };
  }
}

export const branchPrs = new BranchPrs();

// ws.md § `resource_changed`: an account change elsewhere can turn "connect
// an account" into a real PR lookup (and back).
if (typeof window !== 'undefined') {
  syncResource({ kinds: ['git_account'], refetch: () => branchPrs.accountsChanged() });
}
