// The daemon warms completion snapshots asynchronously, separately from the
// tree request. Reject items from before a refresh, or while the old snapshot
// might still be in use. A failed invalidation must not bless the old cache.
export class CompletionRevisions {
  private readonly current = new Map<string, { ready: boolean }>();

  capture(id: string) {
    const revision = this.current.get(id);
    const ready = revision?.ready ?? true;
    return () => ready && revision === this.current.get(id);
  }

  async refresh(id: string, invalidate: () => Promise<unknown>) {
    const revision = { ready: false };
    this.current.set(id, revision);
    await invalidate();
    // An older refresh settling later can only update its own object.
    revision.ready = true;
  }
}
