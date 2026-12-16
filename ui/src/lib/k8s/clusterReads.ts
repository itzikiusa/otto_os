import type { K8sCluster } from '../api/types';

/** A saved id can be repointed without changing the console URL. */
export function targetKey(c: K8sCluster): string {
  return JSON.stringify([c.id, c.source, c.context_name, c.kubeconfig_path, c.aws_account_id, c.params?.eks_region, c.params?.eks_cluster]);
}

// In-flight requests for a target can outlive a change to its saved context.
// Invalidate the affected target or the list independently. Other probes can
// finish normally. A fresh reader cannot coalesce onto an old aborted GET.
export class ClusterReads {
  private readonly reads = new Map<string, AbortController>();

  private readonly probes = new Map<string, AbortController>();

  // A background cached probe must never supersede an explicit refresh.
  beginProbe(id: string, refresh: boolean): AbortSignal | null {
    const prior = this.probes.get(id);
    if (prior && !refresh) return null;
    prior?.abort();
    const ctl = new AbortController();
    this.probes.set(id, ctl);
    return ctl.signal;
  }

  endProbe(id: string, signal: AbortSignal): void {
    if (this.probes.get(id)?.signal === signal) this.probes.delete(id);
  }

  signal(id = ''): AbortSignal {
    let controller = this.reads.get(id);
    if (!controller) {
      controller = new AbortController();
      this.reads.set(id, controller);
    }
    return controller.signal;
  }

  invalidate(id: string): void {
    this.probes.get(id)?.abort();
    this.probes.delete(id);
    this.reads.get(id)?.abort();
    this.reads.delete(id);
  }
}
