import type { SftpReviewFile, SftpTransfer, SftpTarget } from '../../lib/api/types';

export function transferTarget({ id, params, environment }: SftpTarget): SftpTarget {
  return { id, params, environment };
}

export function compareFile(row: SftpReviewFile, atomic: boolean) {
  const { remote, local } = row;
  if (!remote) return { label: 'New', allowed: true, unchanged: false };
  if ((remote.mode & 0o170000) !== 0o100000)
    return { label: 'Not a regular file', allowed: false, unchanged: false };
  const hashed = !!row.remote_hash && !!row.local_hash;
  const unchanged = remote.size === local.size && (hashed
    ? row.remote_hash === row.local_hash : local.modified === remote.modified);
  const label = unchanged ? hashed ? 'Identical SHA-256' : 'Same size & date'
    : hashed ? 'Different SHA-256' : 'Changed';
  return { label: atomic ? label : 'Atomic replacement unavailable', allowed: atomic, unchanged };
}

export function transferCause(t: SftpTransfer): string {
  if (t.status === 'outcome_unknown') return 'Inspect the destination before retrying';
  if (t.resumable) return 'Reconnect and resume within 30 minutes';
  if (t.status === 'timed_out') return 'Check the network or increase the bandwidth limit';
  if (t.status !== 'failed') return '';
  const text = t.error ?? '';
  if (/permission|forbidden|denied|read.only/i.test(text)) return 'Check account and file permissions';
  if (/space|quota/i.test(text)) return 'Free up disk space';
  if (/hash|sha-256|changed|partial|exists|conflict/i.test(text)) return 'Compare the source and destination again';
  if (/timed out|network|disconnect|interrupt|connection/i.test(text)) return 'Check the SSH connection';
  return 'Review the transfer error';
}

export function groupTransfers(transfers: readonly SftpTransfer[]) {
  const groups = new Map<string, SftpTransfer[]>();
  for (const transfer of transfers) {
    const cause = transferCause(transfer);
    const group = groups.get(cause) ?? [];
    group.push(transfer);
    groups.set(cause, group);
  }
  return [...groups].sort(([a], [b]) => Number(!!a) - Number(!!b));
}

export function closeSummary(active: readonly SftpTransfer[], queue: readonly SftpReviewFile[]): string {
  const lines: string[] = [];
  if (active.length) lines.push(`${active.length} ${active.length === 1 ? 'transfer continues' : 'transfers continue'} in Otto. Reopen Files to check progress.`,
    ...active.slice(0, 4).map(t => t.remote_path));
  if (queue.length) lines.push(`${queue.length} queued ${queue.length === 1 ? 'file' : 'files'} will not start.`, ...queue.slice(0, 4).map(r => r.remote_path));
  return lines.join('\n');
}

export function mode(bits: number) {
  return (bits & 0o7777).toString(8).padStart(4, '0');
}
