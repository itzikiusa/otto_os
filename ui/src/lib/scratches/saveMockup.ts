// User-initiated copies from a thread or IDE project never remove the
// original. Send an open HTML buffer directly (including unsaved changes)
// or ask the host to read the authorized project when there is no full buffer.
import { api, rawRequest } from '../api/client';
import { announce } from '../announce.svelte';
import type { ScratchMockup, ScratchMockupCopy } from '../api/types';
import { confirmer } from '../confirm.svelte';
import { downloadBlob } from '../downloadBlob';
import { router } from '../router.svelte';
import { toastError } from '../toastError';
import { toasts } from '../toast.svelte';
import { base, leaf, planUpload, upload } from './mockupFiles';
import { reviewRoute } from './reviewRoute';

// The preview itself confirms the save on phones. On a desktop, show
// the file name while opening it, then clear only this action's toast.
let confirmation: { path: string; id: number } | undefined;
export function savedMockup(path: string) {
  if (window.innerWidth <= 1024) announce('Saved ' + path + ' in Scratches');
  else confirmation = { path, id: toasts.success('Saved ' + leaf(path), 'One file in Scratches → Mockups') };
}

export function previewReady(path: string) {
  if (confirmation?.path !== path) return;
  toasts.dismiss(confirmation.id);
  confirmation = undefined;
}

export async function saveMockup(request: ScratchMockupCopy, buffer?: string) {
  try {
    const name = leaf(request.path);
    if (request.folder && !(await confirmer.ask(
      `Save the HTML pages and web assets under “${request.path}” as one ZIP? Include only files you want in this review. Your original folder stays in place.`,
      { title: 'Copy folder to Scratches?', confirmLabel: 'Save one ZIP' },
    ))) return;
    const saved = buffer !== undefined && !request.folder
      ? await upload(planUpload([new File([buffer], name, { type: 'text/html' })]))
      : await api.long.post<ScratchMockup>(base + '/copy', request);
    savedMockup(saved.path);
    router.go(reviewRoute(saved.path, saved.entry));
  } catch (e) { toastError('Couldn’t save the mockup', e); }
}

export async function downloadMockup(path: string) {
  try {
    const r = await rawRequest('long', base + '/asset?' + new URLSearchParams({ path, original: 'true' }));
    await downloadBlob(await r.blob(), leaf(path));
  } catch (e) { toastError('Couldn’t download the mockup', e); }
}
