// The Go Optimization tool window's state (IdeGoOptPanel): the kept view of the current
// project (ideGoOptModel.ts) plus what is in flight. Nothing runs on its own: every
// request starts from a click.
import { api, ApiError } from '../../../lib/api/client';
import type {
  GoEscapeResp, GoProfileMeta, GoProfileView, GoProfilesResp, GoStructsResp, IdeTargetSpec,
} from '../../../lib/api/types';
import { loadErrorText } from '../../../lib/loadError';
import { defaultView, escapeAnnotations, loadView, newRunId, saveView, type GoOptTool, type GoOptView } from './ideGoOptModel';

const storage = typeof localStorage === 'undefined' ? null : localStorage;

class IdeGoOptState {
  #root = '';
  view = $state<GoOptView>(defaultView());
  /** The tool whose run is in flight. */
  running = $state<GoOptTool | null>(null);
  error = $state<string | null>(null);
  profiles = $state.raw<GoProfileMeta[] | null>(null);
  profilesError = $state<string | null>(null);
  profileView = $state.raw<GoProfileView | null>(null);
  profileLoading = $state(false);
  profileError = $state<string | null>(null);
  #runId: string | null = null;
  #abort: AbortController | null = null;
  #viewKey = '';
  #viewSeq = 0;

  /** Heap escapes for the editor gutter, when switched on. */
  readonly annotations = $derived(escapeAnnotations(this.view));

  /** Follow the IDE's project: the old project's view is saved, the new one's loaded. */
  useProject(root: string): void {
    if (root === this.#root) return;
    this.save();
    this.#root = root;
    this.view = loadView(storage, root);
    this.error = null;
    this.profiles = null;
    this.profilesError = null;
    this.profileView = null;
    this.profileLoading = false;
    this.profileError = null;
    this.#viewKey = '';
    this.#viewSeq++;
  }

  save(): void {
    saveView(storage, this.#root, $state.snapshot(this.view) as GoOptView);
  }

  patch(p: Partial<GoOptView>): void {
    Object.assign(this.view, p);
    this.save();
  }

  /** Store a finished run's result for the project that started it (the person may have moved on). */
  #land(root: string, p: Partial<GoOptView>): void {
    if (root === this.#root) return this.patch(p);
    saveView(storage, root, { ...loadView(storage, root), ...p });
  }

  async #track<T>(tool: GoOptTool, send: (runId: string, signal: AbortSignal) => Promise<T>): Promise<T | null> {
    const runId = newRunId();
    const abort = new AbortController();
    this.#runId = runId;
    this.#abort = abort;
    this.running = tool;
    this.error = null;
    try {
      return await send(runId, abort.signal);
    } catch (e) {
      const stopped = abort.signal.aborted || (e instanceof ApiError && e.status === 409);
      if (!stopped && this.#runId === runId) this.error = loadErrorText(e);
      return null;
    } finally {
      if (this.#runId === runId) {
        this.running = null;
        this.#runId = null;
        this.#abort = null;
      }
    }
  }

  /** Escape analysis or struct layout over `paths` (`[]` = whole project). */
  async analyze(target: IdeTargetSpec, paths: string[]): Promise<void> {
    const tool = this.view.tool;
    if (tool === 'profile' || this.running) return;
    const root = this.#root;
    const resp = await this.#track(tool, (run_id, signal) =>
      api.long.post<GoEscapeResp | GoStructsResp>(`/ide/go-opt/${tool}`, { target, paths, run_id }, signal));
    if (!resp) return;
    if (tool === 'escape') this.#land(root, { escape: resp as GoEscapeResp, escapeSel: null, escapeScroll: 0, folded: [] });
    else this.#land(root, { structs: resp as GoStructsResp, structSel: null, structScroll: 0 });
  }

  /** Stop the run in flight (the daemon kills its process group). */
  async stop(): Promise<void> {
    const runId = this.#runId;
    if (!runId) return;
    this.#abort?.abort();
    await api.post('/ide/go-opt/cancel', { run_id: runId }).catch(() => {});
  }

  /** The project's stored profiles; once per project unless `force` (Retry, after a capture). */
  async loadProfiles(target: IdeTargetSpec, force = false): Promise<void> {
    if (this.profiles && !force) return;
    const root = this.#root;
    this.profilesError = null;
    try {
      const resp = await api.post<GoProfilesResp>('/ide/go-opt/profiles', { target });
      if (root === this.#root) this.profiles = resp.profiles;
    } catch (e) {
      if (root === this.#root) this.profilesError = loadErrorText(e);
    }
  }

  async capture(target: IdeTargetSpec): Promise<void> {
    if (this.running) return;
    const f = this.view.form;
    const source = f.source === 'test'
      ? { source: 'test', package: f.package.trim() || '.', run: f.run.trim() || undefined, bench: f.bench.trim() || undefined, benchtime: f.benchtime.trim() || undefined }
      : { source: 'url', url: f.url.trim(), seconds: f.seconds };
    const root = this.#root;
    const meta = await this.#track('profile', (run_id, signal) =>
      api.long.post<GoProfileMeta>('/ide/go-opt/profiles/capture', { target, kind: f.kind, run_id, ...source }, signal));
    if (!meta || root !== this.#root) return;
    this.profiles = [meta, ...(this.profiles ?? [])];
    this.patch({ profileId: meta.id, sampleIndex: null, flameZoom: [] });
    await this.openProfile(target);
  }

  /** Load the selected profile's view (once per profile and sample type unless `force`). */
  async openProfile(target: IdeTargetSpec, force = false): Promise<void> {
    const { profileId: id, sampleIndex } = this.view;
    if (!id) return;
    const key = `${id}|${sampleIndex ?? ''}`;
    if (key === this.#viewKey && !force) return;
    const root = this.#root;
    const seq = ++this.#viewSeq;
    this.#viewKey = key;
    this.profileLoading = true;
    this.profileError = null;
    try {
      const v = await api.long.post<GoProfileView>('/ide/go-opt/profiles/view', { target, id, sample_index: sampleIndex ?? undefined });
      if (root === this.#root && seq === this.#viewSeq) this.profileView = v;
    } catch (e) {
      if (root === this.#root && seq === this.#viewSeq) {
        this.profileView = null;
        this.profileError = loadErrorText(e);
        this.#viewKey = '';
      }
    } finally {
      if (root === this.#root && seq === this.#viewSeq) this.profileLoading = false;
    }
  }

  async deleteProfile(target: IdeTargetSpec, id: string): Promise<void> {
    const root = this.#root;
    await api.post('/ide/go-opt/profiles/delete', { target, id });
    if (root !== this.#root) return;
    this.profiles = (this.profiles ?? []).filter((p) => p.id !== id);
    if (this.view.profileId === id) {
      this.profileView = null;
      this.profileLoading = false;
      this.#viewKey = '';
      this.#viewSeq++;
      this.patch({ profileId: null, sampleIndex: null, flameZoom: [] });
    }
  }
}

export const ideGoOpt = new IdeGoOptState();
