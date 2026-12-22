import { getCollator } from '../../lib/intlCache.ts';
// Pure helpers for SftpBrowser: bounded cwd memory (without retaining entry
// listings), absolute path joining, conflict detection, monotonic read-token
// gating, sorting/formatting, and overwrite-confirmed upload tracking.

import type { Connection, SftpEntry, SftpTransfer } from '../../lib/api/types';

export type SortCol = 'name' | 'size' | 'mtime' | 'perms';

export const TRANSFER_STATUS: Record<SftpTransfer['status'], string> = {
  running: 'Running',
  finalizing: 'Finalizing',
  completed: 'Completed',
  cancelled: 'Canceled',
  failed: 'Failed',
  timed_out: 'Timed out',
  outcome_unknown: 'Outcome unknown',
};

export const WRITE_DENIED = 'You don’t have write access to this connection’s files';
export const HOST_PATH_DENIED = 'Only the root user can transfer files to or from the Otto host computer';

const DEFAULT_CWD_CAP = 32;
const rememberedCwds = new Map<string, string>();

/** Remember only the last working directory string for a connection (bounded LRU)
 *  so reopening SFTP returns to the same folder without retaining entry arrays. */
export function rememberSftpCwd(connId: string, cwd: string, cap = DEFAULT_CWD_CAP): void {
  if (!connId || !cwd) return;
  if (rememberedCwds.has(connId)) rememberedCwds.delete(connId);
  rememberedCwds.set(connId, cwd);
  while (rememberedCwds.size > Math.max(1, cap)) {
    const oldest = rememberedCwds.keys().next().value;
    if (oldest === undefined) break;
    rememberedCwds.delete(oldest);
  }
}

/** Return the last remembered cwd for `connId`, or `undefined` if evicted/unset. */
export function getRememberedSftpCwd(connId: string): string | undefined {
  const value = rememberedCwds.get(connId);
  if (value === undefined) return undefined;
  rememberedCwds.delete(connId);
  rememberedCwds.set(connId, value);
  return value;
}

/** Clear remembered cwd(s) — used on identity reset or tests. */
export function clearRememberedSftpCwd(connId?: string): void {
  if (connId) rememberedCwds.delete(connId);
  else rememberedCwds.clear();
}

/** Join an absolute parent directory and a child/relative name safely. */
export function joinRemotePath(parentDir: string, name: string): string {
  const base = parentDir || '/';
  const child = name.replace(/^\/+/, '');
  if (!child) return base;
  return base.endsWith('/') ? `${base}${child}` : `${base}/${child}`;
}

/** True when an error represents an authoritative HTTP 409 Conflict. */
export function isConflictError(err: unknown): boolean {
  return typeof err === 'object' && err !== null && (err as { status?: unknown }).status === 409;
}

/** Monotonic generation gate for async SFTP viewer reads so older requests
 *  cannot overwrite the viewer or navigate after a newer read or navigation. */
export function createTokenGate() {
  let seq = 0;
  return {
    next(): number {
      return ++seq;
    },
    invalidate(): void {
      seq++;
    },
    isCurrent(token: number): boolean {
      return token === seq;
    },
    current(): number {
      return seq;
    },
  };
}

export function isTextLike(e: SftpEntry): boolean {
  if (e.kind === 'file') return e.size <= 1024 * 1024;
  if (e.kind === 'symlink') return !e.symlink_target?.endsWith('/');
  return false;
}

export function humanSize(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  const units = ['KB', 'MB', 'GB', 'TB'];
  let v = bytes / 1024;
  let i = 0;
  while (v >= 1024 && i < units.length - 1) {
    v /= 1024;
    i++;
  }
  return `${v >= 100 ? v.toFixed(0) : v.toFixed(1)} ${units[i]}`;
}

export function buildCrumbs(cwd: string): { label: string; path: string }[] {
  if (!cwd) return [];
  const parts = cwd.split('/').filter(Boolean);
  const out: { label: string; path: string }[] = [{ label: '/', path: '/' }];
  let acc = '';
  for (const part of parts) {
    acc += `/${part}`;
    out.push({ label: part, path: acc });
  }
  return out;
}

