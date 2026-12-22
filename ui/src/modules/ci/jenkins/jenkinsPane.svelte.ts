// The jobs pane's state (CI/CD DESIGN §3, §6): the filter, which groups are
// folded, the list's scroll, the window's recent jobs, the person's pins, the
// landing setting — restored per connection from jenkinsViewState and saved
// on change — and the Waiting / Pinned / Recent groups built from them.
import { jenkinsApi } from '../../../lib/api/jenkins';
import type { JenkinsJobExt, JenkinsPin, JenkinsStatus } from '../../../lib/api/types';
import { toastError } from '../../../lib/toastError';
import { findJob, isContainer, jobLabel } from './jenkinsModel';
import { pinMemory } from './jenkinsPageMemory';
import type { GroupEntry } from './jobGroups';
import {
  getJenkinsLanding,
  setJenkinsLanding,
  setJenkinsViewState,
  touchRecent,
  type JenkinsControllerViewState,
  type JenkinsLanding,
  type JobGroup,
  type RecentJob,
} from './jenkinsViewState';

export class JenkinsPane {
  filter = $state('');
  collapsed = $state.raw<JobGroup[]>([]);
  listScroll = $state(0);
  recents = $state.raw<RecentJob[]>([]);
  pins = $state.raw<JenkinsPin[]>(pinMemory.pins ?? []);
  landing = $state<JenkinsLanding>(getJenkinsLanding());
  /** Builds paused on an input step: `status.waiting_input`, read in the
   *  status request the console already makes. */
  readonly waiting = $derived.by<GroupEntry[]>(() =>
    (this.status()?.waiting_input ?? []).map((w) => ({ job: w.job, number: w.number, note: 'Waiting for input' })),
  );
  private pinRevision = 0;
  private pinWrites = new Map<string, Promise<void>>();
  /** Settles when the pins read started by `loadPins` has answered. */
  pinsReady: Promise<unknown> = Promise.resolve();

  readonly collapsedSet = $derived(new Set(this.collapsed));
  readonly pinnedHere = $derived(new Set(this.pins.filter((p) => p.controller_id === this.ctrl().id).map((p) => p.job)));

  constructor(
    private readonly ctrl: () => { id: string; name: string },
    private readonly status: () => JenkinsStatus | null = () => null,
  ) {}

  /** A connection's kept pane (mount or switch). */
  restore(saved: JenkinsControllerViewState | null): void {
    this.filter = saved?.filter ?? '';
    this.collapsed = saved?.collapsed ?? [];
    this.listScroll = saved?.listScroll ?? 0;
    this.recents = saved?.recents ?? [];
  }

  private keep(patch: Partial<JenkinsControllerViewState>): void {
    setJenkinsViewState(this.ctrl().id, patch);
  }

  setFilter(v: string): void {
    this.filter = v;
    this.keep({ filter: v });
  }

  setScroll(top: number): void {
    this.keep({ listScroll: top });
  }

  toggleGroup(g: JobGroup): void {
    this.collapsed = this.collapsedSet.has(g) ? this.collapsed.filter((x) => x !== g) : [...this.collapsed, g];
    this.keep({ collapsed: this.collapsed });
  }

  toggleLanding(): void {
    this.landing = this.landing === 'hot' ? 'place' : 'hot';
    setJenkinsLanding(this.landing);
  }

  /** The window's recent jobs: `job` first. */
  touch(r: Omit<RecentJob, 'at'>): void {
    this.recents = touchRecent(this.ctrl().id, r);
  }

  /** Every connection's pins (the Pinned group shows them all, others
   *  labelled); `refresh` on the strip's existing 15 s tick refreshes the
   *  pinned jobs' facts in the daemon. False when the read failed. */
  loadPins(refresh = false): Promise<boolean> {
    const revision = ++this.pinRevision;
    const read = jenkinsApi
      .pins(undefined, refresh)
      .then((p) => {
        if (revision === this.pinRevision && !this.pinWrites.size) this.pins = pinMemory.pins = p;
        return true;
      })
      .catch(() => false); // keep the last list; the group is a convenience
    this.pinsReady = read;
    return read;
  }

  async togglePin(full: string, on: boolean): Promise<void> {
    const { id, name } = this.ctrl();
    const key = JSON.stringify([id, full]);
    const prior = this.pinWrites.get(key);
    const write = async () => {
      if (prior) await prior;
      this.pinRevision++;
      const matches = (p: JenkinsPin) => p.controller_id === id && p.job === full;
      const before = this.pins.find(matches);
      if (on === !!before) return;
      this.pins = pinMemory.pins = on
        ? [...this.pins, { controller_id: id, controller_name: name, job: full, created_at: new Date().toISOString() }]
        : this.pins.filter((p) => !matches(p));
      try {
        if (on) await jenkinsApi.pin(id, full);
        else await jenkinsApi.unpin(id, full);
      } catch (e) {
        // Restore only this job, preserving other pins changed meanwhile.
        this.pins = pinMemory.pins = before ? [...this.pins, before] : this.pins.filter((p) => !matches(p));
        toastError(`Couldn’t ${on ? 'pin' : 'unpin'} ${jobLabel(full)}`, e);
      }
      this.pinRevision++;
    };
    const pending = write();
    this.pinWrites.set(key, pending);
    await pending;
    if (this.pinWrites.get(key) === pending) this.pinWrites.delete(key);
  }

  /** The groups above the tree, from the pins, the recents and the tree. */
  groups(tree: readonly JenkinsJobExt[]): { waiting: GroupEntry[]; pinned: GroupEntry[]; recent: GroupEntry[] } {
    const id = this.ctrl().id;
    return {
      waiting: this.waiting,
      pinned: this.pins.map((p) => {
        const here = p.controller_id === id;
        return {
          job: p.job,
          build: p.last_build ?? (here ? findJob(tree, p.job)?.last_build : undefined) ?? null,
          at: p.last_build?.timestamp,
          where: here ? undefined : p.controller_name,
          controller: here ? undefined : p.controller_id,
        };
      }),
      recent: this.recents.map((r) => ({
        job: r.job,
        build: findJob(tree, r.job)?.last_build ?? (r.number !== null ? { number: r.number, result: r.result, building: r.building, timestamp: r.at, duration_ms: 0 } : null),
        at: r.at,
      })),
    };
  }
}

/** Leaf jobs the tree holds (the All jobs count). */
export function leafCount(tree: readonly JenkinsJobExt[]): number {
  let n = 0;
  for (const j of tree) n += (isContainer(j) ? 0 : 1) + (j.children ? leafCount(j.children) : 0);
  return n;
}
