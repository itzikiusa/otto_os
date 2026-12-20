// Files selected together become one ZIP in the browser. A ZIP supplied by
// the user goes through untouched. The server validates every import again.
import { postBlob, rawRequest } from '../api/client';
import type { ScratchMockup } from '../api/types';

export const base = '/scratches/mockups';
export const html = (path: string) => /\.html?$/i.test(path);
export const leaf = (path: string) => path.split('/').pop() || path;
export const imageFile = (path: string) => /\.(?:png|jpe?g|webp|avif|gif|bmp|svg|ico)$/i.test(path);
export const fontFile = (path: string) => /\.(?:ttf|otf|woff2?)$/i.test(path);
const supported = (path: string) => html(path) || imageFile(path) || fontFile(path)
  || /\.(?:css|m?js|json|txt|csv|md)$/i.test(path);
const MiB = 1024 * 1024;

export interface Upload {
  name: string;
  ext: string;
  files: { path: string; file: File }[];
  pack: boolean;
  skipped: number;
  bytes: number;
}

export function planUpload(selection: File[], folder = false): Upload {
  const first = selection[0];
  if (!first) throw new Error('Choose an HTML file, a folder or a ZIP.');
  const pack = folder || selection.length > 1 || !!first.webkitRelativePath;
  if (!pack && !html(first.name) && !/\.zip$/i.test(first.name)) {
    throw new Error('Choose an HTML file or ZIP. Select assets together with their HTML page.');
  }
  if (pack && selection.some(f => !f.webkitRelativePath && /\.zip$/i.test(f.name))) {
    throw new Error('Import one ZIP at a time. Choose HTML and assets together to make a new ZIP.');
  }
  const paths = new Set<string>();
  const files: Upload['files'] = [];
  let bytes = 0;
  for (const file of selection) {
    const path = file.webkitRelativePath || file.name;
    if (pack && (path.split('/').some(p => p.startsWith('.') || p === '__MACOSX' || p === 'node_modules') || !supported(path))) continue;
    const key = path.toLowerCase();
    if (paths.has(key)) throw new Error(`Two files have the name “${path}”. Choose their parent folder to keep the paths.`);
    paths.add(key);
    bytes += file.size;
    if (file.size > (html(path) ? 5 : pack ? 12 : 32) * MiB) throw new Error(`${path} is too large. Allow 5 MiB per page, 12 MiB per asset or 32 MiB per ZIP.`);
    files.push({ file, path });
  }
  if (files.length > 1000 || bytes > 64 * MiB) throw new Error('Choose up to 1,000 web files totaling 64 MiB.');
  if (pack && !files.some(f => html(f.path))) throw new Error('Include at least one HTML page in your selection.');
  const name = first.webkitRelativePath?.split('/')[0] || (pack ? 'Mockups' : first.name.replace(/\.[^.]+$/, ''));
  const ext = pack ? '.zip' : first.name.slice(first.name.lastIndexOf('.'));
  return { name, ext, files, pack, skipped: selection.length - files.length, bytes };
}

async function packFiles(files: Upload['files']): Promise<Blob> {
  const { zip } = await import('fflate');
  const entries: Record<string, Uint8Array> = Object.create(null);
  for (const { file, path } of files) entries[path] = new Uint8Array(await file.arrayBuffer());
  return new Promise<Blob>((resolve, reject) => {
    zip(entries, { level: 1 }, (err, data) => {
      if (err) reject(err);
      else resolve(new Blob([new Uint8Array(data)], { type: 'application/zip' }));
    });
  });
}

export async function upload(plan: Upload): Promise<ScratchMockup> {
  const name = plan.name.trim() + plan.ext;
  if (!plan.name.trim() || /^\.|[/\\:\p{Cc}]/u.test(name) || new TextEncoder().encode(name).length > 220) {
    throw new Error('Enter a short name without a leading dot, slashes or a colon.');
  }
  const blob = plan.pack ? await packFiles(plan.files) : plan.files[0].file;
  if (blob.size > 32 * MiB) throw new Error('The ZIP is larger than 32 MiB. Choose fewer assets.');
  return postBlob<ScratchMockup>(base + '/import?' + new URLSearchParams({ name }), blob, 'application/octet-stream');
}

export async function readMember(path: string, entry: string, signal: AbortSignal): Promise<Blob> {
  const url = base + '/asset?' + new URLSearchParams({ path, entry });
  return (await rawRequest('int', url, { signal })).blob();
}
