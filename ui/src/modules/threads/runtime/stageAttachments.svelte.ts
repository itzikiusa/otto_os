// Images / PDFs on the new-thread stage: they ride a structured runtime
// thread's first message. A switch keeps every pick visible for review.
import { toasts } from '../../../lib/toast.svelte';
import type { ComposerContext } from './composerContext';
import { mergeTextFiles, readTextFiles, textFile } from './textFiles';
import { attachmentSupport, takesFile, type TakesCaps } from './attachmentSupport';
import { appendReadAttachments, attachmentBytes, readAttachments, type ComposerFile } from './runtimeComposer';

export class StageAttachments {
  pending = $state(0);
  picked = $state.raw<ComposerFile[]>([]);
  context = $state.raw<ComposerContext[]>([]);
  constructor(
    /** The new thread's agent's capabilities (`MetaResp.runtime_capabilities`). */
    private readonly caps: () => TakesCaps | null | undefined,
    private readonly enabled: () => boolean,
  ) {}

  /** What the current harness takes: images, and PDFs too. */
  get can(): { images: boolean; files: boolean } {
    return this.enabled() ? attachmentSupport(this.caps()) : { images: false, files: false };
  }
  /** The attachments the first message sends. */
  get list(): ComposerFile[] {
    return this.picked.filter((a) => takesFile(this.can, { type: a.mime }));
  }
  async add(files: File[]): Promise<void> {
    const caps = this.can;
    const unsupported = files.find((f) => !takesFile(caps, f) && !textFile(f));
    if (unsupported) toasts.error('Attachment not added', `${unsupported.name || 'This file'} isn’t supported by this agent.`);
    this.pending++;
    try {
      const refuse = (reason: string) => toasts.error('Attachment not added', reason);
      const [read, text] = await Promise.all([
        readAttachments(files, (f) => takesFile(caps, f), { usedBytes: attachmentBytes(this.picked), refuse }),
        readTextFiles(files.filter(textFile), refuse),
      ]);
      this.picked = appendReadAttachments(this.picked, read, refuse);
      this.context = mergeTextFiles(this.context, text, refuse);
    } finally {
      this.pending--;
    }
  }
  paste(e: ClipboardEvent): void {
    const files = [...(e.clipboardData?.files ?? [])];
    if (files.length === 0) return;
    if (files.some(f => takesFile(this.can, f) || textFile(f))) e.preventDefault();
    void this.add(files);
  }
  remove(a: ComposerFile): void {
    this.picked = this.picked.filter((x) => x !== a);
  }
}
