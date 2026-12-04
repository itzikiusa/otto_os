// Per-note attachment upload queue — survives Read ↔ Edit ↔ Split mode switches
// in NoteView so active uploads and failed-upload Retry controls are never lost.
import { uploadVaultAttachment } from '../../lib/api/vault';
import { loadErrorText } from '../../lib/loadError';
import { announce } from '../../lib/announce.svelte';
import { toasts } from '../../lib/toast.svelte';
import { MAX_ATTACHMENT_BYTES, insertionFor, preflight, uploadName } from './attachmentUpload';

export interface AttachmentUploadItem {
  id: number;
  file: File;
  name: string;
  label: string;
  saving: boolean;
  error: string;
  retry: boolean;
  index: number;
  wsId: string;
  vaultId: number;
  note: string | null;
}

function errorText(e: unknown): string {
  if ((e as { status?: number } | null)?.status === 413) {
    return `It is larger than ${MAX_ATTACHMENT_BYTES / (1024 * 1024)} MB.`;
  }
  return loadErrorText(e);
}

class AttachmentUploadStore {
  items = $state<AttachmentUploadUploadItemList>([]);
  private seq = 0;

  forNote(vaultId: number | undefined, note: string | null): AttachmentUploadItem[] {
    if (!vaultId || !note) return [];
    return this.items.filter((i) => i.vaultId === vaultId && i.note === note);
  }

  enqueue(
    wsId: string,
    vaultId: number,
    note: string | null,
    files: File[],
    source: 'paste' | 'drop',
    insert: (text: string, note: string | null) => boolean,
  ): void {
    files.forEach((file, index) => {
      const refused = preflight(file);
      const item: AttachmentUploadItem = {
        id: ++this.seq,
        file,
        name: uploadName(file, source),
        label: file.name || 'Pasted image',
        saving: !refused,
        error: refused ?? '',
        retry: !refused,
        index,
        wsId,
        vaultId,
        note,
      };
      this.items = [...this.items, item];
      if (!refused) void this.send(item.id, insert);
    });
  }

  private patch(id: number, p: Partial<AttachmentUploadItem>): void {
    this.items = this.items.map((i) => (i.id === id ? { ...i, ...p } : i));
  }

  async send(
    id: number,
    insert: (text: string, note: string | null) => boolean,
    isCurrentVault?: (vaultId: number) => boolean,
  ): Promise<void> {
    const it = this.items.find((i) => i.id === id);
    if (!it) return;
    this.patch(id, { saving: true, error: '' });
    try {
      const saved = await uploadVaultAttachment(it.wsId, it.vaultId, it.note, it.name, it.file);
      this.items = this.items.filter((i) => i.id !== id);
      const sameVault = isCurrentVault ? isCurrentVault(it.vaultId) : true;
      const placed = sameVault && insert(insertionFor(saved.embed, it.index), it.note);
      if (placed) announce(`Attached ${saved.path}`);
      else toasts.info(`Saved ${saved.path}`, `Add it with ${saved.embed}`);
    } catch (e) {
      this.patch(id, { saving: false, error: errorText(e), retry: true });
    }
  }

  dismiss(id: number): void {
    this.items = this.items.filter((i) => i.id !== id);
  }
}

type AttachmentUploadUploadItemList = AttachmentUploadItem[];
export const attachmentUploads = new AttachmentUploadStore();
