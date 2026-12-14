// In-flight requests for a target can outlive a change to its saved context.
// Invalidate that target and the containing list. Another cluster's probe can
// finish normally. A fresh reader cannot coalesce onto an old aborted GET.
export class ClusterReads {
  private readonly reads = new Map<string, AbortController>();

  signal(id = ''): AbortSignal {
    let controller = this.reads.get(id);
    if (!controller) {
      controller = new AbortController();
      this.reads.set(id, controller);
    }
    return controller.signal;
  }

  invalidate(id: string): void {
    for (const key of ['', id]) {
      this.reads.get(key)?.abort();
      this.reads.delete(key);
    }
  }
}
