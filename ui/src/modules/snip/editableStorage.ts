import { authedBlobUrl as fetchImage } from '../../lib/api/client';
import { snipApi as daemon } from '../../lib/snip';
import { toasts } from '../../lib/toast.svelte';
import type { Anno } from './annotations';
import type { EditableLayers, RestoreLayers } from './editableLayers';

/** The editor is keyed by snip ID. Only a matching flattened image can
 * restore its layers. An older flattened image stays as the immutable base. */
export function editableStorage(user: string | undefined, id: string, restore: RestoreLayers) {
  // An unedited screenshot has no /annotated image. Wait until we have
  // one to reopen, save or remove before loading IndexedDB support.
  let project: EditableLayers | undefined;
  async function createProject() {
    const { EditableLayers } = await import('./editableLayers');
    return new EditableLayers(user, id);
  }
  return {
    async authedBlobUrl(path: string, stale: () => boolean): Promise<string> {
      const url = await fetchImage(path);
      if (stale()) return url;
      try {
        const next = await createProject();
        const base = await next.restoreImage(url, () => daemon.imageUrl(id), restore, stale);
        if (!stale()) project = next;
        if (base !== url) URL.revokeObjectURL(url);
        return base;
      } catch (error) {
        URL.revokeObjectURL(url);
        throw error;
      }
    },
    snipApi: {
      ...daemon,
      async saveAnnotatedPng(snip: string, png: Blob, layers: Anno[]) {
        const result = await daemon.saveAnnotatedPng(snip, png);
        try {
          project ??= await createProject();
          await project.save(png, layers);
        } catch { toasts.warn('Only the flattened image was saved', 'Check device storage to keep editable layers.'); }
        return result;
      },
      async remove(snip: string) {
        await daemon.remove(snip);
        try { await (project ?? await createProject()).remove(); }
        catch { toasts.warn('Couldn’t clear local annotation layers'); }
      },
    },
  };
}
