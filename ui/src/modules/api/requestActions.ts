// Shared saved-request actions used by both CollectionsTree and RequestBuilder:
// Rename, Duplicate (in-collection), Move to… submenu/menu, and Copy as cURL.

import { apiClient, extrasToDraft, type ApiDraft } from '../../lib/stores/apiClient.svelte';
import { collectionPaths } from '../../lib/api/apiVars';
import { forDuplicate } from '../../lib/api/apiSecretShapes';
import { routeInUse, routeLabel } from '../../lib/api/k8sRoute';
import { confirmer } from '../../lib/confirm.svelte';
import { toasts } from '../../lib/toast.svelte';
import { savedAccess } from '../../lib/stores/apiClient/savedAccess.svelte';
import { toastError } from '../../lib/toastError';
import { copyTextOrThrow, COPY_FAILED_BODY } from '../../lib/clipboard';
import type { MenuItem } from '../../lib/contextmenu.svelte';
import type { ApiRequest, ApiRequestItem, Id } from '../../lib/api/types';

/** Rename a saved request via in-app prompt, syncing open tab labels if unchanged. */
export async function renameSavedRequest(r: ApiRequestItem): Promise<boolean> {
  const nextName = await confirmer.promptText('Name', {
    title: 'Rename request',
    confirmLabel: 'Rename',
    initial: r.name,
  });
  if (!nextName || nextName === r.name) return false;
  const full = await apiClient.ensureRequest(r.id);
  if (!full) return false;
  const updated = await apiClient.patchRequest(full.id, { name: nextName });
  if (!updated) return false;
  let tabsChanged = false;
  const nextTabs = apiClient.tabs.map((t) => {
    if (t.requestId === updated.id && (!t.name.trim() || t.name === full.name)) {
      tabsChanged = true;
      return { ...t, name: updated.name };
    }
    return t;
  });
  if (tabsChanged) {
    apiClient.tabs = nextTabs;
    apiClient.tabSet.persist();
  }
  toasts.success('Request renamed', updated.name);
  return true;
}

/** Rename an open request. The name is part of the draft, so a saved request
 *  keeps its old name until Save. */
export async function renameOpenRequest(tabId: string | undefined): Promise<void> {
  const tab = apiClient.tabs.find((t) => t.tabId === tabId);
  if (!tab) return;
  const name = await confirmer.promptText('Name', {
    title: 'Rename request',
    confirmLabel: 'Rename',
    initial: tab.name,
  });
  if (!name || name === tab.name) return;
  apiClient.tabs = apiClient.tabs.map((t) => (t.tabId === tabId ? { ...t, name } : t));
  apiClient.tabSet.persist();
}

/** Move a saved request into `targetCollectionId` (or `null` for Ungrouped). */
export async function moveSavedRequest(id: Id, targetCollectionId: Id | null): Promise<boolean> {
  const full = await apiClient.ensureRequest(id);
  if (!full) return false;
  if ((full.collection_id ?? null) === targetCollectionId) return true;
  const updated = await apiClient.patchRequest(full.id, { collection_id: targetCollectionId });
  if (!updated) return false;
  const dest = targetCollectionId
    ? (collectionPaths(apiClient.collections).find((p) => p.id === targetCollectionId)?.path ?? 'collection')
    : 'Ungrouped';
  toasts.success('Request moved', `${updated.name} → ${dest}`);
  return true;
}

/** Duplicate a saved request in the same collection and open the new copy. */
export async function duplicateSavedRequest(r: ApiRequestItem, onopen?: () => void): Promise<ApiRequest | null> {
  const full = await apiClient.ensureRequest(r.id);
  if (!full) return null;
  const { blanked, ...safe } = forDuplicate(full);
  const created = await apiClient.saveRequest({
    collection_id: full.collection_id ?? null,
    name: `${full.name} copy`,
    method: full.method,
    url: full.url,
    headers: safe.headers,
    query: safe.query,
    body_mode: full.body_mode,
    body: full.body,
    auth: safe.auth,
    ssh_connection_id: full.ssh_connection_id ?? null,
    k8s_route: full.k8s_route ?? null,
    extras: full.extras ?? undefined,
  });
  if (!created) return null;
  apiClient.loadRequestIntoDraft(created);
  onopen?.();
  if (blanked) {
    toasts.info('Duplicated without stored credentials', 'Re-enter them in Auth before sending, or use an environment {{variable}}.');
  } else {
    toasts.success('Request duplicated', created.name);
  }
  return created;
}

/** Copy a saved request (fetching its full row if needed) as a cURL command. */
export async function copySavedRequestCurl(r: ApiRequestItem): Promise<void> {
  const full = await apiClient.ensureRequest(r.id);
  if (!full) return;
  const draft: ApiDraft = {
    requestId: full.id,
    name: full.name,
    kind: 'http',
    method: full.method,
    url: full.url,
    headers: full.headers,
    query: full.query,
    body_mode: full.body_mode,
    body: full.body,
    auth: full.auth,
    ssh_connection_id: full.ssh_connection_id ?? null,
    k8s_route: full.k8s_route ?? null,
  };
  await copyTabCurl(extrasToDraft(draft, full.extras));
}

/** A command can't open Otto's port-forward: what to know before running it. */
export function outsideOttoNote(draft: ApiDraft): string | undefined {
  const route = routeInUse(draft, apiClient.activeEnv);
  return route ? `Otto sends this request through Kubernetes (${routeLabel(route)}). Outside Otto it calls the URL directly.` : undefined;
}

export async function copyTabCurl(draft: ApiDraft): Promise<void> {
  try {
    const whole = await savedAccess.whole(draft).catch((e: unknown) => { toastError('Couldn’t copy', e); throw null; });
    await copyTextOrThrow(apiClient.toCurl(whole?.draft ?? draft));
    toasts.success('Copied as cURL', outsideOttoNote(draft));
  } catch (e) {
    if (e) toasts.error('Couldn’t copy', COPY_FAILED_BODY);
  }
}

/** Build the "Move to…" menu items listing all collections + Ungrouped. */
export function buildMoveToMenuItems(
  currentCollectionId: Id | null,
  onPick: (colId: Id | null) => void,
): MenuItem[] {
  const paths = collectionPaths(apiClient.collections);
  const items: MenuItem[] = paths.map((p) => ({
    label: p.path,
    icon: 'folder',
    checked: currentCollectionId === p.id,
    disabled: currentCollectionId === p.id,
    action: () => onPick(p.id),
  }));
  if (items.length > 0) items.push({ separator: true });
  items.push({
    label: 'Ungrouped',
    icon: 'file',
    checked: currentCollectionId === null,
    disabled: currentCollectionId === null,
    action: () => onPick(null),
  });
  return items;
}
