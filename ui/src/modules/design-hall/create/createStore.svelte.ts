import { safeJsonParse } from '../../../lib/safeJson.ts';
// Create's shared state. Module-level on purpose: the work a person started
// keeps being watched while they browse elsewhere in the app, and every
// Create screen picks it up again (the jobs themselves run in the daemon).
//
// • engine  — the local making kit (Otto Forge): ready or not, and which 3D
//             provider Create uses. No provider list is ever shown.
// • jobs    — single-item 3D jobs, polled every 2 s while one runs (paused
//             while the window is hidden; the daemon keeps working).
// • productions — Smart plans, polled every second while planning/running
//             (several at once: each takes its turn in the daemon), with
//             one counting-down time left each and which finished ones were
//             opened (the rest show as "Ready to look" on the first page).
// • pending — what a job was for (kind, idea, where), kept in localStorage so
//             a reload still files the finished model with its idea.

import { ApiError } from '../../../lib/api/client';
import * as mapi from '../../../lib/api/media';
import * as papi from '../../../lib/api/productions';
import { updateArtifact } from '../../../lib/api/design';
import { canViewAudio } from '../../../lib/design/audioAccess';
import { loadErrorText } from '../../../lib/loadError';
import { pollWhileVisible, type Poller } from '../../../lib/poll';
import type { Media3dJob, Media3dProvider, Production, TtsProvider } from '../../../lib/api/types';
import type { CreateKind, UseWhere } from './plan';
import { nextEta, type Eta, type LiveProduction } from './progress';

export interface CreationMeta {
  kind: CreateKind;
  idea: string;
  where: UseWhere;
  picture?: boolean;
  /** A change: the version number shown before it, for "Keep new / Go back". */
  before?: number;
}

const PENDING_KEY = 'otto.create.pending';
const ACTIVE = new Set(['queued', 'running']);
const PROD_ACTIVE = new Set(['planning', 'running']);
const LOOKED_KEY = 'otto.create.looked';
/** A finished creation stays on the "In progress" strip as "Ready to look" for a day, until it is opened. */
const READY_FOR_MS = 86_400_000;

function readLooked(): Record<string, true> {
  try {
    const ids = safeJsonParse<string[]>(localStorage.getItem(LOOKED_KEY), []);
    return Object.fromEntries(ids.map((id) => [id, true as const]));
  } catch {
    return {};
  }
}

function readPending(): Record<string, CreationMeta> {
  try {
    return safeJsonParse<Record<string, CreationMeta>>(localStorage.getItem(PENDING_KEY), {});
  } catch {
    return {};
  }
}
function writePending(p: Record<string, CreationMeta>): void {
  try {
    localStorage.setItem(PENDING_KEY, JSON.stringify(p));
  } catch {
    /* private mode */
  }
}

/** The 3D provider Create uses: the built-in Otto Forge when ready, else any ready provider that can do every stage. */
export function pickEngine(ps: Media3dProvider[]): Media3dProvider | null {
  const ok = (p: Media3dProvider) => p.enabled && p.ready && p.capabilities.supported_stages.includes('generate');
  const full = (p: Media3dProvider) => ['rig', 'animate'].every((s) => p.capabilities.supported_stages.includes(s as 'rig'));
  return ps.find((p) => p.id === 'otto-forge' && ok(p)) ?? ps.find((p) => ok(p) && full(p)) ?? null;
}

/** The voice maker: a ready local voice server (Otto Forge voices) first, else the built-in Mac voices. */
export function pickVoiceProvider(ps: TtsProvider[]): TtsProvider | null {
  const ok = (p: TtsProvider) => p.enabled && p.ready;
  return ps.find((p) => ok(p) && p.kind === 'kokoro') ?? ps.find((p) => ok(p) && p.kind !== 'macos_say') ?? ps.find(ok) ?? null;
}

/** A picture chosen on one screen, handed to the next (never persisted). */
export interface PickedPicture {
  b64: string;
  mime: string;
  name: string;
  url: string;
}

