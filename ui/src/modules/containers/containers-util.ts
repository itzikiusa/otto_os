import { getCollator } from '../../lib/intlCache.ts';
// Pure, dependency-free helpers for Otto's Containers module (compose grouping,
// initial selection, search/state filtering, env secret masking, port
// formatting, run-modal parsers, and status mapping). Kept free of Svelte/DOM
// imports so `ui/unit/containers.test.ts` can exercise every edge case in Node.

import type {
  ContainerLogLine,
  ContainerSummary,
  ContainersStatusResp,
  EngineKind,
  EnvEntry,
  ImageSummary,
  NetworkSummary,
  PortBindingReq,
  PortMapping,
  RuntimeStatusResp,
  VolumeSummary,
} from '../../lib/api/types/containers';
import type { BadgeTone } from '../../lib/status';
import { formatBytes } from '../../lib/metric-format.ts';
import {
  clampLogLineText,
  filterIndexedContainers,
  findLongestOverlapLinear,
  indexContainers,
  volumeUsageState,
} from './containers-perf.ts';

export {
  MAX_LOG_LINE_CHARS,
  MAX_RETAINED_LOG_BYTES,
  MAX_RETAINED_LOG_LINES,
  RESOURCE_PAGE_SIZE,
  applyPullStreamEvent,
  clampLogLineText,
  computeStackStats,
  containerActionConfirm,
  enforceLogRetentionBudget,
  estimateLogLineBytes,
  filterIndexedContainers,
  findLongestOverlapLinear,
  flattenContainerGroups,
  imageUsageState,
  indexContainers,
  paginateItems,
  runtimeActionConfirm,
  stackActionConfirm,
  volumeUsageState,
  type ConfirmPromptSpec,
  type ContainerListRow,
  type ImagePullJob,
  type ImagePullLayer,
  type IndexedContainer,
  type PullStreamEvent,
  type ResourceUsageState,
  type StackCounts,
} from './containers-perf.ts';

export type ContainersMainTab = 'containers' | 'images' | 'volumes' | 'networks';
export type ContainerDetailTab = 'overview' | 'logs' | 'terminal' | 'stats';
export type ContainerStateFilter = 'all' | 'running' | 'stopped' | 'paused';
export type LogStreamFilter = 'all' | 'stdout' | 'stderr';

export const SECRET_MASK = '••••••••';

const COMPOSE_PROJECT_LABEL = 'com.docker.compose.project';
const COMPOSE_SERVICE_LABEL = 'com.docker.compose.service';

/** A display group in the Containers list: either a Compose project or standalone containers. */
export interface ContainerGroup {
  /** Compose project name, or `null` for standalone containers. */
  project: string | null;
  /** Stable key for Svelte `{#each}` blocks. */
  key: string;
  label: string;
  containers: ContainerSummary[];
  runningCount: number;
  totalCount: number;
}

export interface ContainerStateBadge {
  label: string;
  tone: BadgeTone;
  live: boolean;
}

/** Extract the Compose project name from a container summary (field or label). */
export function composeProjectOf(c: Pick<ContainerSummary, 'compose_project' | 'labels'>): string | null {
  const direct = c.compose_project?.trim();
  if (direct) return direct;
  const fromLabel = c.labels?.[COMPOSE_PROJECT_LABEL]?.trim();
  return fromLabel || null;
}

/** A stack operation applies to the full project, even when the list is filtered. */
export function stackMemberSummary(containers: readonly ContainerSummary[], project: string): string {
  const members = containers.filter((c) => composeProjectOf(c) === project);
  const names = members.slice(0, 8).map((c) => c.name).join(', ');
  const suffix = members.length > 8 ? ` and ${members.length - 8} more` : '';
  return names ? `\n\n${names}${suffix}` : '';
}

