// What an open cluster workspace re-reads by itself. Kubernetes tells Otto
// nothing, so the table, the namespace list and the capability probe each run
// their own quiet chain (lib/poll: no overlap, paused while hidden, backs off
// while the cluster fails). `/k8s/*` rides the long lane (api/client.ts), off
// the interactive socket pool. "Auto-refresh" off stops all three.
import { pollWhileVisible } from '../poll';
import { resourcesPollMs } from './resourcePoll';

const NAMESPACES_MS = 60_000;
/** Three kubectl calls; what it finds (metrics-server, Argo CRDs) is installed rarely. */
const CAPABILITIES_MS = 5 * 60_000;

export interface FollowedCluster {
  readonly clusterId: string | null;
  readonly k9sSessionId: string | null;
  readonly rows: readonly unknown[];
  readonly rowsLoading: boolean;
  readonly rowsLoadedAt: number | null;
  /** Set when the last table read failed. */
  readonly rowsError: string;
  readonly lastLoadMs: number;
  readonly namespacesReadAt: number;
  loadResources(quiet: boolean): Promise<unknown>;
  loadNamespaces(quiet: boolean): Promise<boolean>;
  /** Null when the cluster could not be asked. */
  loadCapabilities(id: string, refresh: boolean, quiet: boolean): Promise<unknown>;
}

/** Back on the page after a while: read at once. */
function overdue(readAt: number | null, ms: number): boolean {
  return !!readAt && Date.now() - readAt >= ms;
}

export function followCluster(k: FollowedCluster): { stop(): void } {
  const pollers = [
    // perf K8s: the cadence adapts to the list (`ms` is re-read per schedule):
    // 10 s under 1000 rows, else max(30 s, 3 × the last load). No poll while
    // the k9s terminal covers the table: nobody can see the rows.
    pollWhileVisible(
      async () => {
        if (!k.clusterId || k.rowsLoading || k.k9sSessionId) return true;
        await k.loadResources(true);
        return !k.rowsError;
      },
      {
        get ms() {
          return resourcesPollMs(k.rows.length, k.lastLoadMs);
        },
        immediate: overdue(k.rowsLoadedAt, resourcesPollMs(k.rows.length, k.lastLoadMs)),
        maxBackoff: 4, // a huge list's own cadence is minutes: 8x would pass 10
        lane: 'bg',
      },
    ),
    pollWhileVisible(async () => (k.clusterId ? k.loadNamespaces(true) : true), {
      ms: NAMESPACES_MS,
      immediate: overdue(k.namespacesReadAt, NAMESPACES_MS),
      lane: 'bg',
    }),
    pollWhileVisible(async () => !k.clusterId || (await k.loadCapabilities(k.clusterId, true, true)) !== null, {
      ms: CAPABILITIES_MS,
      immediate: false,
      maxBackoff: 2, // a cluster that is back shows within about 10 minutes
    }),
  ];
  return { stop: () => pollers.forEach((p) => p.stop()) };
}
