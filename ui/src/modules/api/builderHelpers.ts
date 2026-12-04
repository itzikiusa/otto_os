// Pure body/header/form helpers for RequestBuilder.svelte.

import type { ApiBodyMode, ApiKeyVal } from '../../lib/api/types';

export type RawType = 'Text' | 'JavaScript' | 'JSON' | 'HTML' | 'XML';
export type BodyChoice = 'none' | 'json' | 'text' | 'form' | 'multipart' | 'graphql';

export const TEXT_TYPES: RawType[] = ['Text', 'JavaScript', 'HTML', 'XML'];

export const BODY_CHOICES: { id: BodyChoice; label: string; help: string }[] = [
  { id: 'none', label: 'No body', help: 'Most GET and DELETE requests don’t send a body.' },
  { id: 'json', label: 'JSON', help: 'Sent as application/json. Use {{variables}} anywhere in it.' },
  { id: 'text', label: 'Text / XML / HTML', help: 'Sent as-is with the Content-Type you pick.' },
  { id: 'form', label: 'Form (URL-encoded)', help: 'key=value pairs, like an HTML form (application/x-www-form-urlencoded).' },
  { id: 'multipart', label: 'Multipart form (files)', help: 'Fields and file uploads (multipart/form-data).' },
  { id: 'graphql', label: 'GraphQL', help: 'A query plus JSON variables, sent as {"query","variables"}.' },
];

export const RAW_PATH: Record<RawType, string> = {
  Text: 'body.txt', JavaScript: 'body.js', JSON: 'body.json', HTML: 'body.html', XML: 'body.xml',
};
export const RAW_LANG: Record<RawType, string> = {
  Text: '', JavaScript: 'js', JSON: 'json', HTML: 'html', XML: 'xml',
};

const AUTO_CONTENT_TYPES = new Set([
  'application/json', 'application/x-www-form-urlencoded', 'multipart/form-data',
  'text/plain', 'application/javascript', 'text/html', 'application/xml', 'text/xml',
  'application/graphql',
]);

export function contentTypeFor(mode: ApiBodyMode, rt: RawType): string | null {
  switch (mode) {
    case 'json':
    case 'graphql': return 'application/json';
    case 'form': return 'application/x-www-form-urlencoded';
    case 'multipart': return null; // reqwest sets the boundary itself
    case 'raw':
      switch (rt) {
        case 'JavaScript': return 'application/javascript';
        case 'HTML': return 'text/html';
        case 'XML': return 'application/xml';
        default: return 'text/plain';
      }
    default: return null;
  }
}

/** Returns headers with the implied Content-Type applied (custom values kept). */
export function withAutoContentType(rows: ApiKeyVal[], ct: string | null): ApiKeyVal[] {
  const headers = rows.map((r) => ({ ...r }));
  const idx = headers.findIndex((h) => h.key.trim().toLowerCase() === 'content-type');
  if (ct === null) {
    if (idx >= 0 && AUTO_CONTENT_TYPES.has(headers[idx].value.trim().toLowerCase())) headers.splice(idx, 1);
    return headers;
  }
  if (idx < 0) {
    headers.push({ key: 'Content-Type', value: ct, enabled: true });
    return headers;
  }
  const cur = headers[idx].value.trim().toLowerCase();
  if (cur === '' || AUTO_CONTENT_TYPES.has(cur)) headers[idx] = { ...headers[idx], value: ct };
  return headers;
}

export function beautifyXml(xml: string): string {
  const PAD = '  ';
  const withBreaks = xml.replace(/>\s*</g, '>\n<').trim();
  let pad = 0;
  const lines: string[] = [];
  for (const raw of withBreaks.split('\n')) {
    const node = raw.trim();
    if (!node) continue;
    const isClose = /^<\//.test(node);
    const isSelfContained = /^<[^>]+>.*<\/[^>]+>$/.test(node);
    const isOpen = /^<[^/!?][^>]*[^/]>$/.test(node) && !isSelfContained;
    if (isClose && pad > 0) pad--;
    lines.push(PAD.repeat(pad) + node);
    if (isOpen) pad++;
  }
  return lines.join('\n');
}

/** Per-file and aggregate raw byte limits for base64-encoded multipart drafts
 *  so selecting a huge file fails before FileReader allocates a multi-hundred-MB
 *  data URL in the webview. */
