// Copy actions of the user list (Settings ▸ Users).
import type { User } from '../../lib/api/types';
import { COPY_FAILED_BODY, copyTextOrThrow } from '../../lib/clipboard';
import { copyAsJson } from '../../lib/components/exporters';
import { toasts } from '../../lib/toast.svelte';

export async function copyUsername(u: User): Promise<void> {
  try {
    await copyTextOrThrow(`@${u.username}`);
    toasts.success('Username copied', `@${u.username}`);
  } catch {
    toasts.error('Couldn’t copy the username', COPY_FAILED_BODY);
  }
}

export async function copyUserJson(u: User): Promise<void> {
  try {
    await copyAsJson(u);
    toasts.success('User JSON copied');
  } catch {
    toasts.error('Couldn’t copy the user', COPY_FAILED_BODY);
  }
}