/** Extract the Compose service name from a container summary (field or label). */
export function composeServiceOf(c: Pick<ContainerSummary, 'compose_service' | 'labels'>): string | null {
  const direct = c.compose_service?.trim();
  if (direct) return direct;
  const fromLabel = c.labels?.[COMPOSE_SERVICE_LABEL]?.trim();
  return fromLabel || null;
}

/** Order containers for display: running first, then paused/restarting, then newest created, then name. */
export function compareContainers(a: ContainerSummary, b: ContainerSummary): number {
  const rank = (state: string): number => {
    const s = state.toLowerCase();
    if (s === 'running') return 0;
    if (s === 'restarting') return 1;
    if (s === 'paused') return 2;
    return 3;
  };
  const ra = rank(a.state);
  const rb = rank(b.state);
  if (ra !== rb) return ra - rb;
  if (a.created !== b.created) return b.created - a.created;
  return getCollator().compare(a.name, b.name);
}

/** Group containers by `com.docker.compose.project`. Named projects come first
 *  (sorted alphabetically, running projects prioritized when tied by name),
 *  followed by standalone containers if any. */
export function groupContainersByProject(containers: readonly ContainerSummary[]): ContainerGroup[] {
  const byProject = new Map<string, ContainerSummary[]>();
  const standalone: ContainerSummary[] = [];

  for (const c of containers) {
    const project = composeProjectOf(c);
    if (project) {
      const bucket = byProject.get(project);
      if (bucket) bucket.push(c);
      else byProject.set(project, [c]);
    } else {
      standalone.push(c);
    }
  }

  const groups: ContainerGroup[] = [];
  const projectNames = [...byProject.keys()].sort(CONTAINER_COLLATOR.compare);
  for (const project of projectNames) {
    const items = [...(byProject.get(project) ?? [])].sort(compareContainers);
    const runningCount = items.filter((c) => c.state.toLowerCase() === 'running').length;
    groups.push({
      project,
      key: `stack:${project}`,
      label: project,
      containers: items,
      runningCount,
      totalCount: items.length,
    });
  }

  if (standalone.length > 0) {
    const items = [...standalone].sort(compareContainers);
    const runningCount = items.filter((c) => c.state.toLowerCase() === 'running').length;
    groups.push({
      project: null,
      key: 'standalone',
      label: 'Standalone',
      containers: items,
      runningCount,
      totalCount: items.length,
    });
  }

  return groups;
}

const CONTAINER_COLLATOR = getCollator();
const isNewerContainer = (a: ContainerSummary, b: ContainerSummary): boolean =>
  a.created !== b.created ? a.created > b.created : CONTAINER_COLLATOR.compare(a.name, b.name) < 0;

/** Pick what the Containers view should open on: remembered id if still present,
 *  else first running container (newest running first), else newest container. */
export function pickInitialContainer(
  containers: readonly ContainerSummary[],
  rememberedId?: string | null,
): string | null {
  if (containers.length === 0) return null;
  let bestRunning: ContainerSummary | null = null;
  let bestAny: ContainerSummary = containers[0];
  for (let i = 0; i < containers.length; i++) {
    const c = containers[i];
    if (rememberedId && c.id === rememberedId) return rememberedId;
    if (c.state.toLowerCase() === 'running' && (!bestRunning || isNewerContainer(c, bestRunning))) bestRunning = c;
    if (i > 0 && isNewerContainer(c, bestAny)) bestAny = c;
  }
  return (bestRunning ?? bestAny).id;
}

/** Filter containers by search text and state bucket. */
export function filterContainers(
  containers: readonly ContainerSummary[],
  query: string,
  stateFilter: ContainerStateFilter = 'all',
): ContainerSummary[] {
  return filterIndexedContainers(indexContainers(containers), query, stateFilter).map((i) => i.container);
}

/** Mask an env value when it is a secret and not explicitly revealed. */
export function maskEnvValue(value: string, isSecret: boolean, revealed = false): string {
  if (!isSecret || revealed) return value;
  return SECRET_MASK;
}

/** Resolve how an `EnvEntry` renders given either explicitly revealed key
 *  plaintext (`revealedValues`) or legacy `revealedKeys` over an unmasked entry. */
