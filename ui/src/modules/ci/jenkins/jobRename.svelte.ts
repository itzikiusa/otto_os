import { jenkinsExtApi } from './jenkinsExtApi';

/** Resolver for a previously saved job. Responses belong only to the selection that requested them. */
export class JobRename {
  resolution = $state.raw<Awaited<ReturnType<typeof jenkinsExtApi.resolveRenamedJob>> | null>(null);
  savedBuildNumber = $state<number | undefined>(undefined);
  loading = $state(false);
  private seq = 0;

  clear(): void {
    this.seq++;
    this.resolution = null;
    this.savedBuildNumber = undefined;
    this.loading = false;
  }

  /** When a saved or opened job fails to load, ask the daemon's rename resolver
   *  for candidates matching its last-known revision / remote / saved build (OT-25.24). */
  async probe(
    id: string,
    full: string,
    revision: string | undefined,
    current: () => boolean,
    savedBuildNumber?: number,
  ): Promise<void> {
    this.clear();
    const seq = this.seq;
    this.savedBuildNumber = savedBuildNumber;
    this.loading = true;
    try {
      const res = await jenkinsExtApi.resolveRenamedJob(id, full, {
        revision,
        build: savedBuildNumber,
      });
      if (!current() || seq !== this.seq) return;
      if (res.best_match || res.candidates.length > 0) this.resolution = res;
    } catch {
      /* resolver unavailable: keep standard LoadState error */
    } finally {
      if (seq === this.seq) this.loading = false;
    }
  }
}
