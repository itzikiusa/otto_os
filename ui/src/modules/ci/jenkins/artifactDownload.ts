// Streaming downloader for Jenkins builds (artefacts and build logs):
// - The desktop app on this Mac: the daemon writes the file into ~/Downloads
//   (`POST <download route>/save`) and Finder shows it — nothing passes
//   through the page (its WKWebView can neither stream to disk nor download).
// - Streams directly to a chosen file via File System Access API when available
//   (zero Blob buffering in the webview).
// - Falls back to a bounded, cancellable ReadableStream transfer with live
//   progress when showSaveFilePicker is unavailable (Safari, a phone, headless).
import { api, authedResponse, isAbortError } from '../../../lib/api/client';
import type { JenkinsSaved } from '../../../lib/api/types';
import { downloadBlobUrl } from '../../../lib/downloadBlob';
import { canRevealInFinder, revealInFinder } from '../../../lib/pathLinks/open';

/** Maximum artifact size buffered in webview RAM when direct file streaming is unavailable. */
export const FALLBACK_MAX_ARTIFACT_BYTES = 128 * 1024 * 1024;

interface FileSystemWritableLike {
  write(data: Uint8Array): Promise<void>;
  close(): Promise<void>;
  abort?(): Promise<void>;
}

interface FileSystemHandleLike {
  createWritable(): Promise<FileSystemWritableLike>;
}

interface SavePickerWindow {
  showSaveFilePicker?: (opts: { suggestedName?: string }) => Promise<FileSystemHandleLike>;
}

export interface DownloadProgress {
  loaded: number;
  total: number | null;
}

export function formatBytes(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  const kb = bytes / 1024;
  if (kb < 1024) return `${kb < 10 ? kb.toFixed(1) : Math.round(kb)} KB`;
  const mb = kb / 1024;
  if (mb < 1024) return `${mb < 10 ? mb.toFixed(1) : Math.round(mb)} MB`;
  const gb = mb / 1024;
  return `${gb.toFixed(2)} GB`;
}

function canStreamToFile(): boolean {
  if (typeof window === 'undefined') return false;
  if (typeof navigator !== 'undefined' && navigator.webdriver) return false;
  return typeof (window as unknown as SavePickerWindow).showSaveFilePicker === 'function';
}

function parseContentLength(resp: Response): number | null {
  const raw = resp.headers.get('content-length');
  if (!raw) return null;
  const n = Number(raw);
  return Number.isFinite(n) && n >= 0 ? n : null;
}

/** Build the desktop `POST <route>/save` endpoint, whether or not `apiPath` has a query string. */
export function saveEndpointFor(apiPath: string): string {
  const q = apiPath.indexOf('?');
  return q === -1 ? `${apiPath}/save` : `${apiPath.slice(0, q)}/save${apiPath.slice(q)}`;
}

/**
 * Stream an artifact from `apiPath` and save it as `fileName`.
 * Returns `true` if saved, `false` if cancelled by the user.
 */
export async function streamArtifactDownload(
  apiPath: string,
  fileName: string,
  signal: AbortSignal,
  onProgress: (p: DownloadProgress) => void,
): Promise<boolean> {
  if (canRevealInFinder()) {
    try {
      const saved = await api.long.post<JenkinsSaved>(saveEndpointFor(apiPath), undefined, signal);
      onProgress({ loaded: saved.bytes, total: saved.bytes });
      void revealInFinder(saved.path);
      return true;
    } catch (e) {
      if (signal.aborted || isAbortError(e)) return false;
      throw e;
    }
  }

  let fileHandle: FileSystemHandleLike | null = null;
  if (canStreamToFile()) {
    try {
      const picker = (window as unknown as SavePickerWindow).showSaveFilePicker!;
      fileHandle = await picker({ suggestedName: fileName });
    } catch (e) {
      if (isAbortError(e)) return false;
      // Fall back if picker is blocked by permissions or unsupported context.
      fileHandle = null;
    }
  }

  let resp: Response;
  try {
    resp = await authedResponse(apiPath, { signal });
  } catch (e) {
    if (signal.aborted || isAbortError(e)) return false;
    throw e;
  }

  const total = parseContentLength(resp);
  onProgress({ loaded: 0, total });

  if (!fileHandle && total !== null && total > FALLBACK_MAX_ARTIFACT_BYTES) {
    void resp.body?.cancel();
    throw new Error(
      `${fileName} is ${formatBytes(total)}, which exceeds the ${formatBytes(FALLBACK_MAX_ARTIFACT_BYTES)} in-app download limit. Open the build in Jenkins to download it directly.`,
    );
  }

  if (fileHandle && resp.body) {
    const writable = await fileHandle.createWritable();
    const reader = resp.body.getReader();
    let loaded = 0;
    try {
      for (;;) {
        const { done, value } = await reader.read();
        if (done) break;
        if (signal.aborted) {
          await reader.cancel();
          await writable.abort?.();
          return false;
        }
        if (value && value.byteLength > 0) {
          await writable.write(value);
          loaded += value.byteLength;
          onProgress({ loaded, total });
        }
      }
      await writable.close();
      return true;
    } catch (e) {
      await writable.abort?.().catch(() => {});
      if (signal.aborted || isAbortError(e)) return false;
      throw e;
    } finally {
      reader.releaseLock();
    }
  }

  // Fallback path (WKWebView / headless browsers without showSaveFilePicker).
  if (!resp.body) {
    const blob = await resp.blob();
    if (signal.aborted) return false;
    onProgress({ loaded: blob.size, total: total ?? blob.size });
    downloadBlobUrl(URL.createObjectURL(blob), fileName);
    return true;
  }

  const reader = resp.body.getReader();
  const chunks: Uint8Array<ArrayBuffer>[] = [];
  let loaded = 0;
  try {
    for (;;) {
      const { done, value } = await reader.read();
      if (done) break;
      if (signal.aborted) {
        await reader.cancel();
        return false;
      }
      if (value && value.byteLength > 0) {
        loaded += value.byteLength;
        if (loaded > FALLBACK_MAX_ARTIFACT_BYTES) {
          await reader.cancel();
          throw new Error(
            `${fileName} exceeded the ${formatBytes(FALLBACK_MAX_ARTIFACT_BYTES)} in-app download limit. Open the build in Jenkins to download it directly.`,
          );
        }
        chunks.push(new Uint8Array(value));
        onProgress({ loaded, total });
      }
    }
    const blob = new Blob(chunks, { type: resp.headers.get('content-type') ?? 'application/octet-stream' });
    downloadBlobUrl(URL.createObjectURL(blob), fileName);
    return true;
  } catch (e) {
    if (signal.aborted || isAbortError(e)) return false;
    throw e;
  } finally {
    reader.releaseLock();
  }
}