export function displayEnvEntry(
  entry: EnvEntry,
  revealedKeys: ReadonlySet<string>,
  revealedValues?: ReadonlyMap<string, string>,
): { isSecret: boolean; isMasked: boolean; text: string } {
  const isSecret = Boolean(entry.secret || entry.masked);
  if (!isSecret) {
    return { isSecret: false, isMasked: false, text: entry.value };
  }
  if (revealedValues && revealedValues.has(entry.key)) {
    return { isSecret: true, isMasked: false, text: revealedValues.get(entry.key) ?? '' };
  }
  const revealed = revealedKeys.has(entry.key);
  if (revealed && !entry.masked) {
    return { isSecret: true, isMasked: false, text: entry.value };
  }
  return { isSecret: true, isMasked: true, text: SECRET_MASK };
}

/** Build a clickable localhost URL for a published TCP port (or null if unexposed / non-TCP). */
export function portUrl(p: PortMapping): string | null {
  if (p.url) return p.url;
  if (p.public_port == null) return null;
  if ((p.protocol || 'tcp').toLowerCase() !== 'tcp') return null;
  const host = !p.ip || p.ip === '0.0.0.0' || p.ip === '::' || p.ip === ':::' ? 'localhost' : p.ip;
  return `http://${host}:${p.public_port}`;
}

/** Human label for a single port mapping (`8080 → 80` or `5432/udp` or `80/tcp`). */
export function formatPortMapping(p: PortMapping): string {
  const proto = (p.protocol || 'tcp').toLowerCase();
  const suffix = proto === 'tcp' ? '' : `/${proto}`;
  if (p.public_port != null) {
    if (p.public_port === p.private_port) return `${p.public_port}${suffix}`;
    return `${p.public_port} → ${p.private_port}${suffix}`;
  }
  return `${p.private_port}${suffix}`;
}

/** Deduplicated published-first port list for compact row summaries. */
export function dedupePorts(ports: readonly PortMapping[]): PortMapping[] {
  const seen = new Set<string>();
  const out: PortMapping[] = [];
  const ordered = [...ports].sort((a, b) => {
    const ap = a.public_port != null ? 0 : 1;
    const bp = b.public_port != null ? 0 : 1;
    if (ap !== bp) return ap - bp;
    return (a.public_port ?? a.private_port) - (b.public_port ?? b.private_port);
  });
  for (const p of ordered) {
    const key = `${p.public_port ?? ''}:${p.private_port}/${(p.protocol || 'tcp').toLowerCase()}`;
    if (seen.has(key)) continue;
    seen.add(key);
    out.push(p);
  }
  return out;
}

/** Compact summary string for container list rows (e.g. `8080 → 80, +2`). */
export function formatPortsSummary(ports: readonly PortMapping[], maxShown = 2): string {
  const published = dedupePorts(ports).filter((p) => p.public_port != null);
  if (published.length === 0) return '';
  const shown = published.slice(0, maxShown).map(formatPortMapping);
  const extra = published.length - shown.length;
  return extra > 0 ? `${shown.join(', ')} +${extra}` : shown.join(', ');
}

/** Map Docker container state to Otto's semantic badge vocabulary. */
export function containerStateInfo(state: string | null | undefined): ContainerStateBadge {
  switch ((state ?? '').trim().toLowerCase()) {
    case 'running':
      return { label: 'Running', tone: 'ok', live: true };
    case 'restarting':
      return { label: 'Restarting', tone: 'warn', live: true };
    case 'paused':
      return { label: 'Paused', tone: 'warn', live: false };
    case 'created':
      return { label: 'Created', tone: 'info', live: false };
    case 'dead':
      return { label: 'Dead', tone: 'bad', live: false };
    case 'exited':
      return { label: 'Stopped', tone: 'neutral', live: false };
    default:
      return { label: state ? state[0].toUpperCase() + state.slice(1) : 'Unknown', tone: 'neutral', live: false };
  }
}