/** Read a picked file as base64 for a 3D job (≤ 12 MB, like the server) off
 *  the main-thread JS string loop via `FileReader.readAsDataURL`. */
export async function readPicture(file: File): Promise<PickedPicture> {
  if (!/^image\/(png|jpeg|webp)$/.test(file.type)) throw new Error('Please use a photo or drawing (PNG, JPEG or WebP).');
  if (file.size > 12 * 1024 * 1024) throw new Error('That picture is too big. Please use one under 12 MB.');
  let b64: string;
  if (typeof FileReader !== 'undefined') {
    b64 = await new Promise<string>((resolve, reject) => {
      const reader = new FileReader();
      reader.onload = () => {
        const res = typeof reader.result === 'string' ? reader.result : '';
        const comma = res.indexOf(',');
        resolve(comma >= 0 ? res.slice(comma + 1) : res);
      };
      reader.onerror = () => reject(reader.error ?? new Error('Couldn’t read picture'));
      reader.readAsDataURL(file);
    });
  } else {
    const buf = new Uint8Array(await file.arrayBuffer());
    let bin = '';
    for (let i = 0; i < buf.length; i += 0x8000) bin += String.fromCharCode(...buf.subarray(i, i + 0x8000));
    b64 = btoa(bin);
  }
  return { b64, mime: file.type, name: file.name, url: URL.createObjectURL(file) };
}

function revokePictureUrl(p: PickedPicture | null): void {
  if (p?.url && p.url.startsWith('blob:') && typeof URL !== 'undefined' && typeof URL.revokeObjectURL === 'function') {
    try { URL.revokeObjectURL(p.url); } catch { /* already revoked */ }
  }
}

class CreateStore {
  private _picture = $state<PickedPicture | null>(null);
  get picture(): PickedPicture | null {
    return this._picture;
  }
  set picture(next: PickedPicture | null) {
    const prev = this._picture;
    if (prev && prev.url !== next?.url) revokePictureUrl(prev);
    this._picture = next;
  }
  clearPicture(): void {
    this.picture = null;
  }
  destroy(): void {
    this.clearPicture();
    this.jobPoll?.stop();
    this.jobPoll = null;
    this.prodPoll?.stop();
    this.prodPoll = null;
  }
  engine = $state<{ loading: boolean; provider: Media3dProvider | null; error: string | null; checked: boolean }>({
    loading: false,
    provider: null,
    error: null,
    checked: false,
  });
  jobs = $state.raw<Record<string, Media3dJob>>({});
  productions = $state.raw<Record<string, LiveProduction>>({});
  /** Each production's one time left: the server's estimate, counted down between its changes. */
  eta = $state<Record<string, Eta>>({});
  /** Finished creations already opened (they leave the "In progress" strip). */
  looked = $state<Record<string, true>>(readLooked());
  /** Notes written on a piece while the rest was still being made, offered on the scene when it is done. */
  laterNotes = $state<Record<string, string[]>>({});
  /** The sound and music maker: ready, missing, or not asked yet (null). */
  soundReady = $state<boolean | null>(null);
  /** The notes pinned with the last change asked for, per production or thing (shown in "Here's what I'll change"). */
  lastNotes = $state<Record<string, string[]>>({});
  private jobPoll: Poller | null = null;
  private prodPoll: Poller | null = null;
  private jobFails = new Map<string, number>();
  private jobNextPollAt = new Map<string, number>();

  private soundReqId = 0;
  private jobReqIds = new Map<string, number>();
  private prodReqIds = new Map<string, number>();

  async loadSoundEngine(): Promise<void> {
    if (!canViewAudio()) return;
    const reqId = ++this.soundReqId;
    try {
      const ready = (await mapi.getAudioEngine()).state === 'ready';
      if (reqId === this.soundReqId) this.soundReady = ready;
    } catch {
      if (reqId === this.soundReqId) this.soundReady = false;
    }
  }

