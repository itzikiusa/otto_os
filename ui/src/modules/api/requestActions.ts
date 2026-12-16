// Shared saved-request actions used by both CollectionsTree and RequestBuilder:
// Rename, Duplicate (in-collection), Move to… submenu/menu, and Copy as cURL.

import { apiClient, extrasToDraft, type ApiDraft } from '../../lib/stores/apiClient.svelte';
import { collectionPaths } from '../../lib/api/apiVars';
import { forDuplicate } from '../../lib/api/apiSecretShapes';
import { confirmer } from '../../lib/confirm.svelte';
import { toasts } from '../../lib/toast.svelte';
import { copyTextOrThrow, COPY_FAILED_BODY } from '../../lib/clipboard';
import type { MenuItem } from '../../lib/contextmenu.svelte';
import type { ApiRequest, ApiRequestItem, Id, UpsertApiRequestReq } from '../../lib/api/types';

function requestToUpsert(full: ApiRequest, patch: Partial<Pick<UpsertApiRequestReq, 'name' | 'collection_id'>>): UpsertApiRequestReq {
  // Omit `auth` so the daemon's `merged_auth_for_update` preserves stored
  // Keychain credentials and host bindings untouched.
  return {
    collection_id: patch.collection_id !== undefined ? patch.collection_id : (full.collection_id ?? null),
    name: patch.name ?? full.name,
    method: full.method,
    url: full.url,
    headers: full.headers,
    query: full.query,
    body_mode: full.body_mode,
    body: full.body,
    ssh_connection_id: full.ssh_connection_id ?? null,
    extras: full.extras ?? undefined,
  };
}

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
  const updated = await apiClient.saveRequest(requestToUpsert(full, { name: nextName }), full.id);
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

/** Move a saved request into `targetCollectionId` (or `null` for Ungrouped). */
export async function moveSavedRequest(id: Id, targetCollectionId: Id | null): Promise<boolean> {
  const full = await apiClient.ensureRequest(id);
  if (!full) return false;
  if ((full.collection_id ?? null) === targetCollectionId) return true;
  const updated = await apiClient.saveRequest(requestToUpsert(full, { collection_id: targetCollectionId }), full.id);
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
  };
  await copyTabCurl(extrasToDraft(draft, full.extras));
}

export async function copyTabCurl(draft: ApiDraft): Promise<void> {
  try {
    await copyTextOrThrow(apiClient.toCurl(draft));
    toasts.success('Copied as cURL');
  } catch {
    toasts.error('Couldn’t copy', COPY_FAILED_BODY);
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