export function scpSnippet(conn: Connection, remotePath: string): string {
  const p = (conn.params ?? {}) as Record<string, unknown>;
  const host = String(p.host ?? conn.name).trim();
  const user = String(p.user ?? '').trim();
  const port = p.port != null && String(p.port) !== '' ? String(p.port) : '';
  const quoted = `'${remotePath.replace(/'/g, "'\\''")}'`;
  return `scp${port ? ` -P ${port}` : ''} ${user ? `${user}@` : ''}${host}:${quoted} .`;
}

/** The Modified cell: the parsed timestamp when the daemon sent one, else the listing's own words. */
export function modifiedLabel(e: SftpEntry): string {
  return e.modified?.replace('T', ' ') ?? e.mtime ?? '';
}

const sftpCollator = getCollator();

export function filterAndSortSftpEntries(
  entries: readonly SftpEntry[],
  opts: { query: string; showDotfiles: boolean; sortCol: SortCol; sortDir: 'asc' | 'desc' },
): SftpEntry[] {
  const q = opts.query.trim().toLowerCase();
  const list = entries.filter((e) => {
    if (!opts.showDotfiles && e.name.startsWith('.')) return false;
    if (q && !e.name.toLowerCase().includes(q)) return false;
    return true;
  });
  const dirMul = opts.sortDir === 'asc' ? 1 : -1;
  return list.sort((a, b) => {
    if (opts.sortCol === 'name') {
      const aDir = a.kind === 'dir' ? 0 : 1;
      const bDir = b.kind === 'dir' ? 0 : 1;
      if (aDir !== bDir) return aDir - bDir;
      return sftpCollator.compare(a.name, b.name) * dirMul;
    }
    if (opts.sortCol === 'size') return ((a.size ?? 0) - (b.size ?? 0)) * dirMul || sftpCollator.compare(a.name, b.name);
    if (opts.sortCol === 'mtime') return sftpCollator.compare(a.modified ?? a.mtime ?? '', b.modified ?? b.mtime ?? '') * dirMul || sftpCollator.compare(a.name, b.name);
    return sftpCollator.compare(a.perms ?? '', b.perms ?? '') * dirMul || sftpCollator.compare(a.name, b.name);
  });
}

export interface OverwriteUploadClient {
  postTransfer: (connId: string, localPath: string, remotePath: string) => Promise<SftpTransfer>;
  loadTransfers: (connId: string) => Promise<void>;
  getTransfers: (connId: string) => readonly SftpTransfer[];
  sleep?: (ms: number) => Promise<void>;
  signal?: AbortSignal;
}

/** Start an upload with `?overwrite=true` and wait until that transfer settles. */
export async function uploadWithOverwrite(
  connId: string,
  localPath: string,
  remotePath: string,
  client: OverwriteUploadClient,
): Promise<void> {
  const sleep = client.sleep ?? ((ms: number) => new Promise((r) => setTimeout(r, ms)));
  const started = await client.postTransfer(connId, localPath, remotePath);
  if (started.status === 'completed') return;
  if (started.status !== 'running' && started.status !== 'finalizing') {
    throw new Error(started.error ?? `Transfer ${started.status}`);
  }
  let missingPolls = 0;
  while (!client.signal?.aborted) {
    await sleep(500);
    if (client.signal?.aborted) return;
    await client.loadTransfers(connId);
    const current = client.getTransfers(connId).find((t) => t.id === started.id);
    if (!current) {
      missingPolls++;
      if (missingPolls >= 2) {
        throw new Error('Transfer is no longer available; refresh to check its status.');
      }
      continue;
    }
    missingPolls = 0;
    if (current.status === 'completed') return;
    if (current.status !== 'running' && current.status !== 'finalizing') {
      throw new Error(current.error ?? `Transfer ${current.status}`);
    }
  }
}

/** The listing's columns, in order. */
export const SORT_COLS: { col: SortCol; label: string; cls: string }[] = [
  { col: 'name', label: 'Name', cls: 'name' },
  { col: 'size', label: 'Size', cls: 'size' },
  { col: 'mtime', label: 'Modified', cls: 'mtime' },
  { col: 'perms', label: 'Perms', cls: 'perms mono' },
];
