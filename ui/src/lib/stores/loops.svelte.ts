// Older goal loops store (goal.md §5.2): the read-only history's list and
// open detail. Goal Loops are now goals in Workflows: no loop runs any more, so
// nothing here starts, steers or polls one; Delete history is the one write.

import { api } from '../api/client';
import { loadErrorText } from '../loadError';
import type { GoalLoop, GoalLoopDetail, GoalLoopIteration } from '../api/types';
import { latestOnly } from '../latest';

class LoopsStore {
  list: GoalLoop[] = $state.raw([]);
  /** Raw: replaced wholesale per fetch. The detail is the SUMMARY shape — older iterations' `plan`/`context_*` are blank and
   *  read on expand via {@link loadIteration} (backlog B6 / SE-08). */
  detail: GoalLoopDetail | null = $state.raw(null);
  /** Full iterations fetched on expand, keyed `${loopId}:${idx}` (a finished
   *  loop's iterations never change). */
  fullIterations: Record<string, GoalLoopIteration> = $state.raw({});
  loadingList = $state(false);
  /** Last list-load failure (human text) — shown inline with Retry, never as "no loops". */
  listError = $state<string | null>(null);
  loadingDetail = $state(false);
  /** Last detail-load failure (human text) — shown inline with Retry. A prior
   *  detail for the SAME loop stays in place (transient failure); a failure
   *  opening a DIFFERENT loop clears it so the page never shows the wrong loop. */
  detailError = $state<string | null>(null);
  private detailId: string | null = null;
  private detailGeneration = 0;
  /** Every detail fetch takes a ticket: a slower answer never lands last. */
  private detailSeq = latestOnly();

  /** The workspace the list was last loaded for. */
  listWs = $state('');
  private deletedDuringRead = new Set<string>();
  private listGeneration = 0;
  private listRead: Promise<void> = Promise.resolve();
  /** A change was announced while the list was loading: one read after it. */
  private afterLoad: Promise<void> | null = null;

  loadList(workspaceId: string): Promise<void> {
    return (this.listRead = this.readList(workspaceId));
  }

  private async readList(workspaceId: string): Promise<void> {
    // Another workspace's loops are not "stale data" for this one.
    if (this.listWs !== workspaceId) { this.list = []; this.listError = null; this.afterLoad = null; }
    const generation = ++this.listGeneration;
    this.deletedDuringRead.clear();
    this.listWs = workspaceId;
    this.loadingList = true;
    try {
      const list = await api.get<GoalLoop[]>(`/workspaces/${encodeURIComponent(workspaceId)}/goal-loops`);
      // A slower load for a workspace we've since left must not land here.
      if (this.listWs !== workspaceId || generation !== this.listGeneration) return;
      this.list = list.filter(l => !this.deletedDuringRead.has(l.id));
      this.listError = null;
    } catch (e) {
      if (this.listWs === workspaceId && generation === this.listGeneration) this.listError = loadErrorText(e);
    } finally {
      if (this.listWs === workspaceId && generation === this.listGeneration) this.loadingList = false;
    }
  }

  /** Re-read a list already on screen (deleted or continued elsewhere): no
   *  loading state, and a failed read keeps what is shown. Resolves once the
   *  list is newer than the call, so "is the open loop gone?" is asked of it. */
  async refreshList(workspaceId: string): Promise<void> {
    if (this.listWs !== workspaceId) return;
    if (this.loadingList) {
      if (!this.afterLoad) {
        const next: Promise<void> = this.listRead.then(() => {
          if (this.afterLoad === next) this.afterLoad = null;
          return this.refreshList(workspaceId);
        });
        this.afterLoad = next;
      }
      return this.afterLoad;
    }
    this.deletedDuringRead.clear();
    const generation = ++this.listGeneration;
    try {
      const list = await api.bg.get<GoalLoop[]>(`/workspaces/${encodeURIComponent(workspaceId)}/goal-loops`);
      if (this.listWs !== workspaceId || generation !== this.listGeneration) return;
      this.list = list.filter((l) => !this.deletedDuringRead.has(l.id));
      this.listError = null;
    } catch {
      /* the next cue or a reconnect reads again */
    }
  }

  /** The open loop changed elsewhere (continued as a goal): the same quiet read. */
  async refreshDetail(): Promise<void> {
    const id = this.detailId;
    if (!id || this.loadingDetail) return;
    const t = this.detailSeq.begin();
    try {
      const d = await api.bg.get<GoalLoopDetail>(`/goal-loops/${encodeURIComponent(id)}?summary=true`);
      if (t.current) { this.detail = d; this.detailError = null; }
    } catch {
      /* what is shown stays */
    }
  }

  /** Load the open detail. Opening another loop drops the previous one at once. */
  async loadDetail(id: string): Promise<void> {
    if (this.detailId !== id) {
      this.detailId = id;
      this.detailGeneration++;
      this.detailSeq.cancel();
      this.detail = null;
      this.fullIterations = {};
      this.detailError = null;
    }
    await this.fetchDetail(id);
  }

  /** Resolves false on failure; never rejects. */
  private async fetchDetail(id: string, signal?: AbortSignal): Promise<boolean> {
    const t = this.detailSeq.begin();
    this.loadingDetail = true;
    try {
      const path = `/goal-loops/${id}?summary=true`;
      const d = await api.get<GoalLoopDetail>(path, signal);
      // A newer fetch (or closeDetail) superseded this one: its answer wins.
      if (!t.current) return true;
      this.detail = d;
      this.detailError = null;
      return true;
    } catch (e) {
      if (signal?.aborted || !t.current) return true;
      // Leave the prior detail in place on a transient failure of the same loop.
      if (this.detail && this.detail.loop.id !== id) this.detail = null;
      this.detailError = loadErrorText(e);
      return false;
    } finally {
      if (t.current) this.loadingDetail = false;
    }
  }

  /** Cached full iteration (plan/context bodies), if fetched. */
  fullIteration(loopId: string, it: GoalLoopIteration): GoalLoopIteration | null {
    return this.fullIterations[`${loopId}:${it.idx}`] ?? null;
  }

  /** Fetch one iteration's full bodies (on expand). */
  async loadIteration(loopId: string, it: GoalLoopIteration, signal?: AbortSignal): Promise<GoalLoopIteration> {
    const key = `${loopId}:${it.idx}`;
    const hit = this.fullIterations[key];
    if (hit) return hit;
    const generation = this.detailGeneration;
    const full = await api.get<GoalLoopIteration>(`/goal-loops/${encodeURIComponent(loopId)}/iterations/${it.idx}`, signal);
    if (generation === this.detailGeneration) this.fullIterations = { ...this.fullIterations, [key]: full };
    return full;
  }

  closeDetail(): void {
    this.detailId = null;
    this.detailGeneration++;
    this.detailSeq.cancel();
    this.loadingDetail = false;
    this.detail = null;
    this.fullIterations = {};
    this.detailError = null;
  }

  async remove(id: string): Promise<void> {
    await api.del(`/goal-loops/${encodeURIComponent(id)}`);
    this.deletedDuringRead.add(id);
    this.list = this.list.filter((l) => l.id !== id);
    if (this.detailId === id) this.closeDetail();
  }
}

export const loops = new LoopsStore();
