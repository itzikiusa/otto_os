import type { ContainerDetail, ContainerSummary, LayerSharing, PrunePlan, PortMapping, MountInfo } from '../../lib/api/types/containers';
import type { ImagePullJob } from './containers-perf';

export function previewText(plan: PrunePlan): string {
  const line = (r: PrunePlan['rows'][number]) => `${r.kind} · ${r.name} · ${r.owner}${r.keep ? ' · ' + r.keep : ''}\n${r.id}`;
  const remove = plan.rows.filter((r) => !r.keep);
  const keep = plan.rows.filter((r) => r.keep);
  return [`Remove (${remove.length})`, ...remove.map(line), '', `Protected (${keep.length})`, ...keep.map(line)].join('\n');
}

export function sharingText(data: LayerSharing): string {
  const rows = Object.entries(data.shared);
  return [`${rows.length} of ${data.total} layers shared locally.`,
    ...rows.map(([key, refs]) => `${key.slice(7, 19)} · ${refs.join(', ')}`),
    ...(data.unknown ? [`${data.unknown} other images could not be checked.`] : [])].join('\n');
}

export function architectureHint(engine?: string | null, image?: string | null): string {
  const canonical = (s: string) => s.replace(/^aarch64$/, 'arm64').replace(/^x86_64$/, 'amd64');
  if (!engine || !image) return 'Architecture unknown until the image is available locally.';
  return canonical(engine) === canonical(image) ? `${image} · Native on ${engine}`
    : `${image} on ${engine} · Requires emulation. Launch may fail if unavailable.`;
}

export function pullEstimate(job: ImagePullJob) {
  const layers = Object.values(job.layers);
  const cached = layers.filter((l) => /already exists/i.test(l.status)).length;
  const known = layers.filter((l) => l.downloadBytes != null && !/already exists/i.test(l.status));
  return { cached, bytes: known.reduce((sum, l) => sum + (l.downloadBytes ?? 0), 0), pending: layers.length - cached - known.length };
}

export function exposure(p: PortMapping): string {
  if (p.public_port == null) return 'Unpublished';
  if (!p.ip) return 'Address unknown';
  return /^(?:::1|0:0:0:0:0:0:0:1|(?:(?:::|0:0:0:0:0:)ffff:)?127(?:\.\d{1,3}){3})$/i.test(p.ip) ? 'Loopback' : 'Beyond loopback';
}

export function mountAdvice(m: MountInfo, user?: string) {
  if (!m.rw || m.mode?.split(',').includes('ro')) return 'Read-only mount. Change the mount mode and recreate the container to allow writes.';
  return `Docker allows writes. Check host ownership, permissions and file sharing for ${user || 'the container user (run id to verify)' }.`;
}

export function sanitizedRun(d: ContainerDetail): string {
  if (!/^sha256:[\da-f]{64}$/i.test(d.image_id)) return '';
  const ports = d.ports.filter((p) => p.public_port && Number.isInteger(p.public_port) && Number.isInteger(p.private_port) &&
    /^(tcp|udp)$/.test(p.protocol)).map((p) => `-p 127.0.0.1:${p.public_port}:${p.private_port}/${p.protocol}`);
  const env = d.env.filter((e) => /^[A-Za-z_][A-Za-z0-9_]*$/.test(e.key)).map((e) => `-e ${e.key}=REDACTED`);
  return ['docker run --pull=never', ...new Set(ports), ...env, d.image_id].join(' ');
}

export function networkNotes(details: ContainerDetail[]): string[] {
  const notes = new Set<string>();
  const aliases = new Map<string, Set<string>>();
  for (const [i, d] of details.entries()) {
    for (const other of details.slice(i + 1)) {
      if (!d.networks.some((n) => other.networks.some((o) => (o.network_id || o.name) === (n.network_id || n.name)))) {
        notes.add(`${d.name} and ${other.name} share no Docker network.`);
      }
    }
    for (const n of d.networks) for (const alias of n.aliases ?? []) {
      const key = `${n.name} · ${alias}`;
      const owners = aliases.get(key) ?? new Set<string>();
      owners.add(d.compose_service || d.name);
      aliases.set(key, owners);
    }
  }
  for (const [key, owners] of aliases) if (owners.size > 1) notes.add(`${key} resolves to ${[...owners].join(', ')}.`);
  return [...notes];
}

export function composeDrift(members: ContainerSummary[], input: string): string[] {
  const defined = new Map<string, string>();
  for (const line of input.trim().split('\n')) {
    const match = /^(\S+)\s+([\da-f]{64})$/i.exec(line.trim());
    if (!match) return ['Paste the service names and hashes from docker compose config --hash "*".'];
    defined.set(match[1], match[2]);
  }
  const notes = new Set<string>();
  for (const c of members) {
    const service = c.compose_service || c.name;
    const hash = c.labels['com.docker.compose.config-hash'];
    if (!defined.has(service)) notes.add(`${service} is absent from the definition.`);
    else if (!hash) notes.add(`${service} · Active hash unavailable.`);
    else if (hash !== defined.get(service)) notes.add(`${service} · Definition differs from active configuration.`);
  }
  for (const name of defined.keys()) if (!members.some((c) => (c.compose_service || c.name) === name)) notes.add(`${name} has no container.`);
  return [...notes];
}

export function diskRows(id: string, volumes: string[], sample: import('../../lib/api/types/containers').DiskUsage, baseline?: import('../../lib/api/types/containers').DiskUsage) {
  const items = [
    { name: 'Writable layer', bytes: sample.layers[id], base: baseline?.layers[id] },
    ...volumes.map((name) => ({ name, bytes: sample.volumes[name], base: baseline?.volumes[name] })),
  ];
  return items.map(({ name, bytes, base }) => ({ name, bytes, delta: bytes != null && base != null ? bytes - base : null }));
}

export function mergeWindow(batches: { name: string; lines: { timestamp?: string | null; text: string }[] }[]) {
  return batches.flatMap(({ name, lines }) => lines.map((line) => {
    const stamp = line.timestamp ?? '';
    const nanos = stamp.match(/\.(\d+)/)?.[1]?.padEnd(9, '0') || '000000000';
    return { stamp, name, text: line.text.slice(0, 2048), ms: Date.parse(stamp) || 0, nanos };
  })).sort((a, b) => a.ms - b.ms || a.nanos.localeCompare(b.nanos)).slice(-500);
}

export function restartExplanation(d: ContainerDetail) {
  if (d.oom_killed) return 'Docker recorded an out-of-memory kill. Compare memory peaks with the limit in Stats.';
  if (!d.running && d.exit_code === 137) return 'Exit 137 usually means SIGKILL. Docker did not report an out-of-memory kill.';
  if (!d.running && d.exit_code) return `Exit ${d.exit_code} · Check the last stderr lines in Logs.`;
  if (d.health_checks?.[0]?.exit_code) return 'The latest health probe failed. Check readiness before restarting dependents.';
  if (d.running && d.restart_count) return 'The process is running again. Docker does not retain the previous exit code here.';
  return 'No current failure reported.';
}
