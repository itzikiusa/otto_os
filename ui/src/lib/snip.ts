// Snip orchestration — the one-gesture screenshot → annotate → clipboard flow.
//
// `startSnip()` is the single entry point behind every trigger (global
// shortcut via the Rune `otto://snip` event, in-app ⌘⇧S, ⌘K palette, menu
// item): it long-polls the daemon's interactive capture, then opens the
// annotation editor — a dedicated Rune window when running in the desktop
// shell, an in-window `#/snip/{id}` route in a plain browser. The daemon has
// already put the capture on the clipboard by the time the response lands.

import { api, ApiError, authedBlob, authedBlobUrl, postBlob } from './api/client';
import type { CaptureSnipResp, Snip, SnipCopyResp } from './api/types';
import { router } from './router.svelte';
import { toasts } from './toast.svelte';
import { isDesktopApp } from './stores/ui.svelte';

export const snipApi = {
  capture(): Promise<CaptureSnipResp> {
    return api.post<CaptureSnipResp>('/snips/capture', {});
  },
  upload(data_b64: string, filename?: string): Promise<Snip> {
    return api.post<Snip>('/snips', { data_b64, filename });
  },
  list(): Promise<Snip[]> {
    return api.get<Snip[]>('/snips');
  },
  saveAnnotated(id: string, data_b64: string): Promise<SnipCopyResp> {
    return api.post<SnipCopyResp>(`/snips/${id}/annotated`, { data_b64 });
  },
  /** Raw `image/png` body — the editor's path (no base64, no JSON). */
  saveAnnotatedPng(id: string, png: Blob): Promise<SnipCopyResp> {
    return postBlob<SnipCopyResp>(`/snips/${id}/annotated`, png, 'image/png');
  },
  /** Raw `image/png` upload ("annotate an existing image"). */
  uploadPng(png: Blob): Promise<Snip> {
    return postBlob<Snip>('/snips', png, 'image/png');
  },
  copy(id: string): Promise<SnipCopyResp> {
    return api.post<SnipCopyResp>(`/snips/${id}/copy`, {});
  },
  remove(id: string): Promise<void> {
    return api.del<void>(`/snips/${id}`);
  },
  /** Object URL for the original PNG — caller revokes when done. */
  imageUrl(id: string): Promise<string> {
    return authedBlobUrl(`/snips/${id}/image`);
  },
  /** The snip as last saved: the annotated copy, else the original (a 404 means
   *  the snip is gone). Both are revalidated, not downloaded again: the browser
   *  keeps the original for good, also after the snip was deleted. */
  async saved(id: string): Promise<Blob> {
    const base = `/snips/${encodeURIComponent(id)}`;
    try {
      return await authedBlob(`${base}/annotated`);
    } catch (e) {
      if (e instanceof ApiError && e.status === 404) return authedBlob(`${base}/image`, 'no-cache');
      throw e;
    }
  },
};

/** Same bytes? Tells a snip saved elsewhere from the cue of any other one. */
export async function sameImage(a: Blob | null, b: Blob): Promise<boolean> {
  if (a === b) return true;
  if (!a || a.size !== b.size) return false;
  const [x, y] = await Promise.all([a.arrayBuffer(), b.arrayBuffer()]);
  const m = new Uint8Array(x), n = new Uint8Array(y);
  return m.every((v, i) => v === n[i]);
}

/** Open the editor for an existing snip (Rune: its own window; else route). */
export async function openSnipEditor(id: string): Promise<void> {
  if (isDesktopApp) {
    try {
      const { invoke } = await import('#desktop/core');
      await invoke('open_snip_window', { snipId: id });
      return;
    } catch {
      // Older shell without the command — fall through to in-window routing.
    }
  }
  router.go(`snip/${id}`);
}

let capturing = false;

/** Trigger the capture flow. Re-entrancy-guarded client-side (the daemon also
 *  409s a concurrent capture — e.g. one started from another window). */
export async function startSnip(onFailure?: (message: string) => void): Promise<void> {
  if (capturing) {
    onFailure?.('already in progress');
    return;
  }
  capturing = true;
  try {
    const resp = await snipApi.capture();
    if (resp.cancelled || !resp.snip) return; // Esc — silent, like the native tool (wire field; ui-guards: allow)
    await openSnipEditor(resp.snip.id);
  } catch (e) {
    const msg = e instanceof Error ? e.message : String(e);
    if (onFailure) onFailure(msg);
    else if (msg.includes('already in progress')) {
      toasts.warn('A screen capture is already in progress');
    } else {
      toasts.error('Couldn’t capture the screen', msg);
    }
  } finally {
    capturing = false;
  }
}
