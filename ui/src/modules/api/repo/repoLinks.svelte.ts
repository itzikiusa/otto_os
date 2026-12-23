// Which collections were read from a repository, this person's readings, and
// the one dialog that shows them. A reading runs in the daemon: closing the
// dialog changes nothing, and a toast says when it is done.
import { api } from '../../../lib/api/client';
import type { Id, RepoJob, RepoLink } from '../../../lib/api/types';
import type { MenuItem } from '../../../lib/contextmenu.svelte';
import { router } from '../../../lib/router.svelte';
import { apiClient } from '../../../lib/stores/apiClient.svelte';
import { toastError } from '../../../lib/toastError';
import { toasts } from '../../../lib/toast.svelte';
import { justEnded } from './repoJobs';

export const repoBase = (wid: Id): string => `/workspaces/${encodeURIComponent(wid)}/api-client`;

class RepoLinks {
  links = $state.raw<ReadonlyMap<Id, RepoLink>>(new Map());
  jobs = $state.raw<readonly RepoJob[]>([]);
  /** The open dialog: a job to show, or null to pick a repository. */
  dialog = $state.raw<{ jobId: Id | null } | null>(null);
  private seq = 0;

  /** Re-read both lists. A failure keeps what is shown; the collection's own
   *  view and the dialog report theirs. */
  async refresh(): Promise<void> {
    const wid = apiClient.wsId();
    if (!wid) return;
    const seq = ++this.seq;
    const [links, jobs] = await Promise.allSettled([
      api.get<RepoLink[]>(`${repoBase(wid)}/repo/collections`),
      api.get<RepoJob[]>(`${repoBase(wid)}/repo/jobs`),
    ]);
    if (seq !== this.seq || apiClient.wsId() !== wid) return;
    if (links.status === 'fulfilled') this.links = new Map(links.value.map((l) => [l.collection_id, l]));
    if (jobs.status === 'fulfilled') {
      for (const job of justEnded(this.jobs, jobs.value, this.dialog?.jobId ?? null)) this.tell(job);
      this.jobs = jobs.value;
    }
  }

  private tell(job: RepoJob): void {
    const ready = job.stage === 'ready';
    toasts.push(
      ready ? 'success' : 'error',
      ready ? `Finished reading ${job.name}` : `Couldn’t read ${job.name}`,
      ready ? 'Nothing is saved until you review it.' : (job.error ?? undefined),
      12000,
      { action: { label: ready ? 'Review' : 'Show', run: () => this.open(job.id) } },
    );
  }

  open(jobId: Id | null = null): void {
    this.dialog = { jobId };
  }

  close(): void {
    this.dialog = null;
  }

  /** Read the repository of a collection again and show what changed. */
  async update(collectionId: Id): Promise<void> {
    const wid = apiClient.wsId();
    if (!wid) return;
    try {
      const job = await api.post<RepoJob>(`${repoBase(wid)}/repo/jobs`, { collection_id: collectionId });
      this.open(job.id);
      void this.refresh();
    } catch (e) {
      toastError('Couldn’t read the repository', e);
    }
  }

  /** Extra rows of a collection's menu. */
  menu(collectionId: Id, canEdit: boolean): MenuItem[] {
    if (!this.links.has(collectionId)) return [];
    return [
      { label: 'Compare with the code', icon: 'branch', action: () => router.go(`api/repo/${collectionId}`) },
      ...(canEdit ? [{ label: 'Update from repo…', icon: 'refresh', action: () => void this.update(collectionId) } satisfies MenuItem] : []),
      { separator: true },
    ];
  }

  reset(): void {
    this.seq++;
    this.links = new Map();
    this.jobs = [];
    this.dialog = null;
  }
}

export const repoLinks = new RepoLinks();

if (typeof window !== 'undefined') {
  window.addEventListener('otto:auth-changed', () => repoLinks.reset());
}
