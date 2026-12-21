import type { ContainerDetail, ContainerSummary, ContainerLogsResp, StackActionResp } from '../../lib/api/types/containers';

type Step = { member: ContainerSummary; readiness: 'healthy' | 'completed' | 'running' };
interface RecoveryClient {
  logs(id: string, opts: { tail: number; timestamps: boolean }, signal: AbortSignal, target: string): Promise<ContainerLogsResp>;
  start(id: string, target: string): Promise<unknown>;
  restart(id: string, opts: object, target: string): Promise<unknown>;
  inspect(id: string, signal: AbortSignal, target: string): Promise<ContainerDetail>;
}

export interface StackProgress {
  project: string;
  stage: string;
  logs: Record<string, string>;
  failed?: boolean;
}

// Compose records service:condition:restart in com.docker.compose.depends_on.
// Validate the whole graph before starting anything, including every replica.
export function recoverySteps(members: ContainerSummary[]): Step[] {
  const byService = new Map<string, ContainerSummary[]>();
  const order = new Map<string, Step>();
  const visiting = new Set<string>();
  for (const c of members) {
    const name = c.compose_service || c.name;
    const replicas = byService.get(name) ?? [];
    replicas.push(c);
    byService.set(name, replicas);
  }
  function visit(member: ContainerSummary, readiness: Step['readiness']): void {
    if (visiting.has(member.id)) throw new Error(`Circular dependency at ${member.name}.`);
    const seen = order.get(member.id);
    if (seen) {
      if (readiness !== 'running') seen.readiness = readiness;
      return;
    }
    visiting.add(member.id);
    for (const dep of (member.labels['com.docker.compose.depends_on'] || '').split(',').filter(Boolean)) {
      const [name, condition = 'service_started'] = dep.trim().split(':');
      const replicas = byService.get(name);
      if (!replicas) throw new Error(`Missing dependency ${name} for ${member.name}.`);
      const check = condition === 'service_healthy' ? 'healthy'
        : condition === 'service_completed_successfully' ? 'completed' : 'running';
      for (const c of replicas) visit(c, check);
    }
    visiting.delete(member.id);
    order.set(member.id, { member, readiness });
  }
  for (const c of members) visit(c, 'running');
  return [...order.values()];
}

export async function recoverStack(
  api: RecoveryClient, members: ContainerSummary[], project: string, target: string, restart: boolean,
  signal: AbortSignal, update: (value: StackProgress) => void,
  pause = () => new Promise<void>((resolve) => setTimeout(resolve, 1000)),
): Promise<StackActionResp> {
  const steps = recoverySteps(members);
  const logs: Record<string, string> = {};
  const result: StackActionResp = { project, action: restart ? 'restart' : 'start', succeeded: [], failed: [] };
  const progress = (stage: string, failed = false) => update({ project, stage, logs: { ...logs }, failed });
  // Capture before the first write. This snapshot never enters persistent storage.
  for (const { member: c } of steps) {
    signal.throwIfAborted();
    progress(`Saving logs for ${c.name}…`);
    try {
      const res = await api.logs(c.id, { tail: 50, timestamps: true }, signal, target);
      logs[c.id] = res.lines.map((l) => `${l.timestamp || ''} ${l.text}`).join('\n').slice(-16_384);
    } catch {
      logs[c.id] = 'Original logs unavailable.';
    }
  }
  for (const { member: c, readiness } of steps) {
    signal.throwIfAborted();
    try {
      progress(`Starting ${c.name}…`);
      if (restart) await api.restart(c.id, {}, target);
      else if (c.state !== 'running') await api.start(c.id, target);
      progress(`Waiting for ${c.name} to be ready…`);
      const deadline = Date.now() + 60_000;
      for (;;) {
        signal.throwIfAborted();
        const d = await api.inspect(c.id, signal, target);
        if (d.id !== c.id) throw new Error('Container changed. Refresh and retry.');
        if (readiness === 'completed' && d.state === 'exited' && d.exit_code === 0) break;
        if (d.state === 'exited' || d.state === 'dead') throw new Error(`Exit ${d.exit_code}`);
        if (readiness !== 'completed' && d.running && !d.paused && !d.restarting &&
          (d.health === 'healthy' || (!d.health && readiness === 'running'))) break;
        if (d.health === 'unhealthy' || Date.now() >= deadline) throw new Error(d.health === 'unhealthy' ? 'Unhealthy' : 'Readiness timed out');
        await pause();
      }
      result.succeeded.push(c.id);
    } catch (e) {
      signal.throwIfAborted();
      const error = e instanceof Error ? e.message : 'Start failed';
      result.failed.push({ id: c.id, name: c.name, error });
      progress(`${c.name} · ${error}. Remaining services held.`, true);
      break;
    }
  }
  return result;
}