/** Map Docker healthcheck state to Otto's semantic badge vocabulary. */
export function containerHealthInfo(health: string | null | undefined): ContainerStateBadge | null {
  switch ((health ?? '').trim().toLowerCase()) {
    case 'healthy':
      return { label: 'Healthy', tone: 'ok', live: false };
    case 'unhealthy':
      return { label: 'Unhealthy', tone: 'bad', live: false };
    case 'starting':
      return { label: 'Starting', tone: 'warn', live: true };
    default:
      return null;
  }
}

/** Human display name for a container engine kind. */
export function engineKindLabel(kind: EngineKind | string | null | undefined): string {
  switch (kind) {
    case 'kiri':
      return 'Kiri';
    case 'otto':
      return 'Otto Engine';
    case 'docker_desktop':
      return 'Docker Desktop';
    case 'colima':
      return 'Colima';
    case 'orbstack':
      return 'OrbStack';
    case 'rancher_desktop':
      return 'Rancher Desktop';
    case 'podman':
      return 'Podman';
    case 'lima':
      return 'Lima';
    case 'custom':
      return 'Custom daemon';
    default:
      return 'Docker daemon';
  }
}

/** Map embedded runtime VM state to Otto's semantic badge vocabulary. */
export function runtimeStateInfo(rt: RuntimeStatusResp | null | undefined): ContainerStateBadge {
  if (!rt || !rt.installed) {
    return { label: 'Not installed', tone: 'neutral', live: false };
  }
  switch (rt.vm_state.toLowerCase()) {
    case 'running':
      return { label: 'Running', tone: 'ok', live: true };
    case 'asleep':
      return { label: 'Asleep', tone: 'info', live: false };
    case 'stopped':
      return { label: 'Stopped', tone: 'warn', live: false };
    default:
      return { label: 'Offline', tone: 'warn', live: false };
  }
}

/** Build the calm, actionable detail copy when the active container daemon is offline. */
export function buildOfflineDetail(
  status: ContainersStatusResp,
  runtime: RuntimeStatusResp | null,
  runtimeError: string | null = null,
): string {
  const lines: string[] = [];
  const socketDenied = /permission denied|operation not permitted|eacces|eperm/i.test(status.error || '');
  if (socketDenied) lines.push('Socket access denied. Check the socket owner and your Docker context before retrying.');
  if (runtime?.installing) {
    lines.push(runtime.install_progress || 'Installing the embedded Kiri runtime…');
  } else if (runtimeError) {
    lines.push(`Kiri startup failed · ${runtimeError}`);
  } else if (runtime?.install_error) {
    lines.push(runtime.install_error);
  } else if (runtime?.last_error) {
    lines.push(runtime.last_error);
  } else if (status.error && !socketDenied) {
    lines.push(status.error);
  } else {
    if (!socketDenied) lines.push('No container runtime answered on the active Docker socket.');
  }

  lines.push(`Context: ${status.active_context} · Socket: ${status.socket_path}`);

  if (runtime?.installed) {
    if (runtime.can_start) {
      lines.push('Start the embedded Kiri runtime below, or switch to Docker Desktop, Colima, or OrbStack.');
    } else if (!runtime.guest_assets_present) {
      lines.push('Embedded Kiri binary was found, but its guest VM assets are missing.');
    }
  } else if (runtime?.can_install) {
    lines.push('Install and start the embedded Kiri runtime in one click, or switch to Docker Desktop, Colima, or OrbStack.');
  } else if (runtime?.install_hint) {
    lines.push(runtime.install_hint);
    lines.push('Or start Docker Desktop, Colima, or OrbStack and retry.');
  } else {
    lines.push('Start Docker Desktop, Colima, or OrbStack (or switch to another context), then retry.');
  }

  return lines.join('\n');
}

