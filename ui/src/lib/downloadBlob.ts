// Browser downloads use the document's anchor. WKWebView cancels an ordinary
// anchor download, so a bundled Otto document asks AppKit for a destination.
// The native half sees only one bounded slice at a time, even for a backup.
export function useDesktopSave(): boolean {
  return typeof window !== 'undefined' && '__OTTO_DESKTOP__' in window;
}

async function saveDesktop(source: Blob | string, name: string, signal?: AbortSignal): Promise<boolean> {
  try {
    const native = await import('./native/saveExport');
    return await native.saveDesktopExport(source, name, signal);
  } catch (error) {
    if (!signal?.aborted) {
      const notices = await import('./toastError');
      notices.toastError('Couldn’t save the file', error);
    }
    return false;
  }
}

/** Returns false on a canceled or failed desktop export. In a browser the
 *  result only acknowledges handing the download to that browser. */
export async function downloadBlobUrl(blobUrl: string, filename: string, revoke = true): Promise<boolean> {
  try {
    if (useDesktopSave()) return await saveDesktop(blobUrl, filename);
    const a = document.createElement('a');
    a.href = blobUrl;
    a.download = filename;
    document.body.appendChild(a);
    try { a.click(); } finally { a.remove(); }
    return true;
  } finally {
    if (revoke && blobUrl.startsWith('blob:')) {
      setTimeout(() => URL.revokeObjectURL(blobUrl), 1000);
    }
  }
}

export async function downloadBlob(blob: Blob, filename: string, signal?: AbortSignal): Promise<boolean> {
  if (signal?.aborted) return false;
  if (useDesktopSave()) return saveDesktop(blob, filename, signal);
  return downloadBlobUrl(URL.createObjectURL(blob), filename);
}
