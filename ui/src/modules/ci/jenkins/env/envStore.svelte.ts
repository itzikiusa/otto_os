// Data of the Environments tab (DESIGN §9, contract "Jenkins — versions per
// environment"): the connection's presets + links (one read per connection
// per window, again after a save), and per job the environments, the source
// repository's releases and a compare — read only when the tab opens (and
// then only if the last read is older than FRESH_MS) or on Refresh. No timer.
// The last environments read is kept on disk (envState): after a reload or
// restart the tab shows it at once while the new read runs.
import { api } from '../../../../lib/api/client';
import { loadErrorText } from '../../../../lib/loadError';
import { dropEnvReads, keepEnvRead, lastEnvRead } from './envState';
import { inputApi } from '../input/inputApi';
import type {
  JenkinsAnsweredInput,
  JenkinsEnvCompare,
  JenkinsEnvConfig,
  JenkinsEnvironments,
  JenkinsEnvPresetSet,
  JenkinsEnvResolvedLink,
  JenkinsEnvSources,
  JenkinsJobLink,
} from '../../../../lib/api/types';

/** A read younger than this is shown again without a new one. */
export const FRESH_MS = 60_000;

const ctl = (id: string) => `/jenkins/controllers/${encodeURIComponent(id)}`;
const jq = (job: string) => `job=${encodeURIComponent(job)}`;
const keyOf = (controller: string, job: string) => `${controller}\n${job}`;

export const envApi = {
  config: (c: string) => api.get<JenkinsEnvConfig>(`${ctl(c)}/env-config`),
  savePresets: (c: string, set: JenkinsEnvPresetSet) => api.put<JenkinsEnvPresetSet>(`${ctl(c)}/env-presets`, set),
  saveLink: (c: string, job: string, link: JenkinsJobLink) => api.put<JenkinsEnvResolvedLink>(`${ctl(c)}/env-link?${jq(job)}`, link),
  removeLink: (c: string, job: string) => api.del<void>(`${ctl(c)}/env-link?${jq(job)}`),
  removePresets: (c: string) => api.del<void>(`${ctl(c)}/env-presets`),
  // git over the network: the slow lane.
  environments: (c: string, job: string) => api.long.get<JenkinsEnvironments>(`${ctl(c)}/environments?${jq(job)}`),
  compare: (c: string, job: string, from: string, to: string) =>
    api.long.get<JenkinsEnvCompare>(
      `${ctl(c)}/environments/compare?${jq(job)}&from=${encodeURIComponent(from)}&to=${encodeURIComponent(to)}`,
    ),
  sources: (c: string, job: string, filter: string, commits: string[] = []) =>
    api.long.get<JenkinsEnvSources>(
      `${ctl(c)}/environments/sources?${jq(job)}&filter=${encodeURIComponent(filter)}&commits=${encodeURIComponent(commits.join(','))}`,
    ),
};

export interface Loaded<T> {
  data: T | null;
  error: string | null;
  loading: boolean;
  /** When `data` was read, epoch ms (0 = never). */
  at: number;
  /** What `data` answers (a compare's pair, a filter). */
  key: string;
}
const empty = <T>(): Loaded<T> => ({ data: null, error: null, loading: false, at: 0, key: '' });

class EnvStore {
  configs = $state<Record<string, JenkinsEnvConfig>>({});
  envs = $state<Record<string, Loaded<JenkinsEnvironments>>>({});
  sources = $state<Record<string, Loaded<JenkinsEnvSources>>>({});
  compares = $state<Record<string, Loaded<JenkinsEnvCompare>>>({});
  /** Answered steps per controller + job + build: read once (a deployed
   *  build's approvals do not change), after the rows paint. */
  approvals = $state<Record<string, JenkinsAnsweredInput[]>>({});
  #approving = new Set<string>();
  /** Connections whose config read started (once per window). */
  #asked = new Set<string>();