export const MULTIPART_FILE_MAX_BYTES = 15 * 1024 * 1024; // 15 MiB raw (~20 MiB base64)
export const MULTIPART_TOTAL_MAX_BYTES = 20 * 1024 * 1024; // 20 MiB aggregate raw

/** Estimate decoded byte count of a base64 string without decoding it. */
export function estimateBase64Bytes(b64: string): number {
  const len = b64.length;
  if (len === 0) return 0;
  let pad = 0;
  if (b64.endsWith('==')) pad = 2;
  else if (b64.endsWith('=')) pad = 1;
  return Math.max(0, Math.floor((len * 3) / 4) - pad);
}

/** Validate a newly chosen multipart file against single-file and aggregate
 *  encoded-size budgets BEFORE reading the file into webview memory. Returns
 *  an error message if rejected, or `null` when within budget. */
export function validateMultipartFile(
  fileSizeBytes: number,
  existingRows: readonly { type: string; value: string }[],
  replaceIndex: number,
  maxFileBytes = MULTIPART_FILE_MAX_BYTES,
  maxTotalBytes = MULTIPART_TOTAL_MAX_BYTES,
): string | null {
  if (fileSizeBytes > maxFileBytes) {
    const mb = (fileSizeBytes / (1024 * 1024)).toFixed(1);
    const capMb = Math.round(maxFileBytes / (1024 * 1024));
    return `File is ${mb} MB (limit is ${capMb} MB per multipart attachment).`;
  }
  let otherBytes = 0;
  for (let i = 0; i < existingRows.length; i++) {
    if (i === replaceIndex) continue;
    const r = existingRows[i];
    if (r.type === 'file' && r.value) otherBytes += estimateBase64Bytes(r.value);
  }
  if (otherBytes + fileSizeBytes > maxTotalBytes) {
    const totalMb = ((otherBytes + fileSizeBytes) / (1024 * 1024)).toFixed(1);
    const capMb = Math.round(maxTotalBytes / (1024 * 1024));
    return `Total multipart attachments would be ${totalMb} MB (limit is ${capMb} MB).`;
  }
  return null;
}

export function fileToBase64(file: File): Promise<string> {
  return new Promise((resolve, reject) => {
    const reader = new FileReader();
    reader.onload = () => {
      const res = reader.result as string;
      resolve(res.slice(res.indexOf(',') + 1)); // strip the `data:…;base64,` prefix
    };
    reader.onerror = () => reject(reader.error);
    reader.readAsDataURL(file);
  });
}

export const COMMON_HEADERS = [
  'Accept', 'Accept-Encoding', 'Accept-Language', 'Authorization', 'Cache-Control',
  'Connection', 'Content-Disposition', 'Content-Encoding', 'Content-Length',
  'Content-Type', 'Cookie', 'Date', 'ETag', 'Host', 'If-Match', 'If-None-Match',
  'If-Modified-Since', 'Location', 'Origin', 'Pragma', 'Range', 'Referer',
  'User-Agent', 'WWW-Authenticate', 'X-Api-Key', 'X-Correlation-Id',
  'X-CSRF-Token', 'X-Forwarded-For', 'X-Forwarded-Host', 'X-Forwarded-Proto',
  'X-Request-Id', 'X-Requested-With',
];

const HEADER_VALUES: Record<string, string[]> = {
  'content-type': ['application/json', 'application/x-www-form-urlencoded', 'multipart/form-data', 'text/plain', 'text/html', 'application/xml', 'text/xml', 'application/octet-stream', 'application/graphql'],
  accept: ['application/json', '*/*', 'text/html', 'application/xml', 'text/plain'],
  'accept-encoding': ['gzip, deflate, br', 'gzip', 'deflate', 'br', 'identity'],
  'cache-control': ['no-cache', 'no-store', 'max-age=0', 'must-revalidate', 'public', 'private'],
  connection: ['keep-alive', 'close'],
  authorization: ['Bearer ', 'Basic '],
  pragma: ['no-cache'],
  'x-requested-with': ['XMLHttpRequest'],
  'content-encoding': ['gzip', 'deflate', 'br', 'identity'],
};

export function headerValues(key: string): string[] {
  return HEADER_VALUES[key.trim().toLowerCase()] ?? [];
}

export const QUICK_HEADERS: [string, string][] = [
  ['Accept', 'application/json'],
  ['Content-Type', 'application/json'],
  ['Authorization', 'Bearer {{api_token}}'],
];
