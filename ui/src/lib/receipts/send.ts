// Capture identity before the confirmation is shown. Load the journal only
// after the original form validates and the user confirms the destination.
import { toasts } from '../toast.svelte';
import { toastError } from '../toastError';
import { auth } from '../stores/auth.svelte';
import { ws } from '../stores/workspace.svelte';
import type { Target } from './model';
import { trackWarning } from './warnings';

export function receiptScope() {
  return auth.me ? JSON.stringify([auth.realUser?.id ?? auth.me.id, auth.me.id, ws.currentId]) : '';
}

export function intended(target: Target) {
  const key = receiptScope();
  return async <T>(send: () => Promise<T>, current: () => boolean) => {
    const { sendOnce } = await import('./store');
    return sendOnce(key, target, send, () => key === receiptScope() && current());
  };
}

export function actionError(error: unknown, title: string) {
  if (error instanceof Error && error.name === 'ReceiptCanceled') return 'Send canceled';
  return error instanceof Error && error.name === 'UncertainDelivery' ? 'Delivery unconfirmed' : title;
}

export function recovery(error: unknown) {
  return error instanceof Error && error.name === 'UncertainDelivery'
    ? (error as Error & { record: () => Promise<false | string> }).record : undefined;
}

export function reportAction(error: unknown, failure: string) {
  const record = recovery(error);
  if (!record) return toastError(actionError(error, failure), error);
  const receiptId = (error as { row?: { id?: string } }).row?.id;
  let forget: (() => void) | undefined;
  const toast = toasts.push('warn', 'Delivery unconfirmed', 'Check the destination before trying again.', 10_000, {
    action: { label: 'Record result…', run: async () => {
      if (await record()) toasts.success('Action receipt updated');
    } },
    onClose: () => forget?.(),
  });
  if (receiptId) forget = trackWarning(receiptId, () => toasts.dismiss(toast));
  return toast;
}
