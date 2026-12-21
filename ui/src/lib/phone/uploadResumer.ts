// Resumable mobile upload queue across network switches (OT-36.19).
// Plain-Node importable, bound to RemoteActionGuard so reconnects never duplicate
// committed chunks or upload to a different paired computer.

import {
  MachineIdentityMismatchError,
  type MachineIdentity,
  type RemoteActionGuard,
} from '../remoteComputer.ts';

export type ResumableUploadStatus =
  | 'queued'
  | 'uploading'
  | 'paused_network_switch'
  | 'blocked_machine_mismatch'
  | 'completed';

export interface ResumableUploadItem {
  id: string;
  fileName: string;
  totalBytes: number;
  uploadedBytes: number;
  chunkSize: number;
  status: ResumableUploadStatus;
  networkSwitches: number;
  chunksSent: number;
  target: MachineIdentity;
  sha256: string | null;
  lastError: string | null;
}

export interface UploadChunkRequest {
  uploadId: string;
  offset: number;
  chunkBytes: number;
  /** Actual sliced file bytes for this chunk when `data` was supplied on enqueue (OT-36.19). */
  data: Uint8Array | null;
  /** Base64 encoding of `data` ready for `POST /api/v1/phone/uploads/{id}/chunk`. */
  dataB64: string | null;
  headers: Record<string, string>;
  signal: AbortSignal;
}

export interface ResumableUploadQueue {
  readonly items: readonly ResumableUploadItem[];
  readonly pendingCount: number;
  enqueue(opts: {
    id: string;
    fileName: string;
    totalBytes?: number;
    data?: Uint8Array;
    chunkSize?: number;
    target: MachineIdentity;
  }): ResumableUploadItem;
  handleNetworkSwitch(reason?: string): ResumableUploadItem[];
  resumeNextChunk(
    uploadId: string,
    sendChunk: (req: UploadChunkRequest) => Promise<{ ackedOffset: number; sha256?: string | null }>,
  ): Promise<ResumableUploadItem>;
  progressPercent(uploadId: string): number;
}

/** Encode arbitrary bytes to standard RFC 4648 base64 (browser & Node compatible). */
export function bytesToBase64(bytes: Uint8Array): string {
  if (typeof Buffer !== 'undefined') {
    return Buffer.from(bytes.buffer, bytes.byteOffset, bytes.byteLength).toString('base64');
  }
  let binary = '';
  const step = 0x8000;
  for (let i = 0; i < bytes.length; i += step) {
    binary += String.fromCharCode(...bytes.subarray(i, Math.min(i + step, bytes.length)));
  }
  return btoa(binary);
}

export function createResumableUploadQueue(guard: RemoteActionGuard): ResumableUploadQueue {
  const items: ResumableUploadItem[] = [];
  const payloads = new Map<string, Uint8Array>();
  const inFlightOffsets = new Set<string>();

  function find(id: string): ResumableUploadItem {
    const found = items.find((u) => u.id === id);
    if (!found) throw new Error(`Unknown upload ${id}`);
    return found;
  }

  return {
    get items() {
      return items.map((u) => ({ ...u }));
    },
    get pendingCount() {
      return items.filter((u) => u.status !== 'completed').length;
    },

    enqueue(opts): ResumableUploadItem {
      const existing = items.find((u) => u.id === opts.id);
      if (existing) return { ...existing };
      const byteLen = opts.data ? opts.data.byteLength : Math.max(1, Math.floor(opts.totalBytes ?? 1));
      const entry: ResumableUploadItem = {
        id: opts.id,
        fileName: opts.fileName.trim() || 'upload.bin',
        totalBytes: Math.max(1, byteLen),
        uploadedBytes: 0,
        chunkSize: Math.min(4_194_304, Math.max(4_096, Math.floor(opts.chunkSize ?? 65_536))),
        status: 'queued',
        networkSwitches: 0,
        chunksSent: 0,
        target: opts.target,
        sha256: null,
        lastError: null,
      };
      items.push(entry);
      if (opts.data) payloads.set(entry.id, opts.data);
      return { ...entry };
    },

    handleNetworkSwitch(reason = 'Network switched — upload paused at last confirmed byte offset.'): ResumableUploadItem[] {
      const paused: ResumableUploadItem[] = [];
      for (const item of items) {
        if (item.status === 'completed') continue;
        item.networkSwitches++;
        item.status = 'paused_network_switch';
        item.lastError = reason;
        paused.push({ ...item });
      }
      // Outstanding acknowledgements still own their offsets until they settle.
      return paused;
    },

    async resumeNextChunk(uploadId, sendChunk): Promise<ResumableUploadItem> {
      const item = find(uploadId);
      if (item.status === 'completed') return { ...item };
      const offset = item.uploadedBytes;
      const chunkKey = `${item.id}@${offset}`;
      if (inFlightOffsets.has(chunkKey)) return { ...item };
      const chunkBytes = Math.min(item.chunkSize, item.totalBytes - offset);
      const fullBytes = payloads.get(item.id) ?? null;
      const slice = fullBytes ? fullBytes.subarray(offset, offset + chunkBytes) : null;
      const dataB64 = slice ? bytesToBase64(slice) : null;
      inFlightOffsets.add(chunkKey);
      item.status = 'uploading';
      item.lastError = null;
      try {
        const res = await guard.dispatch(
          {
            id: `upload:${chunkKey}`,
            kind: 'api',
            target: item.target,
            payload: { uploadId: item.id, offset, chunkBytes },
          },
          async ({ signal, headers }) =>
            sendChunk({ uploadId: item.id, offset, chunkBytes, data: slice, dataB64, headers, signal }),
        );
        if (res.ackedOffset !== offset + chunkBytes) {
          throw new Error('The server reported a different upload offset. Resume to check this chunk again.');
        }
        item.uploadedBytes = res.ackedOffset;
        item.chunksSent++;
        if (res.sha256) item.sha256 = res.sha256;
        if (item.uploadedBytes >= item.totalBytes) {
          item.status = 'completed';
          payloads.delete(item.id);
        } else if (!item.lastError) {
          item.status = 'queued';
        }
        return { ...item };
      } catch (e) {
        if (e instanceof MachineIdentityMismatchError) {
          item.status = 'blocked_machine_mismatch';
          item.lastError = e.message;
        } else {
          item.status = 'paused_network_switch';
          item.lastError = e instanceof Error ? e.message : 'Upload paused after connection drop.';
        }
        return { ...item };
      } finally {
        inFlightOffsets.delete(chunkKey);
      }
    },

    progressPercent(uploadId: string): number {
      const item = find(uploadId);
      return Math.min(100, Math.round((item.uploadedBytes / item.totalBytes) * 100));
    },
  };
}
