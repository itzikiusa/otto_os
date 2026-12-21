import type { AwsAccount, S3Object } from '../../lib/api/types';
import { auth } from '../../lib/stores/auth.svelte';
import { toastError } from '../../lib/toastError';
import { toasts } from '../../lib/toast.svelte';
import { openExternal } from '../../lib/external';
import { awsApi, saveBlob } from '../../lib/api/aws';
import { confirmProd } from '../../lib/confirmProd';
import { BLOB_DOWNLOAD_CAP, downloadS3BlobCapped, s3Leaf as leaf } from './s3Model';
import { fmtBytes } from './util';
import { targetLabel, restoreStatus } from './operations';

export interface Progress {
  key: string;
  received: number;
  total: number | null;
  ctrl: AbortController;
  daemon?: boolean;
}

export async function downloadObject(account: AwsAccount, bucket: string, o: S3Object,
  stale: () => boolean, choose: (o: S3Object) => void, update: (p: Progress | null) => void,
): Promise<void> {
  try {
    const h = await awsApi.s3Head(account.id, bucket, o.key);
    if (stale()) return;
    const status = restoreStatus(h);
    if (status !== 'Online' && status !== 'Restored') {
      toasts.warn(status, `${h.storage_class ?? h.archive_status ?? 'Archived'} · ${o.key}`);
      return;
    }
    if (!await confirmProd({
      env: account.environment, verb: 'Download', readOnly: true, danger: false,
      where: `${targetLabel(account)} · s3://${bucket}/${o.key}`,
      what: `${fmtBytes(h.size)} · ${h.storage_class ?? 'STANDARD'} · ${status}${h.restore ? ' · ' + h.restore : ''}`,
    }) || stale()) return;
    o = { ...o, size: h.size };
  } catch (e) {
    toastError('Couldn’t verify storage and restore state', e);
    return;
  }
  if (o.size > BLOB_DOWNLOAD_CAP) {
    if (auth.can('aws_s3', 'edit') && auth.isRoot) {
      choose(o);
      return;
    }
    // View-only or non-root: never buffer up to 2 GiB in WKWebView RAM.
    // Hand a short-lived presigned URL (View-authorized + audited) to the
    // system browser: an <a download> to that cross-origin URL ignores
    // `download` and navigates the webview away from the app instead.
    try {
      const r = await awsApi.s3Presign(account.id, bucket, o.key, 300, account.target_revision);
      await openExternal(r.url);
      toasts.success('Download opened in your browser', `${leaf(o.key)} (${fmtBytes(o.size)})`);
    } catch (e) {
      toastError('Couldn’t start large download', e);
    }
    return;
  }
  const ctrl = new AbortController();
  update({ key: o.key, received: 0, total: o.size || null, ctrl });
  // Progress lands once per frame, not per 64 KiB chunk.
  let pending: { received: number; total: number | null } | null = null;
  let raf = 0;
  try {
    const { blob, filename } = await downloadS3BlobCapped(
      awsApi.s3DownloadPath(account.id, bucket, o.key, false, account.target_revision),
      BLOB_DOWNLOAD_CAP,
      (received, total) => {
        pending = { received, total };
        if (raf) return;
        raf = requestAnimationFrame(() => {
          raf = 0;
          if (pending) update({ key: o.key, ctrl, received: pending.received, total: pending.total ?? o.size });
        });
      },
      ctrl.signal,
    );
    if (!(await saveBlob(blob, filename ?? leaf(o.key), ctrl.signal))) return;
    toasts.success('Downloaded', leaf(o.key));
  } catch (e) {
    if (!(e instanceof DOMException && e.name === 'AbortError'))
      toastError('Couldn’t download', e);
  } finally {
    if (raf) cancelAnimationFrame(raf);
    update(null);
  }
}