/** Parse multiline or comma-separated port specs (`8080:80`, `127.0.0.1:5432:5432/tcp`, `80/udp`). */
export function parsePortSpecs(raw: string): { ports: PortBindingReq[]; error: string | null } {
  const tokens = raw
    .split(/[\n,]+/)
    .map((s) => s.trim())
    .filter(Boolean);
  const ports: PortBindingReq[] = [];
  for (const token of tokens) {
    const slashParts = token.split('/');
    if (slashParts.length > 2) {
      return { ports: [], error: `Invalid port mapping “${token}”. Use host:container (for example 8080:80).` };
    }
    const protocol = (slashParts[1] || 'tcp').toLowerCase();
    if (protocol !== 'tcp' && protocol !== 'udp' && protocol !== 'sctp') {
      return { ports: [], error: `Unsupported protocol “${protocol}” in “${token}”. Use tcp or udp.` };
    }
    const parts = slashParts[0].split(':');
    let hostIp: string | null = null;
    let hostPortStr: string | null = null;
    let containerPortStr: string;
    if (parts.length === 1) {
      containerPortStr = parts[0];
    } else if (parts.length === 2) {
      hostPortStr = parts[0];
      containerPortStr = parts[1];
    } else if (parts.length === 3) {
      hostIp = parts[0] || null;
      hostPortStr = parts[1];
      containerPortStr = parts[2];
    } else {
      return { ports: [], error: `Invalid port mapping “${token}”. Use host:container or ip:host:container.` };
    }
    const containerPort = parseValidPort(containerPortStr);
    if (containerPort === null) {
      return { ports: [], error: `Invalid container port in “${token}” (1–65535).` };
    }
    let hostPort: number | null = null;
    if (hostPortStr !== null && hostPortStr !== '') {
      hostPort = parseValidPort(hostPortStr);
      if (hostPort === null) {
        return { ports: [], error: `Invalid host port in “${token}” (1–65535).` };
      }
    }
    ports.push({
      host_ip: hostIp,
      host_port: hostPort,
      container_port: containerPort,
      protocol,
    });
  }
  return { ports, error: null };
}

function parseValidPort(s: string): number | null {
  if (!/^\d+$/.test(s.trim())) return null;
  const n = Number(s.trim());
  return Number.isInteger(n) && n >= 1 && n <= 65535 ? n : null;
}

/** Parse multiline `KEY=VALUE` environment input (ignoring blank lines and `#` comments). */
export function parseEnvLines(raw: string): { env: string[]; error: string | null } {
  const env: string[] = [];
  for (const line of raw.split('\n')) {
    const trimmed = line.trim();
    if (!trimmed || trimmed.startsWith('#')) continue;
    const eq = trimmed.indexOf('=');
    if (eq <= 0) {
      return { env: [], error: `Environment line “${trimmed}” must use KEY=VALUE format.` };
    }
    const key = trimmed.slice(0, eq).trim();
    if (!/^[A-Za-z_][A-Za-z0-9_.-]*$/.test(key)) {
      return { env: [], error: `Invalid environment variable name “${key}”.` };
    }
    env.push(`${key}=${trimmed.slice(eq + 1)}`);
  }
  return { env, error: null };
}

/**
 * Parse a command string into argv tokens, honoring single/double quotes and
 * backslash escapes. Preserves explicit empty quoted arguments (`echo "" next`
 * → `["echo", "", "next"]`) and returns an error for unterminated quotes or a
 * trailing backslash escape (UX #86).
 */