  /** For the tab registry's `show`: synchronous; the first call for a
   *  connection starts its one config read (a job shows its tab once it lands). */
  hasLink(controller: string, job: string): boolean {
    const cfg = this.configs[controller];
    if (!cfg && !this.#asked.has(controller)) queueMicrotask(() => void this.loadConfig(controller));
    return !!cfg && Object.hasOwn(cfg.links, job);
  }

  async loadConfig(controller: string, force = false): Promise<JenkinsEnvConfig | null> {
    if (!force && this.#asked.has(controller)) return this.configs[controller] ?? null;
    this.#asked.add(controller);
    try {
      const cfg = await envApi.config(controller);
      this.configs[controller] = cfg;
      return cfg;
    } catch {
      return null;
    }
  }

  #run<T>(map: Record<string, Loaded<T>>, key: string, want: string, force: boolean, read: () => Promise<T>): void {
    const cur = map[key] ?? empty<T>();
    if (cur.loading && cur.key === want) return;
    if (!force && cur.key === want && cur.data && Date.now() - cur.at < FRESH_MS) return;
    map[key] = { ...cur, loading: true, error: null, key: want, data: cur.key === want ? cur.data : null };
    read().then(
      (data) => {
        if (map[key]?.key === want) map[key] = { data, error: null, loading: false, at: Date.now(), key: want };
      },
      (e) => {
        if (map[key]?.key === want) map[key] = { ...map[key], error: loadErrorText(e), loading: false };
      },
    );
  }

  env(controller: string, job: string): Loaded<JenkinsEnvironments> {
    return this.envs[keyOf(controller, job)] ?? empty();
  }
  loadEnvs(controller: string, job: string, force = false): void {
    const key = keyOf(controller, job);
    const last = this.envs[key] ? null : lastEnvRead(controller, job);
    if (last) this.envs[key] = { data: last, error: null, loading: false, at: 0, key: 'all' };
    this.#run(this.envs, key, 'all', force, () =>
      envApi.environments(controller, job).then((read) => (keepEnvRead(controller, job, read), read)),
    );
  }

  source(controller: string, job: string): Loaded<JenkinsEnvSources> {
    return this.sources[keyOf(controller, job)] ?? empty();
  }
  /** `commits`: the rows' versions; their source commits are fetched and named after the read. */
  loadSources(controller: string, job: string, filter: string, force = false, commits: string[] = []): void {
    this.#run(this.sources, keyOf(controller, job), filter, force, () => envApi.sources(controller, job, filter, commits));
  }

  compare(controller: string, job: string): Loaded<JenkinsEnvCompare> {
    return this.compares[keyOf(controller, job)] ?? empty();
  }
  loadCompare(controller: string, job: string, from: string, to: string, force = false): void {
    this.#run(this.compares, keyOf(controller, job), `${from}\n${to}`, force, () => envApi.compare(controller, job, from, to));
  }

  /** The answered steps of `builds`, one read per build never read before. */
  loadApprovals(controller: string, job: string, builds: number[]): void {
    for (const n of new Set(builds)) {
      const key = `${keyOf(controller, job)}\n${n}`;
      if (this.#approving.has(key)) continue;
      this.#approving.add(key);
      inputApi.answered(controller, job, n).then(
        (steps) => (this.approvals[key] = steps),
        () => this.#approving.delete(key),
      );
    }
  }
  approvalsOf(controller: string, job: string, build: number): JenkinsAnsweredInput[] {
    return this.approvals[`${keyOf(controller, job)}\n${build}`] ?? [];
  }

  /** After a link or presets change: every read of that connection is stale. */
  forget(controller: string): void {
    dropEnvReads(controller);
    for (const map of [this.envs, this.sources, this.compares] as Record<string, Loaded<unknown>>[]) {
      for (const k of Object.keys(map)) if (k.startsWith(`${controller}\n`)) delete map[k];
    }
  }
}

export const envStore = new EnvStore();
