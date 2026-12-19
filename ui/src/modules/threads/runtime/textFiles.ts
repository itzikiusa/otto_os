// UTF-8 files travel as editable-draft context, so a text-only agent can
// read the exact same bytes. Native media continues through PromptImage/PDF.
import { newId } from '../../../lib/id.ts';
import type { ComposerContext } from './composerContext';

const EXTENSIONS = 'txt md mdx rst log diff patch json jsonc jsonl toml xml yaml yml csv tsv ini conf css scss html js mjs cjs jsx ts tsx svelte vue py rb rs go c h cpp hpp java kt swift cs php sql sh zsh bash lua dart scala proto graphql'.split(' ');
const names = /^(?:dockerfile|makefile|justfile|readme|license|go\.mod|go\.sum)$/i;
const sensitive = /^(?:\.env(?:\..*)?|\.npmrc|\.netrc|\.pypirc|id_(?:rsa|dsa|ecdsa|ed25519)(?:\..*)?|credentials(?:\.json)?|auth\.json|.*\.(?:pem|key|p12|pfx|kdbx|jks))$/i;
const TEXT_ACCEPT = ['text/*', ...EXTENSIONS.map(ext => '.' + ext)].join(',');
const IMAGE_ACCEPT = 'image/png,image/jpeg,image/webp,image/gif';

/** One native file picker per composer, filtered for the selected menu
 *  item. Set its accept attribute synchronously to retain user activation. */
export function pickFiles(input: HTMLInputElement | null, media?: { images: boolean; files: boolean }): void {
  if (!input) return;
  input.accept = media
    ? [media.images && IMAGE_ACCEPT, media.files && 'application/pdf'].filter(Boolean).join(',')
    : TEXT_ACCEPT;
  input.click();
}
const MAX_FILE = 128 * 1024;
const MAX_TOTAL = 512 * 1024;
const MAX_CONTEXT = 32;

export function textFile(f: Pick<File, 'name' | 'type'>): boolean {
  if (/^(?:image|audio|video)\//.test(f.type) || f.type === 'application/pdf') return false;
  const name = f.name || '';
  return sensitive.test(name) || names.test(name) || f.type.startsWith('text/') || EXTENSIONS.includes(name.split('.').at(-1)?.toLowerCase() ?? '');
}

export async function readTextFiles(files: readonly File[], refuse: (message: string) => void): Promise<ComposerContext[]> {
  const entries: ComposerContext[] = [];
  let used = 0;
  for (const file of files) {
    const label = (file.name || 'Pasted text').replace(/[\r\n]/g, ' ');
    if (sensitive.test(label)) {
      refuse(`${label} may contain credentials. Paste only the lines you want to share.`);
      continue;
    }
    if (file.size > MAX_FILE) {
      refuse(`${label} is over 128 KiB. Mention its path with @ or paste a smaller excerpt.`);
      continue;
    }
    if (entries.length >= MAX_CONTEXT || used + file.size > MAX_TOTAL) {
      refuse(`${label} would exceed the text file limit. Send it separately.`);
      continue;
    }
    try {
      const bytes = await file.arrayBuffer();
      const text = new TextDecoder('utf-8', { fatal: true }).decode(bytes);
      if (text.includes('\0')) throw new Error('binary');
      if (!text.trim()) { refuse(`${label} is empty.`); continue; }
      used += bytes.byteLength;
      entries.push({ id: 'document:' + newId(), kind: 'diff', label, text });
    } catch {
      refuse(`Couldn’t read ${label} as UTF-8 text. Mention its path with @ instead.`);
    }
  }
  return entries;
}

/** Re-check both limits after the read, including files added concurrently.
 *  Different folders may have files with the same base name. */
export function mergeTextFiles(current: ComposerContext[], entries: ComposerContext[], refuse: (message: string) => void): ComposerContext[] {
  if (!entries.length) return current;
  const encoder = new TextEncoder();
  const merged = current.slice();
  let bytes = current.reduce((total, c) => total + (c.id.startsWith('document:') ? encoder.encode(c.text).byteLength : 0), 0);
  for (const c of entries) {
    if (merged.some(old => old.id.startsWith('document:') && old.label === c.label && old.text === c.text)) continue;
    const size = encoder.encode(c.text).byteLength;
    if (merged.length >= MAX_CONTEXT || bytes + size > MAX_TOTAL) {
      refuse(`${c.label} can’t fit. A message allows 32 context items and 512 KiB of text files.`);
      continue;
    }
    merged.push(c);
    bytes += size;
  }
  return merged;
}