  async loadEngine(force = false): Promise<void> {
    if (this.engine.loading || (this.engine.checked && !force)) return;
    this.engine.loading = true;
    this.engine.error = null;
    try {
      this.engine.provider = pickEngine(await mapi.list3dProviders());
    } catch (e) {
      this.engine.error = loadErrorText(e);
    } finally {
      this.engine.loading = false;
      this.engine.checked = true;
    }
  }

  /** Providers were changed elsewhere: look again without the "Checking" state. */
  async syncEngine(): Promise<void> {
    if (this.engine.loading) return;
    const ps = await mapi.list3dProviders().catch(() => null);
    if (!ps || this.engine.loading) return;
    this.engine.provider = pickEngine(ps);
    this.engine.error = null;
    this.engine.checked = true;
  }

  /** Pick up the workspace's running jobs (a reload, another window). */
  async resume(workspaceId: string): Promise<void> {
    try {
      for (const j of await mapi.list3dJobs({ workspace_id: workspaceId, limit: 20 })) {
        if (ACTIVE.has(j.status)) this.track(j);
      }
    } catch {
      /* the screens show their own load errors */
    }
  }

  meta(jobId: string): CreationMeta | null {
    return readPending()[jobId] ?? null;
  }

  async start(body: Parameters<typeof mapi.start3dJob>[0], meta: CreationMeta | null): Promise<Media3dJob> {
    const job = await mapi.start3dJob(body);
    if (meta) writePending({ ...readPending(), [job.id]: meta });
    this.track(job);
    return job;
  }

  async stop(jobId: string): Promise<void> {
    const canceled = await mapi.cancel3dJob(jobId);
    this.jobs = { ...this.jobs, [jobId]: canceled };
  }

  private readonly activeJobByArtifact = $derived.by(() => {
    const byArtifact = new Map<string, Media3dJob>();
    for (const j of Object.values(this.jobs)) {
      if (!ACTIVE.has(j.status)) continue;
      const a = j.target_artifact_id;
      const b = j.artifact_id;
      if (a) {
        const cur = byArtifact.get(a);
        if (!cur || j.created_at > cur.created_at) byArtifact.set(a, j);
      }
      if (b && b !== a) {
        const cur = byArtifact.get(b);
        if (!cur || j.created_at > cur.created_at) byArtifact.set(b, j);
      }
    }
    return byArtifact;
  });

  activeJobForArtifact(artifactId: string): Media3dJob | null {
    return this.activeJobByArtifact.get(artifactId) ?? null;
  }

  track(job: Media3dJob): void {
    this.jobs = { ...this.jobs, [job.id]: job };
    this.jobFails.delete(job.id);
    this.jobNextPollAt.delete(job.id);
    this.jobPoll ??= pollWhileVisible(() => this.pollJobs(), { ms: 2000, immediate: false });
  }

  async refreshJob(jobId: string): Promise<Media3dJob> {
    const reqId = (this.jobReqIds.get(jobId) ?? 0) + 1;
    this.jobReqIds.set(jobId, reqId);
    const j = await mapi.get3dJob(jobId);
    if (this.jobReqIds.get(jobId) !== reqId) return this.jobs[jobId] ?? j;
    this.jobs = { ...this.jobs, [jobId]: j };
    this.jobFails.delete(jobId);
    this.jobNextPollAt.delete(jobId);
    if (ACTIVE.has(j.status)) this.track(j);
    else await this.settle(j);
    return j;
  }

  private async pollJobs(): Promise<void> {
    const now = Date.now();
    const live = Object.values(this.jobs).filter((j) => ACTIVE.has(j.status));
    if (!live.length) {
      this.jobPoll?.stop();
      this.jobPoll = null;
      return;
    }
    const due = live.filter((j) => (this.jobNextPollAt.get(j.id) ?? 0) <= now);
    if (!due.length) return;
    await Promise.all(
      due.map((j) =>
        this.refreshJob(j.id).catch(async (e: unknown) => {
          const terminal = e instanceof ApiError && (e.status === 401 || e.status === 403 || e.status === 404 || e.status === 410);
          const fails = (this.jobFails.get(j.id) ?? 0) + 1;
          if (terminal || fails >= 6) {
            this.jobFails.delete(j.id);
            this.jobNextPollAt.delete(j.id);
            const settled: Media3dJob = { ...j, status: 'failed', error: loadErrorText(e) };
            this.jobs = { ...this.jobs, [j.id]: settled };
            await this.settle(settled);
          } else {
            this.jobFails.set(j.id, fails);
            this.jobNextPollAt.set(j.id, Date.now() + Math.min(30_000, 2000 * 2 ** (fails - 1)));
          }
        }),
      ),
    );
  }