export function parseCommandArgsResult(raw: string): { args: string[]; error: string | null } {
  const args: string[] = [];
  let cur = '';
  let hasToken = false;
  let quote: '"' | "'" | null = null;
  let escape = false;
  for (const ch of raw) {
    if (escape) {
      cur += ch;
      hasToken = true;
      escape = false;
      continue;
    }
    if (ch === '\\' && quote !== "'") {
      escape = true;
      continue;
    }
    if (quote) {
      if (ch === quote) quote = null;
      else cur += ch;
      continue;
    }
    if (ch === '"' || ch === "'") {
      quote = ch;
      hasToken = true;
      continue;
    }
    if (/\s/.test(ch)) {
      if (hasToken) {
        args.push(cur);
        cur = '';
        hasToken = false;
      }
      continue;
    }
    cur += ch;
    hasToken = true;
  }
  if (escape) {
    return { args: [], error: 'Command ends with a trailing backslash escape.' };
  }
  if (quote === '"') {
    return { args: [], error: 'Unterminated double quote in command.' };
  }
  if (quote === "'") {
    return { args: [], error: 'Unterminated single quote in command.' };
  }
  if (hasToken) args.push(cur);
  return { args, error: null };
}

/** Parse a command string into argv tokens; throws on unterminated quotes or trailing escape. */
export function parseCommandArgs(raw: string): string[] {
  const res = parseCommandArgsResult(raw);
  if (res.error) throw new Error(res.error);
  return res.args;
}

/** Extract the Docker `--since` Unix-second cursor from the latest timestamped log line. */
export function lastLogSinceSeconds(lines: readonly ContainerLogLine[]): number | null {
  for (let i = lines.length - 1; i >= 0; i--) {
    const ts = lines[i].timestamp;
    if (!ts) continue;
    const ms = Date.parse(ts);
    if (Number.isFinite(ms) && ms >= 0) {
      return Math.floor(ms / 1000);
    }
  }
  return null;
}

/**
 * Deduplicate an incremental `since`-cursor Docker log response against the
 * tail of `existing` in linear O(N + M) time and return ONLY newly arrived
 * lines plus whether a burst gap was detected (M07 / UX #87).
 */
export function extractIncrementalLogLines(
  existing: readonly ContainerLogLine[],
  incoming: readonly ContainerLogLine[],
  sinceSec: number,
  tailLimit: number,
  responseTruncated: boolean,
): { added: ContainerLogLine[]; gap: boolean } {
  if (incoming.length === 0) {
    return { added: [], gap: false };
  }
  let lastExistingTs: string | null = null;
  const boundarySuffix: ContainerLogLine[] = [];
  for (let i = existing.length - 1; i >= 0; i--) {
    const line = existing[i];
    if (!line.timestamp) continue;
    const sec = Math.floor(Date.parse(line.timestamp) / 1000);
    if (lastExistingTs === null) lastExistingTs = line.timestamp;
    if (Number.isFinite(sec) && sec >= sinceSec) {
      boundarySuffix.push(line);
    } else {
      break;
    }
  }
  boundarySuffix.reverse();

  const matchedOverlap = findLongestOverlapLinear(boundarySuffix, incoming);

  let added: ContainerLogLine[];
  if (matchedOverlap > 0) {
    added = incoming.slice(matchedOverlap);
  } else if (lastExistingTs !== null) {
    const seenAtLastTs = new Map<string, number>();
    for (const l of boundarySuffix) {
      if (l.timestamp === lastExistingTs) {
        const k = `${l.stream}\0${clampLogLineText(l.text).text}`;
        seenAtLastTs.set(k, (seenAtLastTs.get(k) ?? 0) + 1);
      }
    }
    added = [];
    for (const line of incoming) {
      if (line.timestamp && line.timestamp < lastExistingTs) continue;
      if (line.timestamp === lastExistingTs) {
        const k = `${line.stream}\0${clampLogLineText(line.text).text}`;
        const rem = seenAtLastTs.get(k) ?? 0;
        if (rem > 0) {
          seenAtLastTs.set(k, rem - 1);
          continue;
        }
      }
      added.push(line);
    }
  } else {
    added = [...incoming];
  }

  const filledWithoutOverlap =
    matchedOverlap === 0 &&
    boundarySuffix.length > 0 &&
    incoming.length >= tailLimit &&
    lastExistingTs !== null &&
    (incoming[0]?.timestamp ?? '') > lastExistingTs;

  // Emit a gap only when newer rows actually arrived and overlap with the
  // previous boundary was lost (never emit repeated false gaps when added === 0
  // during silence after a burst that hit the per-second tail cap).
  const lostOverlap = matchedOverlap === 0 && (responseTruncated || filledWithoutOverlap);

  return {
    added,
    gap: added.length > 0 && lostOverlap,
  };
}

