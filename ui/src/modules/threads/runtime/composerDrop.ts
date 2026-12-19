// Every picker, paste and drop uses the same intake. Only the composer
// lights up during a drop. Keep the original draft while files are read.
import { runtimeDrafts, type RuntimeComposerDraft } from '../../../lib/stores/runtimeDrafts.svelte';
import { takesFile, type TakesCaps } from './attachmentSupport';
import { appendDraftAttachments } from './runtimeComposer';
import { mergeTextFiles, readTextFiles, textFile } from './textFiles';

export async function addFiles(
  ownerId: string, draft: RuntimeComposerDraft, files: Iterable<File>, caps: TakesCaps, agent: string,
): Promise<void> {
  const list = Array.from(files);
  if (!list.length) return;
  const media = list.filter(f => !textFile(f));
  const accepts = caps.images ? (caps.files ? 'PNG, JPEG, WebP, GIF and PDF' : 'PNG, JPEG, WebP and GIF') : 'PDFs';
  let issue: string | null = null;
  const refuse = (message: string) => { issue ??= message; };
  draft.pendingAttachments = (draft.pendingAttachments ?? 0) + 1;
  try {
    draft.attachError = null;
    if (media.length && !caps.images && !caps.files) refuse(`${agent} can’t take ${media[0].name || 'this file'}. You can attach text or code.`);
    const [text] = await Promise.all([
      readTextFiles(list.filter(textFile), refuse),
      media.length && (caps.images || caps.files) ? appendDraftAttachments(ownerId, draft, media, f => takesFile(caps, f), accepts) : null,
    ]);
    if (!runtimeDrafts.owns(ownerId, draft)) return;
    draft.context = mergeTextFiles(draft.context, text, refuse);
    if (issue) draft.attachError = issue;
    if (text.length) draft.flushSave();
  } finally {
    draft.pendingAttachments--;
  }
}

export function pasteFiles(e: ClipboardEvent, ownerId: string, draft: RuntimeComposerDraft, caps: TakesCaps, agent: string): void {
  const files = [...(e.clipboardData?.files ?? [])];
  if (files.some(f => takesFile(caps, f) || textFile(f))) e.preventDefault();
  if (files.length) void addFiles(ownerId, draft, files, caps, agent);
}

const hasFiles = (e: DragEvent): boolean => !!e.dataTransfer && [...e.dataTransfer.types].includes('Files');

export function fileDrop(node: HTMLElement, opts: { box: () => HTMLElement | null; onfiles: (files: File[]) => void }) {
  let o = opts;
  let depth = 0;
  const mark = (on: boolean): void => {
    const box = o.box();
    if (on) box?.setAttribute('data-drop', '');
    else box?.removeAttribute('data-drop');
  };
  const enter = (e: DragEvent): void => {
    if (!hasFiles(e)) return;
    depth++;
    mark(true);
  };
  const over = (e: DragEvent): void => {
    if (!hasFiles(e)) return;
    e.preventDefault();
    e.dataTransfer!.dropEffect = 'copy';
  };
  const leave = (e: DragEvent): void => {
    if (!hasFiles(e)) return;
    depth = Math.max(0, depth - 1);
    if (depth === 0) mark(false);
  };
  const drop = (e: DragEvent): void => {
    if (!hasFiles(e)) return;
    e.preventDefault();
    depth = 0;
    mark(false);
    const files = [...(e.dataTransfer?.files ?? [])];
    if (files.length) o.onfiles(files);
  };
  node.addEventListener('dragenter', enter);
  node.addEventListener('dragover', over);
  node.addEventListener('dragleave', leave);
  node.addEventListener('drop', drop);
  return {
    update(next: typeof opts) {
      o = next;
    },
    destroy() {
      node.removeEventListener('dragenter', enter);
      node.removeEventListener('dragover', over);
      node.removeEventListener('dragleave', leave);
      node.removeEventListener('drop', drop);
    },
  };
}