  /** A finished job files its model with the idea it came from (artifact meta `create`). */
  private async settle(j: Media3dJob): Promise<void> {
    const pending = readPending();
    const meta = pending[j.id];
    if (!meta) return;
    delete pending[j.id];
    writePending(pending);
    if (j.status === 'succeeded' && j.artifact_id && !j.target_artifact_id && meta.before === undefined) {
      await updateArtifact(j.artifact_id, { meta: { create: meta } }).catch(() => undefined);
    }
  }

  // ── Smart productions ─────────────────────────────────────────────────────

  watchProduction(p: Production): void {
    this.keep(p);
    this.prodPoll ??= pollWhileVisible(() => this.pollProductions(), { ms: 1000, immediate: false });
  }

  async refreshProduction(id: string): Promise<Production> {
    const reqId = (this.prodReqIds.get(id) ?? 0) + 1;
    this.prodReqIds.set(id, reqId);
    const p = await papi.getProduction(id);
    if (this.prodReqIds.get(id) !== reqId) return this.productions[id] ?? p;
    this.keep(p);
    if (PROD_ACTIVE.has(p.status)) this.watchProduction(p);
    return p;
  }

  private keep(p: LiveProduction): void {
    // It counts down only while it is being made (not planned, not waiting for its turn), from when that started.
    const making = (x: LiveProduction | undefined) => x?.status === 'running' && !(x.queue_position ?? 0);
    const was = making(this.productions[p.id]);
    this.productions = { ...this.productions, [p.id]: p };
    if (typeof p.eta_secs === 'number') this.eta[p.id] = nextEta(was && making(p) ? (this.eta[p.id] ?? null) : null, p.eta_secs, Date.now());
  }

  private readonly sortedProductions = $derived.by(() =>
    Object.values(this.productions).sort((a, b) => (a.created_at < b.created_at ? -1 : a.created_at > b.created_at ? 1 : 0)),
  );

  /** The creations to show under "In progress" (every workspace): planning, waiting or making, and finished ones not opened yet. */
  inProgress(): LiveProduction[] {
    return this.sortedProductions.filter((p) => this.wanted(p));
  }

  private wanted(p: Pick<Production, 'id' | 'status' | 'updated_at'>): boolean {
    return PROD_ACTIVE.has(p.status) || (p.status === 'done' && !this.looked[p.id] && Date.now() - Date.parse(p.updated_at) < READY_FOR_MS);
  }

  /** Pick up the creations in progress (a reload, another window, another workspace). */
  async loadInProgress(): Promise<void> {
    const shelf = await papi.listCreations().catch(() => null);
    await Promise.all((shelf?.productions ?? []).filter((s) => this.wanted(s)).map((s) => this.refreshProduction(s.id).catch(() => undefined)));
  }

  markLooked(id: string): void {
    if (this.looked[id]) return;
    this.looked[id] = true;
    try {
      localStorage.setItem(LOOKED_KEY, JSON.stringify(Object.keys(this.looked).slice(-200)));
    } catch {
      /* private mode */
    }
  }

  private async pollProductions(): Promise<void> {
    const live = Object.values(this.productions).filter((p) => PROD_ACTIVE.has(p.status));
    if (!live.length) {
      this.prodPoll?.stop();
      this.prodPoll = null;
      return;
    }
    await Promise.all(live.map((p) => this.refreshProduction(p.id).catch(() => undefined)));
  }
}

export const createStore = new CreateStore();
if (typeof window !== 'undefined') {
  window.addEventListener('pagehide', () => createStore.destroy());
}