/** Filter container log lines by stream and case-insensitive substring query. */
export function filterLogLines(
  lines: readonly ContainerLogLine[],
  query: string,
  stream: LogStreamFilter = 'all',
): ContainerLogLine[] {
  const q = query.trim().toLowerCase();
  return lines.filter((l) => {
    if (stream !== 'all' && l.stream !== stream) return false;
    if (!q) return true;
    return l.text.toLowerCase().includes(q) || (l.timestamp?.toLowerCase().includes(q) ?? false);
  });
}

/** Format log lines for clipboard copy. */
export function formatLogsForCopy(lines: readonly ContainerLogLine[], includeTimestamps: boolean): string {
  return lines
    .map((l) => (includeTimestamps && l.timestamp ? `${l.timestamp} ${l.text}` : l.text))
    .join('\n');
}

/** Primary display label for an image (`repo:tag` or `<untagged>`). */
export function imageDisplayName(img: ImageSummary): { repo: string; tag: string } {
  const first = img.repo_tags.find((t) => t && t !== '<none>:<none>');
  if (!first) return { repo: '<untagged>', tag: img.short_id };
  const lastColon = first.lastIndexOf(':');
  const lastSlash = first.lastIndexOf('/');
  if (lastColon > lastSlash) {
    return { repo: first.slice(0, lastColon), tag: first.slice(lastColon + 1) };
  }
  return { repo: first, tag: 'latest' };
}

/** Filter images by query and optional dangling-only flag. */
export function filterImages(images: readonly ImageSummary[], query: string, onlyDangling = false): ImageSummary[] {
  const q = query.trim().toLowerCase();
  return images.filter((img) => {
    if (onlyDangling && !img.dangling) return false;
    if (!q) return true;
    return (
      img.short_id.toLowerCase().includes(q) ||
      img.id.toLowerCase().includes(q) ||
      img.repo_tags.some((t) => t.toLowerCase().includes(q))
    );
  });
}

/** Docker can omit UsageData.Size or report -1. Only a measured zero means 0 B. */
export function volumeSizeLabel(volumes: readonly Pick<VolumeSummary, 'size_bytes'>[]): string | null {
  let bytes = 0;
  let known = 0;
  for (const { size_bytes } of volumes) {
    if (size_bytes == null || size_bytes < 0) continue;
    bytes += size_bytes;
    known++;
  }
  if (!known) return null;
  return known === volumes.length ? formatBytes(bytes) : `${formatBytes(bytes)} (partial)`;
}

/** Filter volumes by query and optional unused-only flag (excludes unknown-usage volumes from Unused). */
export function filterVolumes(volumes: readonly VolumeSummary[], query: string, onlyUnused = false): VolumeSummary[] {
  const q = query.trim().toLowerCase();
  return volumes.filter((v) => {
    if (onlyUnused && volumeUsageState(v) !== 'unused') return false;
    if (!q) return true;
    return (
      v.name.toLowerCase().includes(q) ||
      v.driver.toLowerCase().includes(q) ||
      v.mountpoint.toLowerCase().includes(q)
    );
  });
}

/** Filter networks by query. */
export function filterNetworks(networks: readonly NetworkSummary[], query: string): NetworkSummary[] {
  const q = query.trim().toLowerCase();
  if (!q) return [...networks];
  return networks.filter(
    (n) =>
      n.name.toLowerCase().includes(q) ||
      n.short_id.toLowerCase().includes(q) ||
      n.driver.toLowerCase().includes(q) ||
      (n.subnet?.toLowerCase().includes(q) ?? false) ||
      n.containers.some((c) => c.name.toLowerCase().includes(q)),
  );
}
