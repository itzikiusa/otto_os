import type { AwsAccount } from '../../lib/api/types';
import { targetLabel } from './operations';
import { awsApi } from '../../lib/api/aws';
import { copyTextOrThrow } from '../../lib/clipboard';
import { confirmer } from '../../lib/confirm.svelte';
import { loadErrorText } from '../../lib/loadError';
import { toasts } from '../../lib/toast.svelte';
import { awsErrorText, fmtDate } from './util';

const PRESIGN_CHOICES = [
  { label: 'Copy link · 1 hour', value: '3600', kind: 'primary' as const },
  { label: 'Copy link · 12 hours', value: '43200' },
  { label: 'Copy link · 24 hours', value: '86400' },
  { label: 'Copy link · 7 days', value: '604800' },
];

export async function presign(account: AwsAccount, bucket: string, key: string): Promise<void> {
  const { value } = await confirmer.choose(
    `Create a presigned download link for ${targetLabel(account)} · s3://${bucket}/${key}? Anyone holding the link can download the object until it expires. The link is recorded in the audit log.`,
    { title: 'Copy presigned link', options: PRESIGN_CHOICES },
  );
  if (!value) return;
  try {
    const r = await awsApi.s3Presign(account.id, bucket, key, Number(value), account.target_revision);
    try { await copyTextOrThrow(r.url); toasts.success('Presigned link copied', `Expires ${fmtDate(r.expires_at)}`); }
    catch { toasts.warn('Presigned link created — couldn’t copy', `Select the URL and copy it manually: ${r.url}`); }
    if (r.warning) toasts.warn('Link may expire early', r.warning);
  } catch (e) { toasts.error('Couldn’t create the link', awsErrorText(loadErrorText(e))); }
}
