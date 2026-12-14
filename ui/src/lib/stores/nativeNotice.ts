import { invoke } from '@tauri-apps/api/core';
import type { Notice } from '../api/types';
import { notificationPreviews } from './notificationPreviews.svelte';

let permissionRequested = false;

export async function sendNativeNotice(notice: Pick<Notice, 'title' | 'body'>): Promise<void> {
  let granted = await invoke<boolean | null>('plugin:notification|is_permission_granted');
  if (granted !== true && !permissionRequested) {
    permissionRequested = true;
    granted = await invoke<string>('plugin:notification|request_permission') === 'granted';
  }
  if (granted !== true) return;
  // A preference can change in another window while the OS dialog is up.
  const options = notificationPreviews.read()
    ? { title: 'Otto', body: 'Open Otto to view this notification.' }
    : { title: notice.title, body: notice.body };
  await invoke('plugin:notification|notify', { options });
}
