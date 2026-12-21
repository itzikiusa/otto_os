import { safeJsonParseObject } from '../../lib/safeJson.ts';
import type { AwsAccount, SqsMove, S3ObjectHead } from '../../lib/api/types';

export function targetLabel(a: AwsAccount): string {
  return a.identity ? `${a.name} · ${a.identity.account} · ${a.identity.arn}` : a.name;
}

export function expiryWarning(a: AwsAccount, minutes: number, now = Date.now()): string {
  if (!a.session) return '';
  const expiry = Date.parse(a.session.expires_at);
  if (!Number.isFinite(expiry) || expiry > now + minutes * 60_000) return '';
  const when = expiry <= now ? 'has expired' : `expires in ${Math.ceil((expiry - now) / 60_000)} min`;
  return `The ${a.session.source === 'sso' ? 'SSO session' : 'role session'} ${when}. ${a.session.refreshable ? 'Renewal may be required during this operation.' : 'Sign in again before starting.'}`;
}

export function inventory(accounts: readonly AwsAccount[]) {
  return accounts.map(a => ({
    alias: a.name, environment: a.environment, region: a.region,
    // Copy only known, non-identifying probe outcomes.
    services: a.permissions ? Object.fromEntries(['s3', 'sqs', 'ec2', 'athena', 'eks', 'rds'].map(k =>
      [k, a.permissions?.services[k as keyof typeof a.permissions.services] ?? 'unknown'])) : null,
  }));
}

export function fifoIssue(group: string, dedup: string, contentBased?: string) {
  if (!/^[!-~]{1,128}$/.test(group)) return 'Enter a group ID of 1–128 visible ASCII characters.';
  if (!dedup && contentBased !== 'true') return 'Enter a deduplication ID. Content-based deduplication is off or unverified.';
  if (dedup && !/^[!-~]{1,128}$/.test(dedup)) return 'Use 1–128 visible ASCII characters for the deduplication ID.';
  return '';
}

export function moveProgress(m: Pick<SqsMove, 'moved' | 'total'>) {
  const remaining = m.total == null || m.moved == null ? 'unknown' : Math.max(0, m.total - m.moved);
  return `About ${m.moved ?? 'unknown'} moved · ${remaining} remaining`;
}

export function retention(sent?: string, ttl?: string, now = Date.now()) {
  const seconds = Number(ttl);
  if (!sent || !Number.isFinite(Number(sent)) || !(seconds > 0)) return '';
  const age = Math.max(0, Math.floor((now - Number(sent)) / 1000));
  return `Age ${age}s of ${seconds}s retention · ${Math.min(100, Math.floor(age / seconds * 100))}%`;
}

export function redriveThreshold(policy?: string) {
  if (!policy) return '';
  const n = Number(safeJsonParseObject<{ maxReceiveCount?: unknown }>(policy, {}).maxReceiveCount);
  return Number.isSafeInteger(n) && n > 0 ? ` Queue threshold is ${n} receives.` : '';
}

export function sqlPosition(error: string, query: string, editor: string) {
  const match = /\bline\s+(\d+):(\d+)/i.exec(error);
  const offset = editor.indexOf(query);
  if (!match || !query || offset < 0 || editor.lastIndexOf(query) !== offset) return null;
  const line = Number(match[1]), col = Number(match[2]);
  const text = query.split('\n')[line - 1];
  if (text === undefined || col < 1 || col > text.length + 1) return null;
  const prefix = editor.slice(0, offset).split('\n');
  return { line: prefix.length + line - 1, col: col + (line === 1 ? prefix.at(-1)!.length : 0) };
}

export function restoreStatus(h: S3ObjectHead) {
  if (h.restore?.includes('ongoing-request="true"')) return 'Restore in progress';
  if (h.restore?.includes('ongoing-request="false"')) return 'Restored';
  return h.archive_status || ['GLACIER','DEEP_ARCHIVE'].includes(h.storage_class ?? '') ? 'Restore required' : 'Online';
}

/** A revision is an exact SQL text in this account, region and workgroup's
 * retained history. Keep missing scan statistics distinct from zero. */
export function revisions(rows: readonly { query: string; data_scanned_bytes?: number | null }[]) {
  const map = new Map<string, { number: number; bytes: number; measured: number; runs: number }>();
  for (const row of [...rows].reverse()) {
    const r = map.get(row.query) ?? { number: map.size + 1, bytes: 0, measured: 0, runs: 0 };
    r.runs++;
    if (row.data_scanned_bytes != null) {
      r.bytes += row.data_scanned_bytes;
      r.measured++;
    }
    map.set(row.query, r);
  }
  return map;
}

export function validMessageDelay(fifo: boolean, delay: number): boolean {
  return fifo || (Number.isInteger(delay) && delay >= 0 && delay <= 900);
}

/** DescribeInstances reports public addresses on interface associations and
 * sometimes only on secondary private addresses. An address is not proof of
 * an Elastic IP allocation, so display only the confirmed address. */
export function stoppedAttachments(raw: unknown): string[] {
  const record = (v: unknown): Record<string, unknown> =>
    v && typeof v === 'object' ? v as Record<string, unknown> : {};
  const list = (v: unknown): unknown[] => Array.isArray(v) ? v : [];
  const resources = new Set<string>();
  function add(value: unknown) {
    if (typeof value === 'string' && value) resources.add(value);
  }
  const detail = record(raw);
  for (const mapping of list(detail.BlockDeviceMappings)) add(record(record(mapping).Ebs).VolumeId);
  add(detail.PublicIpAddress);
  for (const network of list(detail.NetworkInterfaces)) {
    const iface = record(network);
    add(record(iface.Association).PublicIp);
    for (const address of list(iface.PrivateIpAddresses)) add(record(record(address).Association).PublicIp);
  }
  return [...resources];
}
